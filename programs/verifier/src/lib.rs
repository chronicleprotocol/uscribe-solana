// Anchor 0.31's `#[program]` expands to crate-root code that calls the
// deprecated `AccountInfo::realloc`, and its `bpf_loader_upgradeable` re-export
// is deprecated too. Neither is reachable from our own source, so the allow has
// to sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;

use chronicle_std::{AuthGranted, AuthRenounced, TollGranted, TollRenounced, AUTHED, AUTHED_SEED, TOLLED};
use consumer_interface::{chronicle_signed_message, cpi_consume, scheme_ecdsa, ConsumeArgs};

pub mod errors;
pub mod state;
pub mod verify;

use errors::VerifierError;
use state::VerifierConfig;
use verify::{verify_ecdsa, EcdsaData};

declare_id!("3PkUrw1jwoiG1iWKiu7Qvtp7Km6g7UnxzxtNBTze9ZbH");

// The verifier's auth/toll membership type + the generated `Auth`/`Toll`
// interface: `rely`/`deny` (auth) and `kiss`/`diss` (toll) with their contexts.
chronicle_std::membership!();
chronicle_std::auth_accounts!();
chronicle_std::toll_accounts!();

/// # Verifier — global config + poke entrypoint
///
/// Holds the global validator set and `bar`, and is the **poke entrypoint**.
/// Governance (`auth`) and the reader whitelist (`toll`) are unbounded
/// PDA-per-member sets (`chronicle_std::Membership`) owned by this program:
/// `[AUTHED_SEED, who]` and `[TOLLED_SEED, who]`. A privileged instruction is
/// guarded by requiring the caller's `[AUTHED_SEED, caller]` PDA as an account.
#[program]
pub mod verifier {
    use super::*;

    /// Bootstraps the config and the first authed member. Gated on the program
    /// upgrade authority (only the deployer can do this).
    pub fn initialize(
        ctx: Context<Initialize>,
        initial_authed: Pubkey,
        bar: u8,
    ) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        {
            let cfg = &mut ctx.accounts.config.load_init()?;
            cfg.bar = bar;
            cfg.bump = ctx.bumps.config;
        }
        ctx.accounts
            .first_authed
            .grant(initial_authed, AUTHED, ctx.bumps.first_authed);
        emit!(AuthGranted { caller: Pubkey::default(), who: initial_authed });
        Ok(())
    }

    // Auth/Toll interface — contexts are macro-generated (`auth_accounts!` /
    // `toll_accounts!`); these thin handlers make them Anchor instructions.
    /// `rely(address)` — add an authed member. Guarded: caller authed.
    pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, AUTHED, ctx.bumps.new_member);
        emit!(AuthGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }
    /// `deny(address)` — remove an authed member. Guarded: caller authed.
    pub fn deny(ctx: Context<Deny>, who: Pubkey) -> Result<()> {
        emit!(AuthRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }
    /// `kiss(address)` — grant read access. Guarded: caller authed.
    pub fn kiss(ctx: Context<Kiss>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, TOLLED, ctx.bumps.new_member);
        emit!(TollGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }
    /// `diss(address)` — revoke read access. Guarded: caller authed.
    pub fn diss(ctx: Context<Diss>, who: Pubkey) -> Result<()> {
        emit!(TollRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// Lifts validator addresses into the registry. Guarded: caller authed.
    pub fn lift(ctx: Context<Manage>, validators: Vec<[u8; 20]>) -> Result<()> {
        let cfg = &mut ctx.accounts.config.load_mut()?;
        for addr in validators {
            require!(addr != [0u8; 20], VerifierError::ZeroValidator);
            let id = addr[0] as usize;
            let slot = cfg.validators[id];
            if slot == [0u8; 20] {
                cfg.validators[id] = addr;
                emit!(ValidatorLifted { validator: addr });
            } else {
                require!(slot == addr, VerifierError::ValidatorSlotTaken);
            }
        }
        Ok(())
    }

    /// Drops validators by id. Guarded: caller authed.
    pub fn drop(ctx: Context<Manage>, ids: Vec<u8>) -> Result<()> {
        let cfg = &mut ctx.accounts.config.load_mut()?;
        for id in ids {
            let slot = cfg.validators[id as usize];
            if slot != [0u8; 20] {
                cfg.validators[id as usize] = [0u8; 20];
                emit!(ValidatorDropped { validator: slot });
            }
        }
        Ok(())
    }

    /// Updates the `bar` threshold. Guarded: caller authed.
    pub fn set_bar(ctx: Context<Manage>, bar: u8) -> Result<()> {
        require!(bar != 0, VerifierError::InvalidBar);
        let cfg = &mut ctx.accounts.config.load_mut()?;
        if cfg.bar != bar {
            emit!(BarUpdated { old_bar: cfg.bar, new_bar: bar });
            cfg.bar = bar;
        }
        Ok(())
    }

    /// Verifies `sigs` sign `message` under the validator set. Permissionless.
    pub fn verify(
        ctx: Context<Verify>,
        message: [u8; 32],
        sigs: Vec<EcdsaData>,
    ) -> Result<()> {
        let cfg = ctx.accounts.config.load()?;
        verify_ecdsa(&cfg, &message, &sigs)
    }

    /// The poke entrypoint. Validates a signed `(wat, age, payload)`, emits the
    /// `proofURI`, then CPIs `consume` on the named consumer — signed as the
    /// config PDA. Permissionless: security is the signatures, not the caller.
    pub fn poke<'info>(
        ctx: Context<'_, '_, '_, 'info, Poke<'info>>,
        wat: [u8; 32],
        age: u64,
        payload: Vec<u8>,
        proof_uri: String,
        sigs: Vec<EcdsaData>,
    ) -> Result<()> {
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
        cpi_consume(
            ctx.accounts.consumer_program.to_account_info(),
            ctx.accounts.config.to_account_info(),
            ctx.accounts.consumer_store.to_account_info(),
            ctx.remaining_accounts,
            ConsumeArgs { wat, age, payload },
            &[seeds],
        )
    }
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
    /// The first authed member's marker PDA.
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

/// Guard shared by config-mutating instructions: the caller's authed marker must
/// exist (absent → the account can't be provided → not authed).
#[derive(Accounts)]
pub struct Manage<'info> {
    #[account(mut, seeds = [VerifierConfig::SEED], bump = config.load()?.bump)]
    pub config: AccountLoader<'info, VerifierConfig>,
    pub authority: Signer<'info>,
    #[account(seeds = [AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
}

// `Rely` / `Deny` / `Kiss` / `Diss` account contexts come from the
// `auth_accounts!` / `toll_accounts!` macros above.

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
    /// CHECK: the consumer program to poke (any program exposing `consume`).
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
