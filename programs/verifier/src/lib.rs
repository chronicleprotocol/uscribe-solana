// Anchor 0.31's `#[program]` expansion emits calls to deprecated APIs, so the
// allow must sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;

use chronicle_std::{
    AuthGranted, AuthRenounced, TollGranted, TollRenounced, AUTHED, AUTHED_SEED, TOLLED,
};
use consumer_interface::{chronicle_signed_message, cpi_poke, scheme_ecdsa, PokeArgs};

pub mod verify;

use verify::{verify_ecdsa, EcdsaData};

declare_id!("3PkUrw1jwoiG1iWKiu7Qvtp7Km6g7UnxzxtNBTze9ZbH");

// Membership PDA type + the `Auth`/`Toll` contexts: `rely`/`deny` (auth) and
// `kiss`/`diss` (toll).
chronicle_std::membership!();
chronicle_std::auth_accounts!();
chronicle_std::toll_accounts!();

/// # Verifier — global config + poke entrypoint
///
/// Owns the validator set and `bar`. Governance (`auth`) and the reader
/// whitelist (`toll`) are `chronicle_std::Membership` PDA sets owned by this
/// program; privileged instructions require the caller's `[AUTHED_SEED, caller]`
/// marker as an account.
#[program]
pub mod verifier {
    use super::*;

    /// Bootstraps the config and the first authed member. Only callable by the
    /// program upgrade authority.
    pub fn initialize(ctx: Context<Initialize>, initial_authed: Pubkey, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let mut cfg = ctx.accounts.config.load_init()?;
        cfg.bar = bar;
        cfg.bump = ctx.bumps.config;
        ctx.accounts
            .first_authed
            .grant(initial_authed, AUTHED, ctx.bumps.first_authed);
        emit!(AuthGranted { caller: Pubkey::default(), who: initial_authed });
        Ok(())
    }

    /// `rely(who)` — add an authed member. Only callable by auth'ed callers.
    pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, AUTHED, ctx.bumps.new_member);
        emit!(AuthGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// `deny(who)` — remove an authed member. Only callable by auth'ed callers.
    pub fn deny(ctx: Context<Deny>, who: Pubkey) -> Result<()> {
        emit!(AuthRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// `kiss(who)` — grant read access. Only callable by auth'ed callers.
    pub fn kiss(ctx: Context<Kiss>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, TOLLED, ctx.bumps.new_member);
        emit!(TollGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// `diss(who)` — revoke read access. Only callable by auth'ed callers.
    pub fn diss(ctx: Context<Diss>, who: Pubkey) -> Result<()> {
        emit!(TollRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// Lifts validators into the registry. Only callable by auth'ed callers.
    pub fn lift(ctx: Context<Auth>, validators: Vec<[u8; 20]>) -> Result<()> {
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

    /// Drops validators by id. Only callable by auth'ed callers.
    pub fn drop(ctx: Context<Auth>, ids: Vec<u8>) -> Result<()> {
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

    /// Updates `bar`. Only callable by auth'ed callers.
    pub fn set_bar(ctx: Context<Auth>, bar: u8) -> Result<()> {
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

    /// The poke entrypoint. Verifies the signed `(wat, age, payload)`, emits the
    /// `proof_uri`, then CPIs `poke` on the named consumer — signed as the
    /// config PDA. Permissionless: security is the signatures, not the caller.
    pub fn poke<'info>(
        ctx: Context<'_, '_, '_, 'info, Poke<'info>>,
        wat: [u8; 32],
        age: u64,
        payload: Vec<u8>,
        proof_uri: String,
        sigs: Vec<EcdsaData>,
    ) -> Result<()> {
        // Validators sign `age_be(8) ++ payload` as the message payload.
        let mut signed = Vec::with_capacity(8 + payload.len());
        signed.extend_from_slice(&age.to_be_bytes());
        signed.extend_from_slice(&payload);
        let digest = chronicle_signed_message(&scheme_ecdsa(), &wat, &signed, &proof_uri);

        let bump = {
            let cfg = ctx.accounts.config.load()?;
            verify_ecdsa(&cfg, &digest, &sigs)?;
            cfg.bump
        };

        emit!(UPoked { wat, proof_uri });

        let seeds: &[&[u8]] = &[VerifierConfig::SEED, &[bump]];
        cpi_poke(
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.config.to_account_info(),
            ctx.accounts.consumer_store.to_account_info(),
            ctx.remaining_accounts,
            PokeArgs { wat, age, payload },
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
#[instruction(initial_authed: Pubkey)]
pub struct Initialize<'info> {
    #[account(
        init,
        payer = payer,
        space = 8 + std::mem::size_of::<VerifierConfig>(),
        seeds = [VerifierConfig::SEED],
        bump,
    )]
    pub config: AccountLoader<'info, VerifierConfig>,
    #[account(
        init,
        payer = payer,
        space = Membership::SPACE,
        seeds = [AUTHED_SEED, initial_authed.as_ref()],
        bump,
    )]
    pub first_authed: Account<'info, Membership>,
    /// Must be the program's upgrade authority — only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Verifier>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ VerifierError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

/// Auth gate shared by config-mutating instructions: the caller's authed marker
/// must exist (absent → the account can't be provided → not authed).
#[derive(Accounts)]
pub struct Auth<'info> {
    #[account(mut, seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    pub authority: Signer<'info>,
    #[account(seeds = [AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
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
}
