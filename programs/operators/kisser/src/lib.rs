// Anchor 0.31's `#[program]` expands to crate-root code that calls the
// deprecated `AccountInfo::realloc`, and its `bpf_loader_upgradeable` re-export
// is deprecated too. Neither is reachable from our own source, so the allow has
// to sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;

use chronicle_std::{AuthGranted, AuthRenounced, AUTHED, AUTHED_SEED};

declare_id!("AHrjMAyjdntoHdj6HM4UGj8WF1zRQ7gzWVzzf1mdpv4d");

// The kisser's dev-membership type + the shared `Auth` interface: the
// `Rely`/`Deny` contexts. `rely`/`deny` manage the (self-governing) dev set.
chronicle_std::membership!();
chronicle_std::auth_accounts!();

/// # Kisser — delegated whitelister
///
/// Lets a **self-managing set of devs** curate the verifier's global read
/// whitelist without holding governance authority. The kisser config PDA is
/// `rely`'d as authed on the verifier, so it may CPI `verifier::kiss`/`diss`; its
/// code exposes nothing else.
///
/// One flat, self-managing set of **devs** (`[AUTHED_SEED, who]`, owned by this
/// program): any dev may `rely`/`deny` other devs and `kiss` (whitelist) readers.
/// Whitelisting is add-only; revoking a reader (`diss`) stays with verifier
/// governance. The first dev is seeded at `initialize`.
#[program]
pub mod kisser {
    use super::*;

    /// Bootstraps the kisser against a verifier and seeds its first dev.
    ///
    /// The verifier is supplied as **accounts, not a hardcoded id**: the program
    /// (`executable`) and its global config (which must be `owner`ed by that
    /// program). Both keys are recorded, and `kiss` will only ever CPI the
    /// program recorded here. Gated on this program's upgrade authority.
    pub fn initialize(ctx: Context<Initialize>, first_dev: Pubkey) -> Result<()> {
        {
            let cfg = &mut ctx.accounts.config;
            cfg.verifier_program = ctx.accounts.verifier_program.key();
            cfg.global_config = ctx.accounts.global_config.key();
            cfg.bump = ctx.bumps.config;
        }
        ctx.accounts
            .first_dev_marker
            .grant(first_dev, AUTHED, ctx.bumps.first_dev_marker);
        emit!(AuthGranted { caller: Pubkey::default(), who: first_dev });
        Ok(())
    }

    // `rely(address)` / `deny(address)` — add/remove a dev. Self-managing:
    // guarded on the caller already being a dev.
    /// `rely(address)` — add a dev.
    pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, AUTHED, ctx.bumps.new_member);
        emit!(AuthGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }
    /// `deny(address)` — remove a dev.
    pub fn deny(ctx: Context<Deny>, who: Pubkey) -> Result<()> {
        emit!(AuthRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// `kiss(who)` — grants `who` global read access on the verifier. Guarded:
    /// caller is a dev. CPIs `verifier::kiss` (inits the reader's toll marker),
    /// signed as the kisser config PDA (a verifier ward). Whitelisting is
    /// add-only here; removal (`diss`) stays with verifier governance.
    pub fn kiss(ctx: Context<Kiss>, who: Pubkey) -> Result<()> {
        let gc = ctx.accounts.config.global_config;
        let bump = ctx.accounts.config.bump;
        let seeds: &[&[u8]] = &[KisserConfig::SEED, gc.as_ref(), &[bump]];
        let signer: &[&[&[u8]]] = &[seeds];
        let cpi = CpiContext::new_with_signer(
            ctx.accounts.verifier_program.to_account_info(),
            verifier::cpi::accounts::Kiss {
                authority: ctx.accounts.config.to_account_info(),
                caller_authed: ctx.accounts.verifier_caller_authed.to_account_info(),
                new_member: ctx.accounts.verifier_toll_entry.to_account_info(),
                payer: ctx.accounts.dev.to_account_info(),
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
    /// The verifier **program** this kisser CPIs. Runtime state, not a
    /// compile-time id, so this operator is reusable against any deployment.
    pub verifier_program: Pubkey,
    /// The verifier config this kisser operates on (its PDA signer seed).
    pub global_config: Pubkey,
    pub bump: u8,
}

impl KisserConfig {
    pub const SEED: &'static [u8] = b"kisser";
    pub const SPACE: usize = 8 + 32 + 32 + 1;
}

//------------------------------------------------------------------------------
// Accounts

#[derive(Accounts)]
#[instruction(first_dev: Pubkey)]
pub struct Initialize<'info> {
    #[account(
        init,
        payer = payer,
        space = KisserConfig::SPACE,
        seeds = [KisserConfig::SEED, global_config.key().as_ref()],
        bump,
    )]
    pub config: Account<'info, KisserConfig>,
    /// The first dev marker.
    #[account(
        init,
        payer = payer,
        space = Membership::SPACE,
        seeds = [AUTHED_SEED, first_dev.as_ref()],
        bump,
    )]
    pub first_dev_marker: Account<'info, Membership>,

    /// The verifier program this kisser will CPI. Supplied as an account, so no
    /// verifier id is baked into this program at compile time.
    /// CHECK: constrained `executable`; further pinned by owning `global_config`.
    #[account(executable)]
    pub verifier_program: UncheckedAccount<'info>,
    /// The verifier config this kisser operates on. Requiring it to be **owned by
    /// `verifier_program`** proves the two belong together.
    /// CHECK: validated by the `owner` constraint; its key is the config seed.
    #[account(owner = verifier_program.key())]
    pub global_config: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority — only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ KisserError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::Kisser>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ KisserError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

// `Rely` / `Deny` contexts (dev management) come from the `auth_accounts!` macro.

/// `kiss`: dev-guarded, forwards the verifier `kiss` accounts.
#[derive(Accounts)]
pub struct Kiss<'info> {
    #[account(seeds = [KisserConfig::SEED, config.global_config.as_ref()], bump = config.bump)]
    pub config: Account<'info, KisserConfig>,
    /// A dev (also pays the reader's toll-marker rent).
    #[account(mut)]
    pub dev: Signer<'info>,
    /// Guard: the caller must be a dev — its `[AUTHED_SEED, dev]` marker.
    #[account(seeds = [AUTHED_SEED, dev.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
    /// The verifier to CPI — pinned to the one recorded at `initialize`, not to a
    /// compile-time id. Anchor's generated CPI targets `ctx.program.key()`, so
    /// this constraint is what fixes which program `kiss` actually calls.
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
