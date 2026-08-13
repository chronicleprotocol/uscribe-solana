#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::program::set_return_data;

use consumer_interface::{cpi_poke, PokeArgs};

pub mod crypto;

use crypto::{chronicle_signed_message, recover_evm_address, CryptoError, Signature, SCHEME_ECDSA};

declare_id!("Dnq2YmsdACNnCgyXgVtgwaDvgffTt68sgEKVue2XsgPY");

/// # uScribe Verifier
///
/// Onchain verifier for the uScribe oracle on Solana. Byte-compatible
/// with the EVM counterpart with regards to message digests.
///
/// The global [`VerifierConfig`] holds the validator registry, the
/// signature threshold `bar`, and the owner account. It lives as a
/// singleton at PDA `[b"verifier"]`.
///
/// A poke can arrive across several transactions. Signatures accumulate
/// in a per-`(payer, wat)` [`PokeScratch`] until `bar` is reached.
/// The finalize step then forwards the payload to the consumer via a CPI
/// signed by the config PDA.
///
/// ## Replay Protection
///
/// The verifier is stateless with respect to replay. It confirms only
/// that the registered validators attested to a payload at some point in
/// time. The consumer is responsible for detecting and rejecting stale
/// or duplicate payloads.
///
/// ## Roles
///
/// - `owner` - governs the validator set and `bar`.
///
/// ---
///
/// Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>
#[program]
pub mod verifier {
    use super::*;

    /// Initializes the config with an owner and a signature threshold. Only
    /// the program upgrade authority can call this instruction.
    ///
    /// # Arguments
    ///
    /// * `owner` - The account that governs the validator set and `bar`.
    /// * `bar` - The number of distinct validators required to verify a message.
    pub fn initialize(ctx: Context<Initialize>, owner: Pubkey, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_init()?;
        cfg.owner = owner;
        cfg.bar = bar;
        cfg.bump = ctx.bumps.config;
        emit!(OwnerUpdated {
            old_owner: Pubkey::default(),
            new_owner: owner
        });
        emit!(BarUpdated {
            old_bar: 0,
            new_bar: bar
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Management Functions

    /// Transfers ownership of the config. Only the current owner can call
    /// this instruction.
    ///
    /// # Arguments
    ///
    /// * `new_owner` - The account that governs the validator set and `bar`
    ///   after this call.
    pub fn set_owner(ctx: Context<OwnerOnly>, new_owner: Pubkey) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        if cfg.owner != new_owner {
            emit!(OwnerUpdated {
                old_owner: cfg.owner,
                new_owner
            });
            cfg.owner = new_owner;
        }
        Ok(())
    }

    /// Lifts validators. Only the owner can call this instruction.
    ///
    /// # Arguments
    ///
    /// * `validators` - The EVM addresses of the validators to lift.
    pub fn lift(ctx: Context<OwnerOnly>, validators: Vec<[u8; 20]>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let slot = &mut cfg.validators[addr[0] as usize];
            // Require that slot is either empty or already contains the address.
            if *slot == [0u8; 20] {
                *slot = addr;
                changed = true;
                emit!(ValidatorLifted { validator: addr });
            } else {
                require!(*slot == addr, VerifierError::ValidatorSlotTaken);
            }
        }

        // Bump the registry revision to strand in-flight scratches.
        if changed {
            cfg.bump_registry_rev();
            emit!(RegistryRevBumped {
                new_rev: cfg.registry_rev()
            });
        }

        Ok(())
    }

    /// Drops validators. Only the owner can call this instruction.
    ///
    /// # Arguments
    ///
    /// * `ids` - The ids of the validators to drop.
    pub fn drop(ctx: Context<OwnerOnly>, ids: Vec<u8>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for id in ids {
            let slot = cfg.validators[id as usize];
            // Only emit if the slot is non-empty (idempotent).
            if slot != [0u8; 20] {
                cfg.validators[id as usize] = [0u8; 20];
                changed = true;
                emit!(ValidatorDropped { validator: slot });
            }
        }

        // Bump the registry revision to strand in-flight scratches.
        if changed {
            cfg.bump_registry_rev();
            emit!(RegistryRevBumped {
                new_rev: cfg.registry_rev()
            });
        }

        Ok(())
    }

    /// Updates bar. Only the owner can call this instruction.
    ///
    /// # Arguments
    ///
    /// * `bar` - The number of distinct validators required to verify a message.
    pub fn set_bar(ctx: Context<OwnerOnly>, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_mut()?;
        if cfg.bar != bar {
            emit!(BarUpdated {
                old_bar: cfg.bar,
                new_bar: bar
            });
            cfg.bar = bar;
        }
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Poke Verification
    //
    // A Solana transaction cannot always fit every ECDSA signature required to
    // reach `bar`. The verifier splits verification across transactions, using
    // a scratch PDA to hold progress:
    //
    //   1. `poke_open(wat, digest)` binds the payer's scratch to `digest`.
    //   2. `poke_accumulate(sigs)` verifies each signature and records the
    //      signer in the scratch's bloom.
    //   3. `poke_finalize(wat, payload, proof_uri)` verifies the scratch
    //      proves `bar` signatures, then pokes the consumer via a CPI signed
    //      by the config PDA.
    //
    // One scratch per `(payer, wat)`. A relayer reuses it across pokes of the
    // same feed. `poke_close` refunds the rent when a relayer retires.
    //
    // The consumer receives the signed CPI from the config PDA and must
    // validate both the PDA signature and the `wat` before it trusts the
    // payload.
    //
    // `poke_verify` is a permissionless read-only alternative that returns
    // the scratch's digest as return data once the scratch proves `bar`
    // signatures.

    /// Binds the payer's scratch for `wat` to `digest`, resetting any prior
    /// accumulation. The account is created on first call for this
    /// `(payer, wat)` pair.
    ///
    /// # Arguments
    ///
    /// * `wat` - The feed this scratch tracks.
    /// * `digest` - The digest to accumulate signatures against.
    pub fn poke_open(ctx: Context<PokeOpen>, wat: [u8; 32], digest: [u8; 32]) -> Result<()> {
        let payer = ctx.accounts.payer.key();
        let registry_rev = ctx.accounts.config.load()?.registry_rev();
        ctx.accounts.scratch.set_inner(PokeScratch {
            payer,
            wat,
            digest,
            bloom: [0; 4],
            registry_rev,
            bump: ctx.bumps.scratch,
        });
        emit!(PokeOpened { wat, digest, payer });
        Ok(())
    }

    /// Verifies each signature in `sigs` against the scratch's digest and
    /// records its signer. Only the scratch's opener can call this
    /// instruction.
    ///
    /// Rejects a stale scratch (registry has changed since `poke_open`),
    /// an invalid signature, a signer that is not a registered validator,
    /// and a duplicate signer within the scratch.
    ///
    /// # Arguments
    ///
    /// * `sigs` - The ECDSA signatures to verify and accumulate.
    pub fn poke_accumulate(ctx: Context<PokeAccumulate>, sigs: Vec<Signature>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &mut ctx.accounts.scratch;
        scratch.check_registry_rev(&cfg)?;

        let mut added = Vec::with_capacity(sigs.len());
        for sig in &sigs {
            let addr = recover_evm_address(&scratch.digest, sig)?;
            let id = cfg.validator_id_of(&addr)?;
            scratch.record(id)?;
            added.push(id as u8);
        }
        emit!(PokeAccumulated {
            wat: scratch.wat,
            payer: scratch.payer,
            added,
            total_signatures: scratch.signer_count(),
        });
        Ok(())
    }

    /// Returns the scratch's digest as return data if the scratch currently
    /// proves `bar` distinct signatures under the current registry.
    ///
    /// Permissionless and read-only. Any program can CPI this to check that
    /// enough validators signed *this* message. Rejects a stale scratch and
    /// a scratch that has not reached `bar`.
    pub fn poke_verify(ctx: Context<PokeVerify>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        scratch.check_registry_rev(&cfg)?;

        scratch.check_bar_reached(&cfg)?;
        set_return_data(&scratch.digest);
        Ok(())
    }

    /// Finalizes a poke by verifying the scratch proves `bar` signatures for
    /// `(wat, payload, proof_uri)`, and then poking the consumer via CPI signed
    /// by the config PDA.
    ///
    /// Only the scratch's opener can call this instruction. The scratch is left
    /// in place for the next poke of this feed by the same relayer.
    ///
    /// Rejects a stale scratch (registry has changed since `poke_open`), a
    /// digest mismatch (the scratch was opened for a different message),
    /// and a scratch that has not reached `bar`.
    ///
    /// # Arguments
    ///
    /// * `wat` - The feed id. Should match the receiving consumer's
    ///   configured `wat`.
    /// * `payload` - The poke payload. Opaque to the verifier.
    /// * `proof_uri` - The URI of the proof. Opaque to the verifier.
    pub fn poke_finalize<'info>(
        ctx: Context<'info, PokeFinalize<'info>>,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
    ) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        scratch.check_registry_rev(&cfg)?;

        let digest = chronicle_signed_message(&SCHEME_ECDSA, &wat, &payload, &proof_uri);
        require!(
            scratch.digest == digest,
            VerifierError::ScratchDigestMismatch
        );
        scratch.check_bar_reached(&cfg)?;

        emit!(PokeFinalized {
            payer: ctx.accounts.payer.key(),
            wat,
            proof_uri: proof_uri.clone(),
            consumer_program: ctx.accounts.consumer_program.key(),
            consumer_store: ctx.accounts.consumer_store.key(),
        });

        // Poke the consumer with the verified message, signed by the config PDA.
        let seeds: &[&[u8]] = &[VerifierConfig::SEED, &[cfg.bump]];
        cpi_poke(
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.config.to_account_info(),
            ctx.accounts.consumer_store.to_account_info(),
            ctx.remaining_accounts,
            PokeArgs {
                wat,
                payload,
                proof_uri,
            },
            &[seeds],
        )
    }

    /// Closes the scratch and refunds its rent to the opener. Only the
    /// scratch's opener can call this instruction.
    pub fn poke_close(ctx: Context<PokeClose>) -> Result<()> {
        let scratch = &ctx.accounts.scratch;
        emit!(PokeClosed {
            wat: scratch.wat,
            payer: scratch.payer,
        });
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

/// Number of validator slots.
pub const VALIDATOR_SLOTS: usize = 256;

/// The single global verifier config.
///
/// `zero_copy` because the `256 * 20`-byte validator array would overflow
/// the BPF stack if deserialized. `#[repr(C)]` locks the byte layout. All
/// fields have `align == 1`, so the struct carries no padding.
///
/// PDA seeds: `[b"verifier"]`.
#[account(zero_copy)]
#[repr(C)]
pub struct VerifierConfig {
    /// Validator addresses indexed by `id = address[0]`. A zero entry
    /// means the slot is empty.
    pub validators: [[u8; 20]; VALIDATOR_SLOTS],
    /// The account that governs the validator set and `bar`.
    pub owner: Pubkey,
    /// The number of distinct validators required to accept a poke.
    pub bar: u8,
    /// PDA bump seed.
    pub bump: u8,
    /// Registry revision counter, bumped on every `lift` or `drop`.
    /// In-flight signature scratches bind to it, so a registry change strands
    /// them. Stored as bytes to keep the zero-copy layout padding-free.
    pub registry_rev: [u8; 8],
}

impl VerifierConfig {
    pub const SEED: &'static [u8] = b"verifier";

    pub fn registry_rev(&self) -> u64 {
        u64::from_le_bytes(self.registry_rev)
    }

    fn bump_registry_rev(&mut self) {
        self.registry_rev = (self.registry_rev() + 1).to_le_bytes();
    }

    /// Returns the registry id for a recovered EVM address. The function
    /// rejects the address if:
    ///
    /// - The address is zero.
    /// - The given address' slot does not hold given address.
    pub fn validator_id_of(&self, addr: &[u8; 20]) -> Result<usize> {
        require!(*addr != [0u8; 20], VerifierError::RecoveredAddressIsZero);
        let id = addr[0] as usize;
        require!(
            self.validators[id] == *addr,
            VerifierError::UnknownValidator
        );
        Ok(id)
    }
}

/// Per-`(payer, wat)` signature accumulator, used when a poke needs more
/// signatures than fit in one transaction. `poke_open` binds it to a
/// digest, `poke_accumulate` records verified signers, `poke_finalize`
/// consumes it. Not closed on finalize to allow the relay to reuse it across
/// pokes of the same feed.
///
/// PDA seeds: `[b"scratch", payer, wat]`.
#[account]
#[derive(InitSpace)]
pub struct PokeScratch {
    /// The account that opened the scratch.
    pub payer: Pubkey,
    /// The feed this scratch belongs to.
    pub wat: [u8; 32],
    /// The digest being accumulated. Reset on every `poke_open`.
    pub digest: [u8; 32],
    /// 256-bit bloom of validator ids that have signed `digest`.
    pub bloom: [u64; 4],
    /// The config's `registry_rev` at `poke_open`. A registry change
    /// strands the scratch until it is reopened.
    pub registry_rev: u64,
    /// PDA bump seed.
    pub bump: u8,
}

impl PokeScratch {
    pub const SEED: &'static [u8] = b"scratch";

    /// The number of distinct signers recorded in `bloom`.
    pub fn signer_count(&self) -> u32 {
        self.bloom.iter().map(|w| w.count_ones()).sum()
    }

    /// Records that validator `id` has signed. Errors on duplicate.
    pub fn record(&mut self, id: usize) -> Result<()> {
        let (word, mask) = (id >> 6, 1u64 << (id & 63));
        require!(
            (self.bloom[word] & mask) == 0,
            VerifierError::DuplicateSigner
        );
        self.bloom[word] |= mask;
        Ok(())
    }

    /// Errors unless the scratch is bound to the current registry.
    pub fn check_registry_rev(&self, cfg: &VerifierConfig) -> Result<()> {
        require!(
            self.registry_rev == cfg.registry_rev(),
            VerifierError::StaleScratch
        );
        Ok(())
    }

    /// Errors unless the scratch holds at least `bar` distinct signers.
    pub fn check_bar_reached(&self, cfg: &VerifierConfig) -> Result<()> {
        require!(
            (self.signer_count() as usize) >= (cfg.bar as usize),
            VerifierError::BarNotReached
        );
        Ok(())
    }
}

//------------------------------------------------------------------------------
// Accounts

/// Bootstraps the `VerifierConfig` singleton. The signer must be the
/// program's upgrade authority.
#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(
        init,
        payer = payer,
        space = 8 + std::mem::size_of::<VerifierConfig>(),
        seeds = [VerifierConfig::SEED],
        bump
    )]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Verifier>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

/// Owner-gated context. Shared by every instruction that only the owner
/// may call.
#[derive(Accounts)]
pub struct OwnerOnly<'info> {
    #[account(mut, seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(constraint = authority.key() == config.load()?.owner @ VerifierError::NotOwner)]
    pub authority: Signer<'info>,
}

/// Opens the payer's scratch for `wat`.
#[derive(Accounts)]
#[instruction(wat: [u8; 32])]
pub struct PokeOpen<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(
        init_if_needed,
        payer = payer,
        space = 8 + PokeScratch::INIT_SPACE,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), wat.as_ref()],
        bump
    )]
    pub scratch: Account<'info, PokeScratch>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// Accumulates signatures into the payer's scratch.
#[derive(Accounts)]
pub struct PokeAccumulate<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(
        mut,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    pub payer: Signer<'info>,
}

/// Finalizes the poke and CPIs the consumer.
#[derive(Accounts)]
pub struct PokeFinalize<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(
        mut,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    pub payer: Signer<'info>,
    /// CHECK: the consumer program to poke (any program exposing `poke`).
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: the consumer's per-wat store; validated by the consumer.
    #[account(mut)]
    pub consumer_store: UncheckedAccount<'info>,
}

/// Read-only poke verification.
#[derive(Accounts)]
pub struct PokeVerify<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(
        seeds = [PokeScratch::SEED, scratch.payer.as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump
    )]
    pub scratch: Account<'info, PokeScratch>,
}

/// Closes the scratch and refunds its rent to the opener. Only the
/// scratch's opener may close.
#[derive(Accounts)]
pub struct PokeClose<'info> {
    #[account(
        mut,
        close = payer,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    #[account(mut)]
    pub payer: Signer<'info>,
}

//------------------------------------------------------------------------------
// Events

/// A relayer bound their scratch to a digest.
#[event]
pub struct PokeOpened {
    pub wat: [u8; 32],
    pub digest: [u8; 32],
    pub payer: Pubkey,
}

/// Signatures were verified and recorded into a scratch.
#[event]
pub struct PokeAccumulated {
    pub wat: [u8; 32],
    pub payer: Pubkey,
    pub added: Vec<u8>,
    pub total_signatures: u32,
}

/// A scratch was closed and its rent refunded to the opener.
#[event]
pub struct PokeClosed {
    pub wat: [u8; 32],
    pub payer: Pubkey,
}

/// A poke was finalized and forwarded to the consumer via CPI.
#[event]
pub struct PokeFinalized {
    pub payer: Pubkey,
    pub wat: [u8; 32],
    pub proof_uri: String,
    pub consumer_program: Pubkey,
    pub consumer_store: Pubkey,
}

/// The config owner changed.
#[event]
pub struct OwnerUpdated {
    pub old_owner: Pubkey,
    pub new_owner: Pubkey,
}

/// A validator was added to the registry.
#[event]
pub struct ValidatorLifted {
    pub validator: [u8; 20],
}

/// A validator was removed from the registry.
#[event]
pub struct ValidatorDropped {
    pub validator: [u8; 20],
}

/// The signature threshold changed.
#[event]
pub struct BarUpdated {
    pub old_bar: u8,
    pub new_bar: u8,
}

/// The registry revision advanced. In-flight scratches under the previous
/// revision are stranded.
#[event]
pub struct RegistryRevBumped {
    pub new_rev: u64,
}

//------------------------------------------------------------------------------
// Errors

#[error_code]
pub enum VerifierError {
    // Authority / init
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("Caller is not the config owner")]
    NotOwner,

    // Config
    #[msg("`bar` must be non-zero")]
    InvalidBar,

    // Signatures
    #[msg("Signature invalid")]
    SignatureInvalid,

    // Registry
    #[msg("Validator address is zero")]
    ZeroValidator,
    #[msg("Validator id slot already taken by a different address")]
    ValidatorSlotTaken,
    #[msg("Recovered address is zero")]
    RecoveredAddressIsZero,
    #[msg("Recovered address is not a registered validator")]
    UnknownValidator,

    // Scratch / poke
    #[msg("Scratch was opened under an older registry revision")]
    StaleScratch,
    #[msg("Scratch digest does not match the finalized message")]
    ScratchDigestMismatch,
    #[msg("A validator signed more than once")]
    DuplicateSigner,
    #[msg("Signature count is below `bar`")]
    BarNotReached,
}

impl From<CryptoError> for VerifierError {
    fn from(e: CryptoError) -> Self {
        match e {
            CryptoError::SignatureInvalid => VerifierError::SignatureInvalid,
        }
    }
}

/// Lets a `CryptoResult` be `?`-ed straight into an instruction handler.
impl From<CryptoError> for Error {
    fn from(e: CryptoError) -> Self {
        VerifierError::from(e).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero_cfg() -> Box<VerifierConfig> {
        // A zero-initialized config: all slots are empty, `bar` is 0, `epoch`
        // is 0. The tests do not depend on those fields.
        Box::new(bytemuck::Zeroable::zeroed())
    }

    #[track_caller]
    fn assert_err<T: std::fmt::Debug>(res: Result<T>, expected: &str) {
        match res {
            Ok(v) => panic!("expected {expected}, got Ok({v:?})"),
            Err(err) => {
                let s = format!("{err:?}");
                assert!(s.contains(expected), "expected {expected}, got {s}");
            }
        }
    }

    #[test]
    fn validator_id_of_returns_slot_id_for_registered() {
        let mut cfg = zero_cfg();
        let addr: [u8; 20] = [
            0xAB, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
        ];
        cfg.validators[0xAB] = addr;
        let id = cfg.validator_id_of(&addr).unwrap();
        assert_eq!(id, 0xAB);
    }

    /// The zero address is rejected even if the corresponding slot is empty.
    /// The check is local to this method and does not rely on `lift`.
    #[test]
    fn validator_id_of_rejects_zero_address() {
        let cfg = zero_cfg();
        assert_err(cfg.validator_id_of(&[0u8; 20]), "RecoveredAddressIsZero");
    }

    /// The zero address is rejected even if the corresponding slot somehow
    /// holds the zero address. This is the defense-in-depth check for M-2.
    /// A future change to `lift` that admits the zero address cannot open a
    /// hole here.
    #[test]
    fn validator_id_of_rejects_zero_address_even_if_slot_matches() {
        let mut cfg = zero_cfg();
        cfg.validators[0] = [0u8; 20];
        assert_err(cfg.validator_id_of(&[0u8; 20]), "RecoveredAddressIsZero");
    }

    #[test]
    fn validator_id_of_rejects_empty_slot() {
        let cfg = zero_cfg();
        let addr: [u8; 20] = [
            0xAB, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
        ];
        assert_err(cfg.validator_id_of(&addr), "UnknownValidator");
    }

    #[test]
    fn validator_id_of_rejects_slot_with_different_address() {
        let mut cfg = zero_cfg();
        let registered: [u8; 20] = [
            0xAB, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
        ];
        let recovered: [u8; 20] = [
            0xAB, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9,
        ];
        cfg.validators[0xAB] = registered;
        assert_err(cfg.validator_id_of(&recovered), "UnknownValidator");
    }
}
