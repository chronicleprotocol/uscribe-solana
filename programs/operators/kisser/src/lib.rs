// Anchor 0.31's `#[program]` expansion emits calls to deprecated APIs, so the
// allow must sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;

use chronicle_std::{AuthGranted, AuthRenounced, AUTHED, AUTHED_SEED};

declare_id!("AHrjMAyjdntoHdj6HM4UGj8WF1zRQ7gzWVzzf1mdpv4d");

// Membership PDA type + the `Auth` contexts: `rely`/`deny` manage the
// (self-governing) auth set.
chronicle_std::membership!();
chronicle_std::auth_accounts!();

/// # Kisser — delegated whitelister
///
/// Lets its own **self-managing auth set** curate the verifier's read whitelist
/// without holding governance authority. The kisser config PDA is `rely`'d as
/// authed on the verifier, so it may CPI `verifier::kiss`; its code exposes
/// nothing else. Whitelisting is add-only — revoking a reader (`diss`) stays
/// with verifier governance.
#[program]
pub mod kisser {
    use super::*;

    /// Bootstraps the kisser against a verifier and seeds its first authed
    /// member.
    ///
    /// The verifier is supplied as **accounts, not a hardcoded id**; both keys
    /// are recorded, and `kiss` will only ever CPI the program recorded here.
    /// Only callable by this program's upgrade authority.
    pub fn initialize(ctx: Context<Initialize>, initial_authed: Pubkey) -> Result<()> {
        let cfg = &mut ctx.accounts.config;
        cfg.verifier_program = ctx.accounts.verifier_program.key();
        cfg.verifier_config = ctx.accounts.verifier_config.key();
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

    /// `kiss(who)` — grants `who` read access on the verifier, by CPIing
    /// `verifier::kiss` signed as the kisser config PDA (itself authed on the
    /// verifier). Only callable by auth'ed callers.
    pub fn kiss(ctx: Context<Kiss>, who: Pubkey) -> Result<()> {
        let verifier_config = ctx.accounts.config.verifier_config;
        let bump = ctx.accounts.config.bump;
        let seeds: &[&[u8]] = &[KisserConfig::SEED, verifier_config.as_ref(), &[bump]];
        let signer: &[&[&[u8]]] = &[seeds];
        let cpi = CpiContext::new_with_signer(
            ctx.accounts.verifier_program.to_account_info(),
            verifier::cpi::accounts::Kiss {
                authority: ctx.accounts.config.to_account_info(),
                caller_authed: ctx.accounts.verifier_caller_authed.to_account_info(),
                new_member: ctx.accounts.verifier_toll_entry.to_account_info(),
                payer: ctx.accounts.authority.to_account_info(),
                system_program: ctx.accounts.system_program.to_account_info(),
            },
            signer,
        );
        verifier::cpi::kiss(cpi, who)
    }
}

//------------------------------------------------------------------------------
// State

#[account]
pub struct KisserConfig {
    /// The verifier **program** this kisser CPIs.
    pub verifier_program: Pubkey,
    /// The verifier **config PDA** it operates on (also this PDA's seed).
    pub verifier_config: Pubkey,
    pub bump: u8,
}

impl KisserConfig {
    pub const SEED: &'static [u8] = b"kisser";
    pub const SPACE: usize = 8 + 32 + 32 + 1;
}

//------------------------------------------------------------------------------
// Accounts

#[derive(Accounts)]
#[instruction(initial_authed: Pubkey)]
pub struct Initialize<'info> {
    #[account(
        init,
        payer = payer,
        space = KisserConfig::SPACE,
        seeds = [KisserConfig::SEED, verifier_config.key().as_ref()],
        bump,
    )]
    pub config: Account<'info, KisserConfig>,
    #[account(
        init,
        payer = payer,
        space = Membership::SPACE,
        seeds = [AUTHED_SEED, initial_authed.as_ref()],
        bump,
    )]
    pub first_authed: Account<'info, Membership>,

    /// The verifier program this kisser will CPI.
    /// CHECK: constrained `executable`; further pinned by owning `verifier_config`.
    #[account(executable)]
    pub verifier_program: UncheckedAccount<'info>,
    /// The verifier config this kisser operates on. Requiring it to be **owned
    /// by `verifier_program`** proves the two belong together.
    /// CHECK: validated by the `owner` constraint; its key is the config seed.
    #[account(owner = verifier_program.key())]
    pub verifier_config: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority — only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ KisserError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Kisser>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ KisserError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

/// `kiss`: auth-guarded, forwards the verifier `kiss` accounts.
#[derive(Accounts)]
pub struct Kiss<'info> {
    #[account(seeds = [KisserConfig::SEED, config.verifier_config.as_ref()], bump = config.bump)]
    pub config: Account<'info, KisserConfig>,
    /// An auth'ed caller (also pays the reader's toll-marker rent).
    #[account(mut)]
    pub authority: Signer<'info>,
    /// The auth gate: the caller's marker PDA at `[AUTHED_SEED, authority]`
    /// under this program — its existence is the proof of auth.
    #[account(seeds = [AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
    /// The verifier to CPI — pinned to the one recorded at `initialize`.
    /// Anchor's generated CPI targets `ctx.program.key()`, so this constraint is
    /// what fixes which program `kiss` actually calls.
    /// CHECK: pinned by `address` to the stored verifier program.
    #[account(address = config.verifier_program)]
    pub verifier_program: UncheckedAccount<'info>,
    /// CHECK: the kisser's authed marker on the verifier; validated by `kiss`.
    pub verifier_caller_authed: UncheckedAccount<'info>,
    /// CHECK: the reader's toll marker to init on the verifier; validated there.
    #[account(mut)]
    pub verifier_toll_entry: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

//------------------------------------------------------------------------------
// Errors

#[error_code]
pub enum KisserError {
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
}
