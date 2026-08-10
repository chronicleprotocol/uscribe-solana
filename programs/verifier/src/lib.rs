#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::program::set_return_data;

use consumer_interface::{ cpi_poke, PokeArgs };

pub mod crypto;

use crypto::{ chronicle_signed_message, recover_validator_id, scheme_ecdsa, EcdsaData };

declare_id!("Dnq2YmsdACNnCgyXgVtgwaDvgffTt68sgEKVue2XsgPY");

/// # Verifier: global config + poke entrypoint (uscribe)
///
/// The global verifier config holds the validator set and signature
/// threshold (`bar`). Poking is performed via a temporary PDA flow
/// allowing a single poke to be performed over several transactions.
/// Finalizing a poke emits the `proof_uri` and CPIs the consumer,
/// signed as the config PDA; the payload is opaque to the verifier.
///
/// The verifier after validating a poke can forward the poke payload
/// to a consumer using a signed CPI. The `consumer_interface` crate
/// defines the `poke` interface; [`crypto`] defines the message
/// validators sign and the recovery that checks their signatures.
/// 
/// Consumers MUST implement application specific logic to prevent
/// replayability issues. uScribe only verifies that the respective
/// validators attested to the payload at some point in time, ie
/// uScribe performs a stateless signature verification.
///
/// Note that this requires the payload to contain sufficient data for
/// the consumer logic to protect against replayability issues.
///
/// Protections against replayability issues MAY be including a nonce
/// in the payload or only accepting payloads with strictly
/// monotonically increasing timestamps.
///
/// Roles:
///     - `owner` - governs the validator set and `bar`.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
#[program]
pub mod verifier {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Bootstraps the config with its owner. Only callable by the program
    /// upgrade authority.
    ///
    /// `owner`: The address with the authority to lift/drop validators and change `bar`.
    /// `bar`: The number of distinct validators required to verify a message.
    pub fn initialize(ctx: Context<Initialize>, owner: Pubkey, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_init()?;
        cfg.owner = owner;
        cfg.bar = bar;
        cfg.bump = ctx.bumps.config;
        emit!(OwnerUpdated { old_owner: Pubkey::default(), new_owner: owner });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Role Management

    /// Hands the config to a new owner. Only callable by the owner.
    /// 
    /// `new_owner`: The new address with the authority to lift/drop
    ///  validators and change `bar`.
    pub fn set_owner(ctx: Context<OwnerOnly>, new_owner: Pubkey) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        // Only emit if the owner value has changed (idempotent).
        if cfg.owner != new_owner {
            emit!(OwnerUpdated { old_owner: cfg.owner, new_owner });
            cfg.owner = new_owner;
        }
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Validator Management

    /// Lifts validators into the registry. Only callable by the owner.
    /// 
    /// `validators`: The ethereum addresses of the validators to lift. Each address is
    ///  indexed by its first byte, which is used as the validator id.
    pub fn lift(ctx: Context<OwnerOnly>, validators: Vec<[u8; 20]>) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        let mut changed = false;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let slot = &mut cfg.validators[addr[0] as usize];
            // Require that the slot is either empty or already contains the same address.
            if *slot == [0u8; 20] {
                *slot = addr;
                changed = true;
                emit!(ValidatorLifted { validator: addr });
            } else {
                require!(*slot == addr, VerifierError::ValidatorSlotTaken);
            }
        }
        // A registry change invalidates in-flight signature scratches.
        if changed {
            cfg.bump_epoch();
        }
        Ok(())
    }

    /// Drops validators by id. Only callable by the owner.
    /// 
    /// `ids`: The ids of the validators to drop, which are the first bytes
    ///  of their ethereum addresses.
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
        // A registry change invalidates in-flight signature scratches.
        if changed {
            cfg.bump_epoch();
        }
        Ok(())
    }

    /// Updates `bar`. Only callable by the owner.
    /// 
    /// `bar`: The number of distinct validators required to verify a message.
    pub fn set_bar(ctx: Context<OwnerOnly>, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_mut()?;
        // Only emit if the bar value has changed (idempotent).
        if cfg.bar != bar {
            emit!(BarUpdated { old_bar: cfg.bar, new_bar: bar });
            cfg.bar = bar;
        }
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Poke Verification
    //
    // Due to solana transaction size limits it may not be possible to verify all ECDSA 
    // signatures required in a single tx. For this reason the verification is split 
    // over several transactions, with a scratch PDA used to store the temporary state.
    //      -  `poke_open(wat, digest)`: Bind the payer's scratch for `wat` to this
    //           digest, allocating it on first use. Discards any previous accumulation.
    //      -  `poke_accumulate(sigs)`: Verify and record the signers of `sigs`
    //           against the scratch's digest. Only callable by the scratch's opener.
    //      -  `poke_finalize(wat, payload, proof_uri)`: Succeeds if the scratch proves
    //           `bar` validators signed this message, then pokes the consumer.
    //
    // The scratch is seeded by `(payer, wat)`, so each relayer holds one per feed and reuses
    // it across pokes rather than paying rent per message. It is not closed on finalize;
    // `poke_close` reclaims the rent when retiring a relayer.
    //
    // The poke finalization requires a consumer program to receive the poke. The consumer
    // should receive the signed CPI from the verifier config PDA and verify the signature
    // as well as the `wat`.
    //
    // The `poke_verify` instruction is permissionless and allows any program to validate
    // that a poke scratch has accumulated at least `bar` signatures for a given digest.
    // This method can be used in situations where the poke forwarding is not applicable, such
    // as in a pull oracle implementation.

    /// Opens the payer's scratch for `wat` and binds it to `digest`.
    ///
    /// The PDA is seeded by `(payer, wat)`, so a relayer has exactly one scratch
    /// per feed and reuses it for every poke of that feed. Allocated on first
    /// use, then rewritten rather than reallocated. Nobody else can accumulate
    /// into, finalize, or close it.
    ///
    /// Reopening **discards** any existing accumulation.
    ///
    /// `wat`: The feed this scratch belongs to.
    /// `digest`: The digest to accumulate signatures for.
    pub fn poke_open(
        ctx: Context<PokeOpen>,
        wat: [u8; 32],
        digest: [u8; 32]
    ) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &mut ctx.accounts.scratch;
        scratch.wat = wat;
        scratch.digest = digest;
        scratch.epoch = cfg.epoch();
        scratch.payer = ctx.accounts.payer.key();
        scratch.signed = [0; 4];
        scratch.count = 0;
        scratch.bump = ctx.bumps.scratch;
        emit!(UPokeOpened { wat, digest, payer: scratch.payer });
        Ok(())
    }

    /// Verifies `sigs` against the scratch's digest and records their signers.
    /// Only callable by the scratch's opener. 
    /// 
    /// `sigs`: The ECDSA signatures to verify and accumulate.
    pub fn poke_accumulate(
        ctx: Context<PokeAccumulate>,
        sigs: Vec<EcdsaData>
    ) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &mut ctx.accounts.scratch;
        require!(scratch.epoch == cfg.epoch(), VerifierError::StaleScratch);

        let mut added = Vec::with_capacity(sigs.len());
        for sig in &sigs {
            let id = recover_validator_id(&cfg, &scratch.digest, sig)?;
            // The bitmap guarantees each validator counts once.
            let (word, mask) = (id >> 6, 1u64 << (id & 63));
            require!((scratch.signed[word] & mask) == 0, VerifierError::DoubleSigningAttempted);
            scratch.signed[word] |= mask;
            scratch.count += 1;
            added.push(id as u8);
        }
        emit!(UPokeAccumulated {
            wat: scratch.wat,
            payer: scratch.payer,
            added,
            count: scratch.count,
        });
        Ok(())
    }

    /// Succeeds if the scratch currently proves `bar` validators signed its
    /// digest (and its registry epoch is still current), returning the digest
    /// as return data. Permissionless and read-only: any program can CPI this
    /// to check "enough validators signed *this* message".
    pub fn poke_verify(ctx: Context<PokeVerify>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        require!(scratch.epoch == cfg.epoch(), VerifierError::StaleScratch);
        require!((scratch.count as usize) >= (cfg.bar as usize), VerifierError::BarNotReached);
        set_return_data(&scratch.digest);
        Ok(())
    }

    /// Requires the scratch for this exact `(wat, payload, proof_uri)`
    /// to hold at least `bar` verified signers, then emits the `proof_uri`
    /// and CPIs `poke` on the named consumer.
    /// Only callable by the scratch's opener. The scratch is left in place for
    /// the next poke of this feed by this relayer.
    /// 
    /// `wat`: The wat of the message to poke, (should match the receiving consumers configured wat)
    /// `payload`: The payload of the message to poke, opaque to the verifier.
    /// `proof_uri`: The URI of the proof to poke, opaque to the verifier.
    pub fn poke_finalize<'info>(
        ctx: Context<'info, PokeFinalize<'info>>,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String
    ) -> Result<()> {
        // Compute the digest of the message to poke.
        let digest = chronicle_signed_message(&scheme_ecdsa(), &wat, &payload, &proof_uri);

        let cfg = ctx.accounts.config.load()?;
        let scratch = &ctx.accounts.scratch;
        // The scratch must be for this exact message and current registry configuration.
        require!(scratch.digest == digest, VerifierError::ScratchDigestMismatch);
        require!(scratch.epoch == cfg.epoch(), VerifierError::StaleScratch);
        require!((scratch.count as usize) >= (cfg.bar as usize), VerifierError::BarNotReached);
        let bump = cfg.bump;

        emit!(UPoked {
            wat,
            proof_uri: proof_uri.clone(),
            consumer_program: ctx.accounts.consumer_program.key(),
            consumer_store: ctx.accounts.consumer_store.key(),
        });
        
        // Poke the consumer with the verified message, signed by the config PDA.
        let seeds: &[&[u8]] = &[VerifierConfig::SEED, &[bump]];
        cpi_poke(
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.config.to_account_info(),
            ctx.accounts.consumer_store.to_account_info(),
            ctx.remaining_accounts,
            PokeArgs { wat, payload, proof_uri },
            &[seeds]
        )
    }

    /// Closes a scratch. Only callable by the scratch's opener.
    pub fn poke_close(ctx: Context<PokeClose>) -> Result<()> {
        emit!(UPokeClosed {
            wat: ctx.accounts.scratch.wat,
            payer: ctx.accounts.scratch.payer,
        });
        Ok(())
    }

}

//------------------------------------------------------------------------------
// State

/// Number of validator slots, indexed by `id = address[0]`.
pub const VALIDATOR_SLOTS: usize = 256;

/// The single global config: the validator set and `bar`.
///
/// `zero_copy` because the validator array (`256 * 20` bytes) would overflow the
/// BPF stack if deserialized. All fields are byte-aligned, so no padding.
#[account(zero_copy)]
#[repr(C)] // Enforce a stable layout for the zero-copy struct.
pub struct VerifierConfig {
    /// Validator addresses indexed by `id = address[0]`. Zero == empty slot.
    pub validators: [[u8; 20]; VALIDATOR_SLOTS],
    /// Governs the validator set and `bar`.
    pub owner: Pubkey,
    /// Signature threshold: distinct validators required for a valid message.
    pub bar: u8,
    pub bump: u8,
    /// Registry epoch (LE u64), bumped on every `lift`/`drop`; in-flight
    /// signature scratches bind to it, so registry changes invalidate them.
    /// Stored as bytes to keep the zero-copy layout padding-free.
    pub epoch: [u8; 8],
}

impl VerifierConfig {
    pub const SEED: &'static [u8] = b"verifier";

    pub fn epoch(&self) -> u64 {
        u64::from_le_bytes(self.epoch)
    }

    fn bump_epoch(&mut self) {
        self.epoch = (self.epoch() + 1).to_le_bytes();
    }
}

/// In-flight signature accumulation for one digest, letting a poke gather
/// more signatures than may fit in a single transaction: `poke_open`, then
/// `poke_accumulate` batches (each signature verified on arrival),
/// then `poke_finalize` once `bar` distinct signers are recorded.
#[account]
#[derive(InitSpace)]
pub struct PokeScratch {
    /// The feed this scratch belongs to; part of the PDA's seeds, so each
    /// relayer has exactly one scratch per feed.
    pub wat: [u8; 32],
    /// The digest signatures are accumulated for. Reset on every `open`, so a
    /// scratch only ever holds signatures for its current message.
    pub digest: [u8; 32],
    /// Config epoch at open; a registry change strands the scratch.
    pub epoch: u64,
    /// Rent payer, refunded when the scratch closes.
    pub payer: Pubkey,
    /// Ids of validators whose signatures verified (256-bit bitmap).
    pub signed: [u64; 4],
    /// Number of distinct verified signers.
    pub count: u16,
    pub bump: u8,
}

impl PokeScratch {
    pub const SEED: &'static [u8] = b"scratch";
}

//------------------------------------------------------------------------------
// Accounts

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
    /// Must be the program's upgrade authority, only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Verifier>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

/// Owner gate shared by config-mutating instructions.
#[derive(Accounts)]
/// Owner-gated context, shared by every instruction only the owner may call.
pub struct OwnerOnly<'info> {
    #[account(mut, seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(constraint = authority.key() == config.load()?.owner @ VerifierError::NotOwner)]
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
#[instruction(wat: [u8; 32], digest: [u8; 32])]
pub struct PokeOpen<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// Seeded by `(payer, wat)`: one scratch per relayer per feed.
    ///
    /// `init_if_needed` as the account is
    /// created once and then reused. The handler overwrites every field, so a
    /// reopen cannot inherit state from the previous message.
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

/// The scratch self-validates against its stored `(digest, payer)`, and the
/// payer signs. Only the opener may accumulate into their scratch.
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

#[derive(Accounts)]
#[instruction(wat: [u8; 32])]
pub struct PokeFinalize<'info> {
    /// The global config; also the PDA that signs the consumer CPI.
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// The scratch for the finalized message, the handler checks its digest
    /// against the recomputed one.
    #[account(
        mut,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    /// The opener: only they may finalize their scratch.
    #[account(mut)]
    pub payer: Signer<'info>,
    /// CHECK: the consumer program to poke (any program exposing `poke`).
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: the consumer's per-wat store; validated by the consumer.
    #[account(mut)]
    pub consumer_store: UncheckedAccount<'info>,
}

/// Read-only proof check, permissionless, so any program can CPI it. The
/// scratch self-validates against its stored `(digest, payer)`.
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

#[derive(Accounts)]
pub struct PokeClose<'info> {
    #[account(
        mut,
        close = payer,
        seeds = [PokeScratch::SEED, payer.key().as_ref(), scratch.wat.as_ref()],
        bump = scratch.bump,
    )]
    pub scratch: Account<'info, PokeScratch>,
    /// The opener reclaims the rent; only they may close their scratch.
    #[account(mut)]
    pub payer: Signer<'info>,
}

//------------------------------------------------------------------------------
// Events

/// Emitted on a successful poke, carrying the proof URI link and the poked
/// consumer.
/// A relayer bound their scratch for `wat` to a new message. Any previous
/// accumulation for that feed was discarded.
#[event]
pub struct UPokeOpened {
    pub wat: [u8; 32],
    pub digest: [u8; 32],
    pub payer: Pubkey,
}

/// Signatures were verified and recorded.
///
/// `added` names the validators this call contributed, by id (`address[0]`,
/// their registry slot); `count` is the running total of distinct signers. The
/// ids make it possible to tell *which* validators are missing from a poke that
/// never reaches `bar`, not merely how many.
#[event]
pub struct UPokeAccumulated {
    pub wat: [u8; 32],
    pub payer: Pubkey,
    pub added: Vec<u8>,
    pub count: u16,
}

/// A scratch was closed and its rent reclaimed.
#[event]
pub struct UPokeClosed {
    pub wat: [u8; 32],
    pub payer: Pubkey,
}

#[event]
pub struct UPoked {
    pub wat: [u8; 32],
    pub proof_uri: String,
    pub consumer_program: Pubkey,
    pub consumer_store: Pubkey,
}

#[event]
pub struct OwnerUpdated {
    pub old_owner: Pubkey,
    pub new_owner: Pubkey,
}

#[event]
pub struct ValidatorLifted {
    pub validator: [u8; 20],
}

#[event]
pub struct ValidatorDropped {
    pub validator: [u8; 20],
}

#[event]
pub struct BarUpdated {
    pub old_bar: u8,
    pub new_bar: u8,
}

//------------------------------------------------------------------------------
// Errors

#[error_code]
pub enum VerifierError {
    #[msg("bar must be non-zero")]
    InvalidBar,
    #[msg("Validator address is zero")]
    ZeroValidator,
    #[msg("Validator id slot already taken by a different address")]
    ValidatorSlotTaken,
    #[msg("Number of signatures does not equal bar")]
    BarNotReached,
    #[msg("A validator signed more than once")]
    DoubleSigningAttempted,
    #[msg("Signature invalid or signer not a validator")]
    SignatureInvalid,
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("Caller is not the config owner")]
    NotOwner,
    #[msg("Scratch was opened under an older validator registry")]
    StaleScratch,
    #[msg("Scratch digest does not match the finalized message")]
    ScratchDigestMismatch,
}
