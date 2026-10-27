//! The onchain verifier for Chronicle uScribe oracles.
//!
//! See [`verifier`] for the program itself.

use anchor_lang::prelude::*;
use anchor_lang::AccountsExit;
use solana_program::program::set_return_data;

use consumer_interface::{cpi_poke, PokeArgs};

/// EVM-compatible signature verification.
pub mod crypto;

use crypto::{chronicle_signed_message, recover_evm_address, CryptoError, Signature, SCHEME_ECDSA};

declare_id!("BWbq7GfmW6C2Sfyxb2TLiTgdZknnopDYCJWEiKivQMV4");

/// # uScribe Verifier
///
/// The onchain verifier for uScribe oracles. Its message digests agree byte for
/// byte with the EVM version.
///
/// [`VerifierConfig`] is a singleton at the PDA `[b"verifier"]`. It holds the
/// validator set, the signature threshold `bar`, and the authority.
///
/// A poke can come in more than one transaction. Signatures collect in a
/// [`PokeScratch`], one per `(payer, wat)`, until they reach `bar`. The
/// finalize step then sends the payload to the consumer. The poke signer
/// signs that CPI. It is the PDA `["poke", args.digest()]`, thus the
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
/// - `authority` - controls the validator set and `bar`.
///
/// ---
///
/// Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>
#[program]
pub mod verifier {
    use super::*;

    /// Starts the config with an authority.
    ///
    /// `bar` is set to 255 to ensure poking is not possible.
    ///
    /// Arguments:
    /// * `authority` - Controls the validator set and `bar`
    ///
    /// Only callable by the program upgrade authority.
    pub fn init(ctx: Context<Init>, authority: Pubkey) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_init()?;
        cfg.authority = authority;
        cfg.bar = u8::MAX;
        cfg.bump = ctx.bumps.config;
        emit!(VerifierAuthorityUpdated {
            old_authority: Pubkey::default(),
            new_authority: authority
        });
        emit!(BarUpdated {
            old_bar: 0,
            new_bar: u8::MAX
        });
        Ok(())
    }

    //--------------------------------------------------------------------------
    // Management Functions

    /// Gives the config to a new authority.
    ///
    /// Only callable by the authority.
    pub fn set_authority(ctx: Context<AuthorityOnly>, new_authority: Pubkey) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        if cfg.authority != new_authority {
            emit!(VerifierAuthorityUpdated {
                old_authority: cfg.authority,
                new_authority
            });
            cfg.authority = new_authority;
        }
        Ok(())
    }

    /// Sets `bar`.
    ///
    /// Arguments:
    /// * `bar` - The number of different validators a message needs
    ///
    /// Only callable by the authority.
    pub fn set_bar(ctx: Context<AuthorityOnly>, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);

        let mut cfg = ctx.accounts.config.load_mut()?;
        if cfg.bar == bar {
            return Ok(());
        }

        emit!(BarUpdated {
            old_bar: cfg.bar,
            new_bar: bar
        });
        cfg.bar = bar;
        Ok(())
    }

    /// Adds validators.
    ///
    /// Arguments:
    /// * `validators` - The EVM addresses to add
    ///
    /// Only callable by the authority.
    pub fn lift(ctx: Context<AuthorityOnly>, validators: Vec<[u8; 20]>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let slot = &mut cfg.validators[addr[0] as usize];
            // The slot must either be empty or already hold the address.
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
            cfg.bump_validator_set_rev();
            emit!(ValidatorSetRevBumped {
                new_rev: cfg.validator_set_rev()
            });
        }

        Ok(())
    }

    /// Removes validators.
    ///
    /// Fails if:
    /// * An address is zero
    ///
    /// Arguments:
    /// * `validators` - The EVM addresses to remove
    ///
    /// Only callable by the authority.
    pub fn drop(ctx: Context<AuthorityOnly>, validators: Vec<[u8; 20]>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let slot = &mut cfg.validators[addr[0] as usize];
            // NO-OP if validator not lifted.
            if *slot == addr {
                *slot = [0u8; 20];
                changed = true;
                emit!(ValidatorDropped { validator: addr });
            }
        }

        // A new revision makes each open scratch stale.
        if changed {
            cfg.bump_validator_set_rev();
            emit!(ValidatorSetRevBumped {
                new_rev: cfg.validator_set_rev()
            });
        }

        Ok(())
    }

    //--------------------------------------------------------------------------
    // Poke Verification
    //
    // One transaction cannot always hold `bar` ECDSA signatures. Thus the
    // work goes into three steps, and a scratch PDA keeps the progress:
    //
    //   1. `poke_open(wat, digest)` binds the payer's scratch to `digest`.
    //   2. `poke_accumulate(sigs)` checks each signature and records the
    //      signer in the scratch bloom.
    //   3. `poke_finalize(wat, payload, proof_uri)` checks that the scratch
    //      holds `bar` signatures, spends them, then pokes the consumer. The
    //      poke signer `["poke", args.digest()]` signs that CPI.
    //
    // There is one scratch per `(payer, wat)`. A relay uses it again for each
    // poke of the same consumer. `poke_close` returns its rent.
    //
    // The consumer must check that the signer is the poke signer for the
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
    /// Arguments:
    /// * `wat` - The consumer this scratch is for
    /// * `digest` - The digest the signatures must sign
    pub fn poke_open(ctx: Context<PokeOpen>, wat: [u8; 32], digest: [u8; 32]) -> Result<()> {
        let payer = ctx.accounts.payer.key();
        let validator_set_rev = ctx.accounts.config.load()?.validator_set_rev();

        // Return if exact scratch exists already.
        let scratch = &ctx.accounts.scratch;
        if scratch.payer == payer
            && scratch.wat == wat
            && scratch.digest == digest
            && scratch.validator_set_rev == validator_set_rev
        {
            return Ok(());
        }

        ctx.accounts.scratch.set_inner(PokeScratch {
            payer,
            wat,
            digest,
            bloom: [0; 4],
            validator_set_rev,
            bump: ctx.bumps.scratch,
        });
        emit!(PokeOpened { wat, digest, payer });
        Ok(())
    }

    /// Checks each signature against the scratch digest and records its
    /// signer.
    ///
    /// Fails if:
    /// * The scratch is stale
    /// * A signature is bad
    /// * A signer is not a validator
    ///
    /// Arguments:
    /// * `sigs` - The ECDSA signatures to check
    ///
    /// Only callable by the key that opened the scratch.
    pub fn poke_accumulate(ctx: Context<PokeAccumulate>, sigs: Vec<Signature>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &mut ctx.accounts.scratch;
        scratch.check_validator_set_rev(&cfg)?;

        let mut added = Vec::with_capacity(sigs.len());
        for sig in &sigs {
            let addr = recover_evm_address(&scratch.digest, sig)?;
            let id = cfg.validator_id_of(&addr)?;
            if scratch.record(id) {
                added.push(id);
            }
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
    /// valid signatures under the current validator set.
    ///
    /// Fails if:
    /// * The scratch is stale
    /// * The scratch holds fewer signers than `bar`
    ///
    /// Read only. Anyone can call it.
    pub fn poke_verify(ctx: Context<PokeVerify>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        scratch.check_validator_set_rev(&cfg)?;
        scratch.check_bar_reached(&cfg)?;
        set_return_data(&scratch.digest);
        Ok(())
    }

    /// Finalizes a poke. It checks that the scratch holds `bar` signatures for
    /// `(wat, payload, proof_uri)`, then pokes the consumer. The poke signer
    /// for those arguments signs that CPI. The signatures are spend ensuring
    /// one accumulation only pokes exactly one consumer.
    ///
    /// Note that there is no replay protection. The signatures stay valid,
    /// allowing the same payload to be accumulated and finalized again.
    ///
    /// Fails if:
    /// * The scratch is stale
    /// * The digest does not agree with the arguments
    /// * The scratch holds fewer signers than `bar`
    /// * `poke_signer` is not the PDA for the arguments
    ///
    /// Arguments:
    /// * `wat` - The consumer id. It must agree with the consumer
    /// * `payload` - The poke payload. The verifier does not read it
    /// * `proof_uri` - The URI of the proof. The verifier does not read it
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
        scratch.check_validator_set_rev(&cfg)?;
        scratch.check_bar_reached(&cfg)?;

        require!(scratch.wat == wat, VerifierError::ScratchWatMismatch);
        let digest = chronicle_signed_message(&SCHEME_ECDSA, &wat, &payload, &proof_uri);
        require!(
            scratch.digest == digest,
            VerifierError::ScratchDigestMismatch
        );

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

        // Clear bloom before CPI to prevent consumer from reentering and
        // poking again.
        ctx.accounts.scratch.bloom = [0; 4];
        ctx.accounts.scratch.exit(&crate::ID)?;

        cpi_poke(
            ctx.program_id,
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.poke_signer.to_account_info(),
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

/// The one global verifier config, at the PDA `[b"verifier"]`.
///
/// `zero_copy`, because a read of the validator array would overflow the BPF
/// stack. Every field has `align == 1`, so `repr(C)` gives no padding.
#[account(zero_copy)]
#[repr(C)]
pub struct VerifierConfig {
    /// Validator addresses at `id = address[0]`. A zero entry is an empty
    /// slot.
    pub validators: [[u8; 20]; VALIDATOR_SLOTS],
    /// Controls the validator set and `bar`.
    pub authority: Pubkey,
    /// The number of different validators a poke needs.
    pub bar: u8,
    /// PDA bump seed.
    pub bump: u8,
    /// Bumped by each `lift` and `drop`. A scratch opened under an older
    /// revision is stale. Bytes, not `u64`, to keep the layout free of
    /// padding.
    pub validator_set_rev: [u8; 8],
}

impl VerifierConfig {
    /// The only seed of the config PDA, which makes it a singleton.
    pub const SEED: &'static [u8] = b"verifier";

    /// The config PDA and its bump.
    pub fn find_pda() -> (Pubkey, u8) {
        Pubkey::find_program_address(&[Self::SEED], &crate::ID)
    }

    /// The current validator set revision.
    pub fn validator_set_rev(&self) -> u64 {
        u64::from_le_bytes(self.validator_set_rev)
    }

    /// Increments the validator set revision.
    fn bump_validator_set_rev(&mut self) {
        self.validator_set_rev = self.validator_set_rev().saturating_add(1).to_le_bytes();
    }

    /// Returns the validator id of an EVM address.
    ///
    /// Fails if:
    /// * The address is zero
    /// * Its slot holds a different address
    pub fn validator_id_of(&self, addr: &[u8; 20]) -> Result<u8> {
        require!(*addr != [0u8; 20], VerifierError::RecoveredAddressIsZero);
        let id = addr[0];
        require!(
            self.validators[id as usize] == *addr,
            VerifierError::UnknownValidator
        );
        Ok(id)
    }
}

/// Collects the signatures of one poke, one scratch per `(payer, wat)`. Not
/// closed by finalize, so the relay reuses it.
///
/// PDA seeds: `[b"scratch", payer, wat]`.
#[account]
#[derive(InitSpace)]
pub struct PokeScratch {
    /// The account that opened the scratch.
    pub payer: Pubkey,
    /// The consumer this scratch belongs to.
    pub wat: [u8; 32],
    /// The digest the signatures must sign. A `poke_open` for another digest
    /// resets it.
    pub digest: [u8; 32],
    /// A 256-bit bloom of the validator ids that signed `digest`. Finalize
    /// clears it.
    pub bloom: [u64; 4],
    /// The `validator_set_rev` at `poke_open`. Stale once the validator set changes.
    pub validator_set_rev: u64,
    /// PDA bump seed.
    pub bump: u8,
}

impl PokeScratch {
    /// The first seed of a scratch PDA. The rest are the payer and the `wat`.
    pub const SEED: &'static [u8] = b"scratch";

    /// The scratch PDA of `(payer, wat)` and its bump.
    pub fn find_pda(payer: &Pubkey, wat: &[u8; 32]) -> (Pubkey, u8) {
        Pubkey::find_program_address(&[Self::SEED, payer.as_ref(), wat], &crate::ID)
    }

    /// The number of different signers in `bloom`.
    pub fn signer_count(&self) -> u32 {
        self.bloom.iter().map(|w| w.count_ones()).sum()
    }

    /// Records that validator `id` signed.
    ///
    /// True if this call sets `id`'s bit, false if it was already set.
    pub fn record(&mut self, id: u8) -> bool {
        let (word, mask) = ((id >> 6) as usize, 1u64 << (id & 63));
        let is_new = (self.bloom[word] & mask) == 0;
        self.bloom[word] |= mask;
        is_new
    }

    /// Fails unless the scratch holds the current validator set revision.
    pub fn check_validator_set_rev(&self, cfg: &VerifierConfig) -> Result<()> {
        require!(
            self.validator_set_rev == cfg.validator_set_rev(),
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
pub struct Init<'info> {
    /// The config this call makes.
    #[account(
        init,
        payer = payer,
        space = 8 + std::mem::size_of::<VerifierConfig>(),
        seeds = [VerifierConfig::SEED],
        bump
    )]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// Pays the rent, and must be the upgrade authority.
    #[account(mut)]
    pub payer: Signer<'info>,
    /// The program upgrade authority must be the signer.
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Verifier>,
    /// Holds the upgrade authority the constraint compares.
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    /// Funds the new account.
    pub system_program: Program<'info, System>,
}

/// The context of each instruction that only the authority can call.
#[derive(Accounts)]
pub struct AuthorityOnly<'info> {
    /// The config this call changes.
    #[account(
        mut,
        seeds = [VerifierConfig::SEED],
        bump = config.load()?.bump,
        has_one = authority @ VerifierError::NotAuthority
    )]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// Must be the config authority.
    pub authority: Signer<'info>,
}

/// Opens the payer's scratch for `wat`.
#[derive(Accounts)]
#[instruction(wat: [u8; 32])]
pub struct PokeOpen<'info> {
    /// The config this call reads.
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// One scratch PDA per `(payer, wat)`.
    /// The PDA seeds are `[b"scratch", payer, wat]`.
    #[account(
        init_if_needed,
        payer = payer,
        space = 8 + PokeScratch::INIT_SPACE,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), wat.as_ref()],
        bump
    )]
    pub scratch: Account<'info, PokeScratch>,
    /// Owns the scratch and pays its rent.
    #[account(mut)]
    pub payer: Signer<'info>,
    /// Funds the scratch on the first open.
    pub system_program: Program<'info, System>,
}

/// Accumulates signatures into the payer's scratch.
/// Only callable by the key that opened the scratch.
#[derive(Accounts)]
pub struct PokeAccumulate<'info> {
    /// The config this call reads.
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// The scratch the signatures collect in.
    #[account(
        mut,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    /// Must be the key that opened the scratch, which the seeds enforce.
    pub payer: Signer<'info>,
}

/// Finalizes the poke and CPIs the consumer.
/// Only callable by the key that opened the scratch.
#[derive(Accounts)]
pub struct PokeFinalize<'info> {
    /// The config this call reads.
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// Writable, because finalize spends the signatures it holds.
    #[account(
        mut,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    /// Must be the key that opened the scratch, which the seeds enforce.
    pub payer: Signer<'info>,
    /// The PDA `["poke", args.digest()]` of this program. It signs the
    /// CPI. The digest comes from the arguments, thus the address is checked
    /// at runtime.
    /// CHECK: `cpi_poke` derives it and compares.
    pub poke_signer: UncheckedAccount<'info>,
    /// CHECK: The consumer program to poke.
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: the consumer account. The consumer program validates it.
    #[account(mut)]
    pub consumer: UncheckedAccount<'info>,
}

/// Read-only poke verification.
/// Callable by anyone.
#[derive(Accounts)]
pub struct PokeVerify<'info> {
    /// The config this call reads.
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// The scratch to read. Any key may name one.
    pub scratch: Account<'info, PokeScratch>,
}

/// Closes the scratch and refunds its rent to the opener. Only the
/// scratch's opener may close.
#[derive(Accounts)]
pub struct PokeClose<'info> {
    /// The scratch to close.
    #[account(
        mut,
        close = payer,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    /// Must be the key that opened the scratch, and takes the rent back.
    #[account(mut)]
    pub payer: Signer<'info>,
}

//------------------------------------------------------------------------------
// Events

/// A relay bound their scratch to a digest.
#[event]
pub struct PokeOpened {
    /// The consumer the poke is for.
    pub wat: [u8; 32],
    /// The digest the signatures must sign.
    pub digest: [u8; 32],
    /// The key that opened the scratch.
    pub payer: Pubkey,
}

/// Signatures were verified and recorded into a scratch.
#[event]
pub struct PokeAccumulated {
    /// The consumer the poke is for.
    pub wat: [u8; 32],
    /// The key that opened the scratch.
    pub payer: Pubkey,
    /// The validator ids this call recorded.
    pub added: Vec<u8>,
    /// The signers in the scratch after this call.
    pub total_signatures: u32,
}

/// A scratch was closed and its rent refunded to the opener.
#[event]
pub struct PokeClosed {
    /// The consumer the poke is for.
    pub wat: [u8; 32],
    /// The key that opened the scratch.
    pub payer: Pubkey,
}

/// A poke was finalized and forwarded to the consumer via CPI.
#[event]
pub struct PokeFinalized {
    /// The key that opened the scratch.
    pub payer: Pubkey,
    /// The consumer the poke is for.
    pub wat: [u8; 32],
    /// The URI of the proof, as given to the consumer.
    pub proof_uri: String,
    /// The program that owns the consumer.
    pub consumer_program: Pubkey,
    /// The consumer account poked.
    pub consumer: Pubkey,
}

/// The config authority changed.
#[event]
pub struct VerifierAuthorityUpdated {
    /// The authority before this call.
    pub old_authority: Pubkey,
    /// The authority after this call.
    pub new_authority: Pubkey,
}

/// A validator was added to the validator set.
#[event]
pub struct ValidatorLifted {
    /// The validator's EVM address.
    pub validator: [u8; 20],
}

/// A validator was removed from the validator set.
#[event]
pub struct ValidatorDropped {
    /// The validator's EVM address.
    pub validator: [u8; 20],
}

/// The signature threshold changed.
#[event]
pub struct BarUpdated {
    /// The threshold before this call.
    pub old_bar: u8,
    /// The threshold after this call.
    pub new_bar: u8,
}

/// The validator set revision advanced. Open scratches are now stale.
#[event]
pub struct ValidatorSetRevBumped {
    /// The revision after this call.
    pub new_rev: u64,
}

//------------------------------------------------------------------------------
// Errors

/// Why an instruction failed.
#[error_code(offset = 6000)]
pub enum VerifierError {
    // Authority / init
    /// The signer is not this program's upgrade authority.
    #[msg("not upgrade authority")]
    NotUpgradeAuthority,
    /// The signer is not the config authority.
    #[msg("not authority")]
    NotAuthority,

    // Config
    /// A `bar` of zero would let any poke through.
    #[msg("zero bar")]
    InvalidBar,

    // Signatures
    /// The signature did not recover an address.
    #[msg("invalid signature")]
    SignatureInvalid,

    // Validator Set
    /// The zero address cannot be lifted.
    #[msg("zero validator")]
    ZeroValidator,
    /// Another address already holds that slot.
    #[msg("slot taken")]
    ValidatorSlotTaken,
    /// The signature recovered the zero address.
    #[msg("zero address recovered")]
    RecoveredAddressIsZero,
    /// The recovered address is not a lifted validator.
    #[msg("unknown validator")]
    UnknownValidator,

    // Scratch / poke
    /// The validator set changed after the scratch was opened.
    #[msg("stale scratch")]
    StaleScratch,
    /// The finalized message is not what the scratch holds.
    #[msg("digest mismatch")]
    ScratchDigestMismatch,
    /// The scratch holds fewer signers than `bar`.
    #[msg("bar not reached")]
    BarNotReached,
    /// The finalized `wat` is not the scratch's.
    #[msg("wat mismatch")]
    ScratchWatMismatch,
}

impl From<CryptoError> for VerifierError {
    fn from(e: CryptoError) -> Self {
        match e {
            CryptoError::SignatureInvalid => VerifierError::SignatureInvalid,
        }
    }
}

impl From<CryptoError> for Error {
    fn from(e: CryptoError) -> Self {
        VerifierError::from(e).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn zero_cfg() -> Box<VerifierConfig> {
        Box::new(bytemuck::Zeroable::zeroed())
    }

    /// A scratch holding nothing, as `poke_open` leaves it.
    fn empty_scratch() -> PokeScratch {
        PokeScratch {
            payer: Pubkey::default(),
            wat: [0u8; 32],
            digest: [0u8; 32],
            bloom: [0u64; 4],
            validator_set_rev: 0,
            bump: 0,
        }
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

    #[test]
    fn validator_id_of_rejects_zero_address() {
        let cfg = zero_cfg();
        assert_err(cfg.validator_id_of(&[0u8; 20]), "RecoveredAddressIsZero");
    }

    /// The zero address is rejected even if the corresponding slot somehow
    /// holds the zero address. This is a defense-in-depth check.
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

    //--------------------------------------------------------------------------
    // PokeScratch

    #[test]
    fn record_is_idempotent_if_id_repeats() {
        let mut scratch = empty_scratch();
        assert!(scratch.record(7));
        assert!(!scratch.record(7), "the id was recorded already");
        assert_eq!(scratch.signer_count(), 1, "the repeat changed nothing");
    }

    #[test]
    fn check_bar_reached_at_and_below_bar() {
        let mut cfg = zero_cfg();
        cfg.bar = 2;
        let mut scratch = empty_scratch();

        assert_err(scratch.check_bar_reached(&cfg), "BarNotReached");
        scratch.record(1);
        assert_err(scratch.check_bar_reached(&cfg), "BarNotReached");

        scratch.record(2);
        scratch.check_bar_reached(&cfg).unwrap();

        // More than `bar` is still enough.
        scratch.record(3);
        scratch.check_bar_reached(&cfg).unwrap();
    }

    #[test]
    fn check_validator_set_rev_fails_if_revision_moved() {
        let mut cfg = zero_cfg();
        let mut scratch = empty_scratch();
        scratch.validator_set_rev = cfg.validator_set_rev();
        scratch.check_validator_set_rev(&cfg).unwrap();

        cfg.bump_validator_set_rev();
        assert_err(scratch.check_validator_set_rev(&cfg), "StaleScratch");
    }

    //--------------------------------------------------------------------------
    // VerifierConfig

    /// The revision is bytes, not a `u64`, to keep the `zero_copy` layout free
    /// of padding.
    #[test]
    fn validator_set_rev_round_trips_through_bytes() {
        let mut cfg = zero_cfg();
        for rev in [0u64, 1, 255, 256, u64::MAX - 1, u64::MAX] {
            cfg.validator_set_rev = rev.to_le_bytes();
            assert_eq!(cfg.validator_set_rev(), rev);
        }
    }

    #[test]
    fn bump_validator_set_rev_saturates_at_max() {
        let mut cfg = zero_cfg();
        cfg.bump_validator_set_rev();
        assert_eq!(cfg.validator_set_rev(), 1);

        cfg.validator_set_rev = u64::MAX.to_le_bytes();
        cfg.bump_validator_set_rev();
        assert_eq!(
            cfg.validator_set_rev(),
            u64::MAX,
            "a wrap would unstale every scratch"
        );
    }

    //--------------------------------------------------------------------------
    // Errors

    /// This program numbers its errors from 6000, in declaration order, so a
    /// new variant must not move one that exists, and the range is its own.
    #[test]
    fn error_codes() {
        for (err, code) in [
            (VerifierError::NotUpgradeAuthority, 6000),
            (VerifierError::NotAuthority, 6001),
            (VerifierError::InvalidBar, 6002),
            (VerifierError::SignatureInvalid, 6003),
            (VerifierError::ZeroValidator, 6004),
            (VerifierError::ValidatorSlotTaken, 6005),
            (VerifierError::RecoveredAddressIsZero, 6006),
            (VerifierError::UnknownValidator, 6007),
            (VerifierError::StaleScratch, 6008),
            (VerifierError::ScratchDigestMismatch, 6009),
            (VerifierError::BarNotReached, 6010),
            (VerifierError::ScratchWatMismatch, 6011),
        ] {
            assert_eq!(u32::from(err), code, "{err:?}");
        }
    }

    //--------------------------------------------------------------------------
    // Properties

    proptest! {
        #[test]
        fn prop_record_sets_one_bit_per_id(id: u8) {
            let mut scratch = empty_scratch();
            prop_assert!(scratch.record(id));
            prop_assert_eq!(scratch.signer_count(), 1);
            prop_assert!(!scratch.record(id));
            prop_assert_eq!(scratch.signer_count(), 1);
        }

        #[test]
        fn prop_record_counts_distinct_ids(
            ids in prop::collection::hash_set(any::<u8>(), 0..=64),
        ) {
            let mut scratch = empty_scratch();
            for &id in &ids {
                prop_assert!(scratch.record(id));
            }
            prop_assert_eq!(scratch.signer_count() as usize, ids.len());
        }
    }
}
