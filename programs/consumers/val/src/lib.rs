// Anchor 0.31's `#[program]` expansion emits calls to deprecated APIs, so the
// allow must sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::set_return_data;

use chronicle_std::{AuthGranted, AuthRenounced, AUTHED, AUTHED_SEED, TOLLED_SEED};

declare_id!("3cQEAsBUdoDwH8JWxQ2u9fJQ69Uig5CAy5NwVswrSha1");

// Membership PDA type + the `Auth` contexts: `rely`/`deny` manage who may
// `create` feeds.
chronicle_std::membership!();
chronicle_std::auth_accounts!();

/// # Val consumer (example uScribe consumer) + factory
///
/// One deployed program, many feeds. The **factory** pins the verifier at
/// `init_factory` and mints child feeds (`create`); `create` is gated on the
/// factory's own auth set (a `chronicle_std` membership owned by this program).
///
/// After validating a poke the verifier CPIs `poke` on a child, signed as its
/// config PDA; the child checks caller == verifier and wat == expected.
/// Reads inherit the verifier's **toll**: they require the reader's
/// `[TOLLED_SEED, reader]` marker owned by the verifier program.
#[program]
pub mod val_consumer {
    use super::*;

    /// Bootstraps the factory and its first authed member, binding it to a
    /// verifier.
    ///
    /// The verifier is supplied as **accounts, not a hardcoded id**; both keys
    /// are recorded and stamped onto every feed. Only callable by the shared
    /// upgrade authority of this program and the verifier — see [`InitFactory`].
    pub fn init_factory(ctx: Context<InitFactory>, initial_authed: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.count = 0;
        f.verifier_program = ctx.accounts.verifier_program.key();
        f.verifier_config = ctx.accounts.verifier_config.key();
        f.bump = ctx.bumps.factory;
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

    /// Mints a new child feed named `name`, stamped with the factory's verifier.
    /// Like uScribe, `wat = keccak256(name)`. Only callable by auth'ed callers.
    pub fn create(ctx: Context<Create>, name: String) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= ValStore::MAX_NAME,
            ValError::BadName
        );
        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let verifier_program = ctx.accounts.factory.verifier_program;
        let verifier_config = ctx.accounts.factory.verifier_config;
        let index = ctx.accounts.factory.count;

        let child = &mut ctx.accounts.child;
        child.wat = wat;
        child.name = name.clone();
        child.verifier_program = verifier_program;
        child.verifier_config = verifier_config;
        child.index = index;
        child.bump = ctx.bumps.child;
        let child = ctx.accounts.child.key();

        let f = &mut ctx.accounts.factory;
        f.count = f.count.checked_add(1).unwrap();
        emit!(Created { wat, name, verifier_program, verifier_config, child, index });
        Ok(())
    }

    /// Handles a verified poke forwarded by the verifier. Decodes `payload` as
    /// a 16-byte big-endian `u128` and stores it with `age` (strictly increasing).
    pub fn poke(ctx: Context<Poke>, wat: [u8; 32], age: u64, payload: Vec<u8>) -> Result<()> {
        require!(payload.len() == 16, ValError::BadPayload);

        let store = &mut ctx.accounts.store;
        require_keys_eq!(
            ctx.accounts.verifier.key(),
            store.verifier_config,
            ValError::NotVerifier
        );
        require!(store.wat == wat, ValError::WrongWat);
        require!(age > store.age, ValError::StaleMessage);

        store.age = age;
        store.val.copy_from_slice(&payload);
        emit!(Stored { wat, age });
        Ok(())
    }

    // ── IChronicle reader interface (values returned via CPI return data) ──

    /// `wat()` — the feed identifier (`keccak256(name)`). Public metadata.
    pub fn wat(ctx: Context<Meta>) -> Result<()> {
        set_return_data(&ctx.accounts.store.wat);
        Ok(())
    }

    /// `name()` — the human-readable feed name. Public metadata.
    pub fn name(ctx: Context<Meta>) -> Result<()> {
        set_return_data(&ctx.accounts.store.name.try_to_vec()?);
        Ok(())
    }

    /// `readWithAge()` — the latest `(value, age)`; errors if the feed has no
    /// value yet. Toll-gated (see [`Read`]).
    pub fn read_with_age(ctx: Context<Read>) -> Result<()> {
        let s = &ctx.accounts.store;
        require!(s.age != 0, ValError::NoValue);
        set_return_data(&ValueAge { val: u128::from_be_bytes(s.val), age: s.age }.try_to_vec()?);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

/// Pins the verifier bound at `init_factory` and counts minted children. The
/// count plus `Created` events make the set of live children fetchable.
#[account]
pub struct Factory {
    pub count: u64,
    /// The verifier **program** — owner of the toll markers a reader must hold.
    pub verifier_program: Pubkey,
    /// The verifier's global **config PDA** — the signer of `poke` CPIs.
    pub verifier_config: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
    pub const SPACE: usize = 8 + 8 + 32 + 32 + 1;
}

/// A child feed — a PDA seeded by its factory `index`, so many can exist per
/// wat. Like uScribe, it has a `name` with `wat == keccak256(name)`.
#[account]
pub struct ValStore {
    pub wat: [u8; 32],
    pub name: String,
    /// Stamped from the factory: the verifier **program** that owns the toll
    /// markers gating this feed's readers.
    pub verifier_program: Pubkey,
    /// Stamped from the factory: the verifier **config PDA** allowed to `poke`.
    pub verifier_config: Pubkey,
    pub val: [u8; 16],
    pub age: u64,
    pub index: u64,
    pub bump: u8,
}

impl ValStore {
    pub const SEED: &'static [u8] = b"val";
    pub const MAX_NAME: usize = 32;
    pub const SPACE: usize = 8 + 32 + (4 + Self::MAX_NAME) + 32 + 32 + 16 + 8 + 8 + 1;
}

/// `readWithAge()` return value.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct ValueAge {
    pub val: u128,
    pub age: u64,
}

//------------------------------------------------------------------------------
// Accounts

#[derive(Accounts)]
#[instruction(initial_authed: Pubkey)]
pub struct InitFactory<'info> {
    #[account(init, payer = payer, space = Factory::SPACE, seeds = [Factory::SEED], bump)]
    pub factory: Account<'info, Factory>,
    #[account(
        init,
        payer = payer,
        space = Membership::SPACE,
        seeds = [AUTHED_SEED, initial_authed.as_ref()],
        bump,
    )]
    pub first_authed: Account<'info, Membership>,

    /// The verifier program to bind this factory to.
    /// CHECK: constrained `executable`; further pinned by owning `verifier_config`
    /// and by having a `ProgramData` at the expected address below.
    #[account(executable)]
    pub verifier_program: UncheckedAccount<'info>,
    /// The verifier's global config PDA (the `poke` CPI signer). Requiring it
    /// to be **owned by `verifier_program`** proves the two belong together.
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = verifier_program.key())]
    pub verifier_config: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority — only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ ValError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::ValConsumer>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ ValError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    /// The verifier program's ProgramData — constrains this consumer to share
    /// the verifier's upgrade authority.
    #[account(
        seeds = [verifier_program.key().as_ref()],
        bump,
        seeds::program = bpf_loader_upgradeable::ID,
        constraint = program_data.upgrade_authority_address
            == verifier_program_data.upgrade_authority_address
            @ ValError::UpgradeAuthorityMismatch,
    )]
    pub verifier_program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Create<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// The child PDA, seeded by the current factory counter.
    #[account(
        init,
        payer = authority,
        space = ValStore::SPACE,
        seeds = [ValStore::SEED, &factory.count.to_le_bytes()],
        bump,
    )]
    pub child: Account<'info, ValStore>,
    /// An auth'ed caller (also pays the child's rent).
    #[account(mut)]
    pub authority: Signer<'info>,
    /// The auth gate: the caller's marker PDA at `[AUTHED_SEED, authority]`
    /// under this program — its existence is the proof of auth.
    #[account(seeds = [AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
    pub system_program: Program<'info, System>,
}

/// Interface context for the verifier's `poke` CPI. Account order (fixed by
/// the CPI): 0 = verifier authority (signer), 1 = the child store.
#[derive(Accounts)]
pub struct Poke<'info> {
    /// The caller; must equal the child's stored `verifier_config` and have signed.
    pub verifier: Signer<'info>,
    /// Self-validates as the canonical factory PDA for its own `index`, so only
    /// genuine factory-minted feeds can be poked.
    #[account(mut, seeds = [ValStore::SEED, &store.index.to_le_bytes()], bump = store.bump)]
    pub store: Account<'info, ValStore>,
}

/// `wat()` / `name()` — public metadata, no toll gate.
#[derive(Accounts)]
pub struct Meta<'info> {
    #[account(seeds = [ValStore::SEED, &store.index.to_le_bytes()], bump = store.bump)]
    pub store: Account<'info, ValStore>,
}

/// The toll-gated reader.
#[derive(Accounts)]
pub struct Read<'info> {
    #[account(seeds = [ValStore::SEED, &store.index.to_le_bytes()], bump = store.bump)]
    pub store: Account<'info, ValStore>,
    /// Inherited toll: the reader's `[TOLLED_SEED, reader]` marker owned by the
    /// verifier this feed was stamped with. Existence *is* the membership, so
    /// `seeds` + `owner` validate it completely (a non-existent account is
    /// system-owned and fails `owner`). Deliberately not typed as the verifier's
    /// `Membership`: two account types of that name collide in the IDL.
    /// CHECK: fully validated by the `seeds` + `owner` constraints.
    #[account(
        seeds = [TOLLED_SEED, reader.key().as_ref()],
        bump,
        seeds::program = store.verifier_program,
        owner = store.verifier_program,
    )]
    pub toll_entry: UncheckedAccount<'info>,
    pub reader: Signer<'info>,
}

//------------------------------------------------------------------------------
// Events & Errors

#[event]
pub struct Created {
    pub wat: [u8; 32],
    pub name: String,
    pub verifier_program: Pubkey,
    pub verifier_config: Pubkey,
    pub child: Pubkey,
    pub index: u64,
}

#[event]
pub struct Stored {
    pub wat: [u8; 32],
    pub age: u64,
}

#[error_code]
pub enum ValError {
    #[msg("Payload is not a 16-byte u128 value")]
    BadPayload,
    #[msg("Caller is not the verifier this child trusts")]
    NotVerifier,
    #[msg("Child wat does not match the poked wat")]
    WrongWat,
    #[msg("Poke age is not strictly increasing (stale or replayed)")]
    StaleMessage,
    #[msg("Feed name is empty or too long")]
    BadName,
    #[msg("Feed has no value yet")]
    NoValue,
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("This program and the verifier must share an upgrade authority")]
    UpgradeAuthorityMismatch,
}
