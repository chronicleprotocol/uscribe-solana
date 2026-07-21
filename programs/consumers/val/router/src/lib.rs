// Anchor 0.31's `#[program]` expansion emits calls to deprecated APIs, so the
// allow must sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::{get_return_data, invoke, set_return_data};
use anchor_lang::Discriminator;

use chronicle_std::{AuthGranted, AuthRenounced, AUTHED_SEED};

declare_id!("CcmH2T5Nm37yz1wFY6Dy3iTbz1vSP1rMMApvwqkj9s2i");

// Membership PDA type + the `Auth` contexts: `rely`/`deny` manage the
// (self-governing) auth set.
chronicle_std::membership!();
chronicle_std::auth_accounts!();

/// # UScribe Val-Consumer Router
///
/// One `Route` PDA per feed (`["route", wat]`) points at the active consumer
/// `(program, store)`. Clients hardcode only this program's id and the wat;
/// a data-model migration deploys the new consumer alongside the old, then a
/// single auth-gated `set_target` flips every client atomically. Note that the
/// consumer is not guaranteed to have the same wat as the router, as on 
/// a consumer switch the new consumers data model will have a unique wat.
///
/// Reads are public: `read_with_age` just forwards to the routed consumer's
/// getter and re-emits its return data.
#[program]
pub mod uscribe_val_router {
    use super::*;

    /// Bootstraps the router and set initial auth. Only callable
    /// by this program's upgrade authority.
    pub fn initialize(ctx: Context<Initialize>, initial_authed: Pubkey) -> Result<()> {
        ctx.accounts.config.bump = ctx.bumps.config;
        ctx.accounts
            .first_authed
            .grant(initial_authed, ctx.bumps.first_authed);
        emit!(AuthGranted { caller: Pubkey::default(), who: initial_authed });
        Ok(())
    }

    /// `rely(who)`: add an authed member. Only callable by auth'ed callers.
    pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, ctx.bumps.new_member);
        emit!(AuthGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// `deny(who)`: remove an authed member. Only callable by auth'ed callers.
    pub fn deny(ctx: Context<Deny>, who: Pubkey) -> Result<()> {
        emit!(AuthRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// Creates the route for `wat`, pointing at the target consumer
    /// `(program, store)`. Callable by the **target program's** auth'ed
    /// members (eg the factory admins): a fresh route has no clients yet, so
    /// creation is a feed-deployment concern. Retargeting is not — see
    /// [`set_target`].
    pub fn init_route(ctx: Context<InitRoute>, wat: [u8; 32], name: String) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_NAME,
            RouterError::BadName
        );
        // The name is the wat's preimage — a route can never be mislabeled.
        require!(
            keccak::hash(name.as_bytes()).to_bytes() == wat,
            RouterError::NameWatMismatch
        );
        let route = &mut ctx.accounts.route;
        route.wat = wat;
        route.name = name;
        route.program = ctx.accounts.target_program.key();
        route.store = ctx.accounts.target_store.key();
        route.bump = ctx.bumps.route;
        emit!(RouteChanged {
            caller: *ctx.accounts.authority.key,
            wat,
            program: route.program,
            store: route.store,
        });
        Ok(())
    }

    /// Retargets an existing route.
    /// Only callable by **this router's** auth'ed members.
    pub fn set_target(ctx: Context<SetTarget>) -> Result<()> {
        let route = &mut ctx.accounts.route;
        route.program = ctx.accounts.target_program.key();
        route.store = ctx.accounts.target_store.key();
        emit!(RouteChanged {
            caller: *ctx.accounts.authority.key,
            wat: route.wat,
            program: route.program,
            store: route.store,
        });
        Ok(())
    }

    /// Forwards `read_with_age` to the routed consumer and re-emits its
    /// return data (`ValueAge`). Public, like the consumer's own getter.
    ///
    /// The forwarded ABI: every routable consumer must expose `read_with_age`
    /// with a single `store` account, returning `ValueAge` via return data.
    /// Anchor discriminators derive from the instruction name alone, so this
    /// instruction's own discriminator *is* the consumer's.
    pub fn read_with_age(ctx: Context<ReadWithAge>) -> Result<()> {
        let ix = Instruction {
            program_id: ctx.accounts.route.program,
            accounts: vec![AccountMeta::new_readonly(ctx.accounts.store.key(), false)],
            data: crate::instruction::ReadWithAge::DISCRIMINATOR.to_vec(),
        };
        invoke(
            &ix,
            &[
                ctx.accounts.store.to_account_info(),
                ctx.accounts.consumer_program.to_account_info(),
            ],
        )?;

        // Re-emit the consumer's return data under the router's program id so
        // callers can pin their `get_return_data` check to the router alone.
        let (pid, data) = get_return_data().ok_or(RouterError::NoReturnData)?;
        require_keys_eq!(pid, ctx.accounts.route.program, RouterError::NoReturnData);
        set_return_data(&data);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

#[account]
#[derive(InitSpace)]
pub struct RouterConfig {
    pub bump: u8,
}

impl RouterConfig {
    pub const SEED: &'static [u8] = b"router";
}

/// Max feed-name length; must cover the target consumers' names.
pub const MAX_NAME: usize = 32;

/// The stable per-feed pointer: clients derive `["route", wat]` and follow it
/// to the active consumer. Fixed-size fields lead so direct readers parse
/// fixed offsets (see `crates/val-reader`).
#[account]
#[derive(InitSpace)]
pub struct Route {
    /// The feed identifier (keccak256(name)); also this PDA's seed.
    pub wat: [u8; 32],
    /// The active consumer program.
    pub program: Pubkey,
    /// The active store account, owned by `program`.
    pub store: Pubkey,
    pub bump: u8,
    /// The human-readable feed name; always hashes to `wat`.
    #[max_len(MAX_NAME)]
    pub name: String,
}

impl Route {
    pub const SEED: &'static [u8] = b"route";
}

#[event]
pub struct RouteChanged {
    pub caller: Pubkey,
    pub wat: [u8; 32],
    pub program: Pubkey,
    pub store: Pubkey,
}

//------------------------------------------------------------------------------
// Accounts

#[derive(Accounts)]
#[instruction(initial_authed: Pubkey)]
pub struct Initialize<'info> {
    #[account(
        init,
        payer = payer,
        space = 8 + RouterConfig::INIT_SPACE,
        seeds = [RouterConfig::SEED],
        bump,
    )]
    pub config: Account<'info, RouterConfig>,
    #[account(
        init,
        payer = payer,
        space = 8 + Membership::INIT_SPACE,
        seeds = [AUTHED_SEED, initial_authed.as_ref()],
        bump,
    )]
    pub first_authed: Account<'info, Membership>,

    /// Must be this program's upgrade authority — only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ RouterError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeValRouter>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ RouterError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(wat: [u8; 32])]
pub struct InitRoute<'info> {
    #[account(
        init,
        payer = authority,
        space = 8 + Route::INIT_SPACE,
        seeds = [Route::SEED, wat.as_ref()],
        bump,
    )]
    pub route: Account<'info, Route>,

    /// The consumer program to route to.
    /// CHECK: constrained `executable`; further pinned by owning `target_store`.
    #[account(executable)]
    pub target_program: UncheckedAccount<'info>,
    /// The store to route to. Requiring it to be **owned by `target_program`**
    /// proves the pair belongs together.
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = target_program.key())]
    pub target_store: UncheckedAccount<'info>,

    /// The caller (also pays the route's rent).
    #[account(mut)]
    pub authority: Signer<'info>,
    /// The auth gate: the caller's `[AUTHED_SEED, authority]` marker under
    /// the **target program** — route creation is open to whoever can mint
    /// the target's feeds. Existence *is* the membership, so `seeds` + `owner`
    /// validate it completely (a non-existent account is system-owned and
    /// fails `owner`).
    /// CHECK: fully validated by the `seeds` + `owner` constraints.
    #[account(
        seeds = [AUTHED_SEED, authority.key().as_ref()],
        bump,
        seeds::program = target_program.key(),
        owner = target_program.key(),
    )]
    pub caller_authed: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetTarget<'info> {
    #[account(mut, seeds = [Route::SEED, route.wat.as_ref()], bump = route.bump)]
    pub route: Account<'info, Route>,

    /// CHECK: constrained `executable`; further pinned by owning `target_store`.
    #[account(executable)]
    pub target_program: UncheckedAccount<'info>,
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = target_program.key())]
    pub target_store: UncheckedAccount<'info>,

    pub authority: Signer<'info>,
    #[account(seeds = [AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
}

#[derive(Accounts)]
pub struct ReadWithAge<'info> {
    #[account(seeds = [Route::SEED, route.wat.as_ref()], bump = route.bump)]
    pub route: Account<'info, Route>,

    /// The routed consumer program — Anchor pins it to the route's target, so
    /// the forwarded CPI can only ever hit the program governance selected.
    /// CHECK: pinned by `address` to the routed program.
    #[account(address = route.program, executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: pinned by `address` to the routed store; layout is the
    /// consumer's concern.
    #[account(address = route.store)]
    pub store: UncheckedAccount<'info>,
}

//------------------------------------------------------------------------------
// Errors

#[error_code]
pub enum RouterError {
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("Routed consumer returned no data")]
    NoReturnData,
    #[msg("Feed name is empty or too long")]
    BadName,
    #[msg("Name does not hash to the route's wat")]
    NameWatMismatch,
}
