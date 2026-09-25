use anchor_lang::prelude::*;
use solana_program::program::set_return_data;

use consumer_interface::{cpi_poke, PokeArgs};

pub mod crypto;

use crypto::{chronicle_signed_message, recover_evm_address, CryptoError, Signature, SCHEME_ECDSA};

declare_id!("GGSyn1H7HAuw9cKs59rKsmaDyMxX6rY26WwX8ByQWL9o");

/// # uScribe Verifier
///
/// The onchain verifier for uScribe oracles. Its message digests agree byte for
/// byte with the EVM version.
///
/// [`VerifierConfig`] is a singleton at the PDA `[b"verifier"]`. It holds the
/// validator registry, the signature threshold `bar`, and the owner.
///
/// A poke can come in more than one transaction. Signatures collect in a
/// [`PokeScratch`], one per `(payer, wat)`, until they reach `bar`. The
/// finalize step then sends the payload to the consumer. The poke authority
/// signs that CPI. It is the PDA `["poke", poke_digest(args)]`, thus the
/// signature is bound to the arguments. A program that receives it cannot
/// pass it on with a different payload. See the consumer interface crate.
///
/// ## Replay Protection
///
/// The verifier keeps no state for replay protection. It shows only that the
/// current registered validators signed a payload at some time. The consumer
/// must refuse stale or repeated payloads.
///
/// ## Roles
///
/// - `owner` - controls the validator set and `bar`.
///
/// ---
///
/// Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>
#[program]
pub mod verifier {
    use super::*;

    /// Starts the config with an owner and a signature threshold.
    ///
    /// Only callable by the program upgrade authority.
    ///
    /// * `owner` - Controls the validator set and `bar`.
    /// * `bar` - The number of different validators a message needs.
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

    /// Gives the config to a new owner.
    ///
    /// Only callable by the owner.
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

    /// Adds validators.
    ///
    /// * `validators` - The EVM addresses to add.
    ///
    /// Only callable by the owner.
    pub fn lift(ctx: Context<OwnerOnly>, validators: Vec<[u8; 20]>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let slot = &mut cfg.validators[addr[0] as usize];
            // The slot must be empty, or hold this same address.
            if *slot == [0u8; 20] {
                *slot = addr;
                changed = true;
                emit!(ValidatorLifted { validator: addr });
            } else {
                require!(*slot == addr, VerifierError::ValidatorSlotTaken);
            }
        }

        // A new revision makes each open scratch stale.
        if changed {
            cfg.bump_registry_rev();
            emit!(RegistryRevBumped {
                new_rev: cfg.registry_rev()
            });
        }

        Ok(())
    }

    /// Removes validators.
    ///
    /// * `ids` - The ids to remove.
    ///
    /// Only callable by the owner.
    pub fn drop(ctx: Context<OwnerOnly>, ids: Vec<u8>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for id in ids {
            let slot = cfg.validators[id as usize];
            // An empty slot needs no event. Thus a repeat call is safe.
            if slot != [0u8; 20] {
                cfg.validators[id as usize] = [0u8; 20];
                changed = true;
                emit!(ValidatorDropped { validator: slot });
            }
        }

        // A new revision makes each open scratch stale.
        if changed {
            cfg.bump_registry_rev();
            emit!(RegistryRevBumped {
                new_rev: cfg.registry_rev()
            });
        }

        Ok(())
    }

    /// Sets `bar`.
    ///
    /// * `bar` - The number of different validators a message needs.
    ///
    /// Only callable by the owner.
    pub fn set_bar(ctx: Context<OwnerOnly>, bar: u8) -> Result<()> {
        // Return early if possible.
        let mut cfg = ctx.accounts.config.load_mut()?;
        if cfg.bar == bar {
            return Ok(());
        }

        // Otherwise update state.
        require!(bar != 0, VerifierError::InvalidBar);
        emit!(BarUpdated {
            old_bar: cfg.bar,
            new_bar: bar
        });
        cfg.bar = bar;
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Poke Verification
    //
    // One transaction cannot always hold `bar` ECDSA signatures. Thus the
    // work goes into three steps, and a scratch PDA keeps the progress:
    //
    //   1. `poke_open(wat, digest)` binds the payer's scratch to `digest`.
    //   2. `poke_accumulate(sigs)` checks each signature and records the
    //      signer in the scratch bloom.
    //   3. `poke_finalize(wat, payload, proof_uri)` checks that the scratch
    //      holds `bar` signatures, then pokes the consumer. The poke
    //      authority `["poke", poke_digest(args)]` signs that CPI.
    //
    // There is one scratch per `(payer, wat)`. A relayer uses it again for
    // each poke of the same consumer. `poke_close` returns its rent.
    //
    // The consumer must check that the signer is the poke authority for the
    // arguments it receives, and that the `wat` is its own, before it trusts
    // the payload. The poke digest is not the signed message. Thus the
    // consumer needs no knowledge of the signature scheme.
    //
    // `poke_verify` is a read-only alternative. Anyone can call it. It
    // returns the digest once the scratch holds `bar` signatures.

    /// Binds the payer's scratch for `wat` to `digest`. It clears the
    /// signatures from before. The first call for a `(payer, wat)` pair makes
    /// the account.
    ///
    /// * `wat` - The consumer this scratch is for.
    /// * `digest` - The digest the signatures must sign.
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

    /// Checks each signature against the scratch digest and records its
    /// signer.
    ///
    /// It fails on a stale scratch, a bad signature, a signer that is not a
    /// validator, and a signer that already signed.
    ///
    /// * `sigs` - The ECDSA signatures to check.
    ///
    /// Only callable by the key that opened the scratch.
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

    /// Returns the scratch digest if the scratch holds `bar` different
    /// signatures under the current registry.
    ///
    /// Anyone can call it, and it writes nothing. A program can call it to
    /// show that enough validators signed this message. It fails on a stale
    /// scratch, and on a scratch below `bar`.
    pub fn poke_verify(ctx: Context<PokeVerify>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        scratch.check_registry_rev(&cfg)?;

        scratch.check_bar_reached(&cfg)?;
        set_return_data(&scratch.digest);
        Ok(())
    }

    /// Ends a poke. It checks that the scratch holds `bar` signatures for
    /// `(wat, payload, proof_uri)`, then pokes the consumer. The poke
    /// authority for those arguments signs that CPI.
    ///
    /// The scratch stays for the next poke of the same consumer by the same
    /// relayer.
    ///
    /// It fails on a stale scratch, on a digest that does not agree, on a
    /// scratch below `bar`, and on a `poke_authority` account that is not
    /// the PDA for the arguments (`WrongPokeAuthority`, from the consumer
    /// interface).
    ///
    /// * `wat` - The consumer id. It must agree with the consumer.
    /// * `payload` - The poke payload. The verifier does not read it.
    /// * `proof_uri` - The URI of the proof. The verifier does not read it.
    ///
    /// Only callable by the key that opened the scratch.
    pub fn poke_finalize<'info>(
        ctx: Context<'info, PokeFinalize<'info>>,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
    ) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        scratch.check_registry_rev(&cfg)?;

        // The scratch is keyed by `wat`.
        // Should be validated anyway by the message digest.
        require!(scratch.wat == wat, VerifierError::ScratchWatMismatch);
        let digest = chronicle_signed_message(&SCHEME_ECDSA, &wat, &payload, &proof_uri);
        require!(
            scratch.digest == digest,
            VerifierError::ScratchDigestMismatch
        );
        scratch.check_bar_reached(&cfg)?;

        let args = PokeArgs {
            wat,
            payload,
            proof_uri,
        };
        emit!(PokeFinalized {
            payer: ctx.accounts.payer.key(),
            wat,
            proof_uri: args.proof_uri.clone(),
            consumer_program: ctx.accounts.consumer_program.key(),
            consumer: ctx.accounts.consumer.key(),
        });

        // Poke the consumer. The poke authority for `args` signs.
        cpi_poke(
            ctx.program_id,
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.poke_authority.to_account_info(),
            ctx.accounts.consumer.to_account_info(),
            ctx.remaining_accounts,
            args,
        )
    }

    /// Closes the scratch and returns its rent.
    ///
    /// Only callable by the key that opened the scratch.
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

/// The number of validator slots.
pub const VALIDATOR_SLOTS: usize = 256;

/// The one global verifier config. The PDA seeds are `[b"verifier"]`.
///
/// It is `zero_copy`. A read of the `256 * 20`-byte validator array would
/// overflow the BPF stack. `#[repr(C)]` fixes the byte layout. Each field has
/// `align == 1`. Thus the struct has no padding.
#[account(zero_copy)]
#[repr(C)]
pub struct VerifierConfig {
    /// Validator addresses at `id = address[0]`. A zero entry is an empty
    /// slot.
    pub validators: [[u8; 20]; VALIDATOR_SLOTS],
    /// Controls the validator set and `bar`.
    pub owner: Pubkey,
    /// The number of different validators a poke needs.
    pub bar: u8,
    /// PDA bump seed.
    pub bump: u8,
    /// The registry revision. Each `lift` and `drop` moves it forward. An
    /// open scratch holds the value from its `poke_open`. Thus a change to
    /// the registry makes that scratch stale. It is bytes, to keep the
    /// zero-copy layout free of padding.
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

    /// Returns the registry id of an EVM address. It fails if the address is
    /// zero, or if its slot holds a different address.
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

/// Collects signatures for one `(payer, wat)` pair. A poke needs it when the
/// signatures do not fit in one transaction.
///
/// `poke_open` binds it to a digest. `poke_accumulate` records each signer.
/// `poke_finalize` reads it. Finalize does not close it, thus the relayer
/// uses it again for the next poke.
///
/// PDA seeds: `[b"scratch", payer, wat]`.
#[account]
#[derive(InitSpace)]
pub struct PokeScratch {
    /// The account that opened the scratch.
    pub payer: Pubkey,
    /// The consumer this scratch belongs to.
    pub wat: [u8; 32],
    /// The digest the signatures must sign. Each `poke_open` resets it.
    pub digest: [u8; 32],
    /// A 256-bit bloom of the validator ids that signed `digest`.
    pub bloom: [u64; 4],
    /// The `registry_rev` at `poke_open`. A change to the registry makes
    /// this scratch stale until a new `poke_open`.
    pub registry_rev: u64,
    /// PDA bump seed.
    pub bump: u8,
}

impl PokeScratch {
    pub const SEED: &'static [u8] = b"scratch";

    /// The number of different signers in `bloom`.
    pub fn signer_count(&self) -> u32 {
        self.bloom.iter().map(|w| w.count_ones()).sum()
    }

    /// Records that validator `id` signed. It fails on a repeat.
    pub fn record(&mut self, id: usize) -> Result<()> {
        let (word, mask) = (id >> 6, 1u64 << (id & 63));
        require!(
            (self.bloom[word] & mask) == 0,
            VerifierError::DuplicateSigner
        );
        self.bloom[word] |= mask;
        Ok(())
    }

    /// Fails unless the scratch holds the current registry revision.
    pub fn check_registry_rev(&self, cfg: &VerifierConfig) -> Result<()> {
        require!(
            self.registry_rev == cfg.registry_rev(),
            VerifierError::StaleScratch
        );
        Ok(())
    }

    /// Fails unless the scratch holds `bar` different signers or more.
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

/// Makes the `VerifierConfig` singleton. The signer must be the program
/// upgrade authority.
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
    /// The program upgrade authority must be the signer.
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Verifier>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

/// The context of each instruction that only the owner can call.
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
    /// One scratch PDA per `(payer, wat)`. The PDA seeds are `[b"scratch", payer, wat]`.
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
/// Only callable by the key that opened the scratch.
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
/// Only callable by the key that opened the scratch.
#[derive(Accounts)]
pub struct PokeFinalize<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// Read only: finalize leaves the scratch for the next poke.
    #[account(
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    pub payer: Signer<'info>,
    /// The PDA `["poke", poke_digest(args)]` of this program. It signs the
    /// CPI. The digest comes from the arguments, thus the address is checked
    /// at run time.
    /// CHECK: `cpi_poke` derives it and compares.
    pub poke_authority: UncheckedAccount<'info>,
    /// CHECK: The consumer program to poke (any program exposing `poke`).
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: The consumer's per-wat store; validated by the consumer.
    #[account(mut)]
    pub consumer: UncheckedAccount<'info>,
}

/// Read-only poke verification.
/// Callable by anyone.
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
    pub consumer: Pubkey,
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
    #[msg("Finalize wat does not match the scratch wat")]
    ScratchWatMismatch,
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
        // A zero-initialized config: all slots are empty, `bar` is 0, `registry_rev`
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
