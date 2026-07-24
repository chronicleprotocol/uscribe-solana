// Anchor 0.31's `#[program]` expansion emits calls to deprecated APIs, so the
// allow must sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;

use consumer_interface::{chronicle_signed_message, cpi_poke, scheme_ecdsa, PokeArgs};

pub mod verify;

use verify::{verify_ecdsa, EcdsaData};

declare_id!("Dnq2YmsdACNnCgyXgVtgwaDvgffTt68sgEKVue2XsgPY");

/// # Verifier: global config + poke entrypoint
///
/// Owns the validator set and `bar`, governed by the single `owner` recorded
/// in the config (deliberately separate from the program upgrade authority).
#[program]
pub mod verifier {
    use super::*;

    /// Bootstraps the config with its owner. Only callable by the program
    /// upgrade authority.
    pub fn initialize(ctx: Context<Initialize>, owner: Pubkey, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_init()?;
        cfg.owner = owner;
        cfg.bar = bar;
        cfg.bump = ctx.bumps.config;
        emit!(OwnerUpdated { old_owner: Pubkey::default(), new_owner: owner });
        Ok(())
    }

    /// Hands the config to a new owner. Only callable by the owner.
    pub fn set_owner(ctx: Context<Owner>, new_owner: Pubkey) -> Result<()> {
        let mut cfg = ctx.accounts.config.load_mut()?;
        emit!(OwnerUpdated { old_owner: cfg.owner, new_owner });
        cfg.owner = new_owner;
        Ok(())
    }

    /// Lifts validators into the registry. Only callable by the owner.
    pub fn lift(ctx: Context<Owner>, validators: Vec<[u8; 20]>) -> Result<()> {
        let caller = *ctx.accounts.authority.key;
        let mut cfg = ctx.accounts.config.load_mut()?;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let slot = &mut cfg.validators[addr[0] as usize];
            if *slot == [0u8; 20] {
                *slot = addr;
                emit!(ValidatorLifted { caller, validator: addr });
            } else {
                require!(*slot == addr, VerifierError::ValidatorSlotTaken);
            }
        }
        Ok(())
    }

    /// Drops validators by id. Only callable by the owner.
    pub fn drop(ctx: Context<Owner>, ids: Vec<u8>) -> Result<()> {
        let caller = *ctx.accounts.authority.key;
        let mut cfg = ctx.accounts.config.load_mut()?;
        for id in ids {
            let slot = cfg.validators[id as usize];
            if slot != [0u8; 20] {
                cfg.validators[id as usize] = [0u8; 20];
                emit!(ValidatorDropped { caller, validator: slot });
            }
        }
        Ok(())
    }

    /// Updates `bar`. Only callable by the owner.
    pub fn set_bar(ctx: Context<Owner>, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_mut()?;
        if cfg.bar != bar {
            emit!(BarUpdated {
                caller: *ctx.accounts.authority.key,
                old_bar: cfg.bar,
                new_bar: bar,
            });
            cfg.bar = bar;
        }
        Ok(())
    }

    /// Verifies `sigs` sign `message` under the validator set. Permissionless.
    pub fn verify(ctx: Context<Verify>, message: [u8; 32], sigs: Vec<EcdsaData>) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        verify_ecdsa(&cfg, &message, &sigs)
    }

    /// The poke entrypoint. Verifies the signed `(wat, payload, proof_uri)`,
    /// emits the `proof_uri`, then CPIs `poke` on the named consumer — signed
    /// as the config PDA. The payload is opaque here (the consumer decodes
    /// it); the digest covers it byte-for-byte, exactly as on the EVM.
    /// Permissionless: security is the signatures, not the caller.
    pub fn poke<'info>(
        ctx: Context<'_, '_, '_, 'info, Poke<'info>>,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
        sigs: Vec<EcdsaData>,
    ) -> Result<()> {
        let digest = chronicle_signed_message(&scheme_ecdsa(), &wat, &payload, &proof_uri);

        let bump = {
            let cfg = ctx.accounts.config.load()?;
            verify_ecdsa(&cfg, &digest, &sigs)?;
            cfg.bump
        };

        emit!(UPoked { wat, proof_uri: proof_uri.clone() });

        let seeds: &[&[u8]] = &[VerifierConfig::SEED, &[bump]];
        cpi_poke(
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.config.to_account_info(),
            ctx.accounts.consumer_store.to_account_info(),
            ctx.remaining_accounts,
            PokeArgs { wat, payload, proof_uri },
            &[seeds],
        )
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
#[repr(C)]
pub struct VerifierConfig {
    /// Validator addresses indexed by `id = address[0]`. Zero == empty slot.
    pub validators: [[u8; 20]; VALIDATOR_SLOTS],
    /// Governs the validator set and `bar`; separate from the program upgrade
    /// authority.
    pub owner: Pubkey,
    /// Signature threshold: distinct validators required for a valid message.
    pub bar: u8,
    pub bump: u8,
}

impl VerifierConfig {
    pub const SEED: &'static [u8] = b"verifier";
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
        bump,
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
pub struct Owner<'info> {
    #[account(mut, seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(constraint = authority.key() == config.load()?.owner @ VerifierError::NotOwner)]
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
pub struct Verify<'info> {
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
}

#[derive(Accounts)]
pub struct Poke<'info> {
    /// The global config; also the PDA that signs the consumer CPI.
    #[account(seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    /// CHECK: the consumer program to poke (any program exposing `poke`).
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: the consumer's per-wat store; validated by the consumer.
    #[account(mut)]
    pub consumer_store: UncheckedAccount<'info>,
}

//------------------------------------------------------------------------------
// Events

/// Emitted on a successful poke, carrying the proof URI link.
#[event]
pub struct UPoked {
    pub wat: [u8; 32],
    pub proof_uri: String,
}

#[event]
pub struct OwnerUpdated {
    pub old_owner: Pubkey,
    pub new_owner: Pubkey,
}

#[event]
pub struct ValidatorLifted {
    pub caller: Pubkey,
    pub validator: [u8; 20],
}

#[event]
pub struct ValidatorDropped {
    pub caller: Pubkey,
    pub validator: [u8; 20],
}

#[event]
pub struct BarUpdated {
    pub caller: Pubkey,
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
}
