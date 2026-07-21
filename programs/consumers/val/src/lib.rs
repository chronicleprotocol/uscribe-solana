// Anchor 0.31's `#[program]` expansion emits calls to deprecated APIs, so the
// allow must sit at crate root. Remove once Anchor stops emitting them.
#![allow(deprecated)]

use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::{invoke_signed, set_return_data};
use anchor_lang::solana_program::system_instruction;
use anchor_lang::Discriminator;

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
pub mod uscribe_val_consumer {
    use super::*;

    /// Bootstraps the factory with its default auth list, binding it to a
    /// verifier.
    ///
    /// The verifier is supplied as **accounts, not a hardcoded id**; both keys
    /// are recorded and stamped onto every feed. `initial_authed` seeds the
    /// full admin set in one shot (eg deployer + governance vault); the
    /// caller passes one uninitialized `[AUTHED_SEED, who]` marker PDA per
    /// member as remaining accounts, in order. Only callable by the shared
    /// upgrade authority of this program and the verifier — see [`InitFactory`].
    pub fn init_factory<'info>(
        ctx: Context<'_, '_, 'info, 'info, InitFactory<'info>>,
        initial_authed: Vec<Pubkey>,
    ) -> Result<()> {
        require!(!initial_authed.is_empty(), ValError::EmptyAuthList);
        let f = &mut ctx.accounts.factory;
        f.count = 0;
        f.verifier_program = ctx.accounts.verifier_program.key();
        f.verifier_config = ctx.accounts.verifier_config.key();
        f.bump = ctx.bumps.factory;

        require!(
            ctx.remaining_accounts.len() == initial_authed.len(),
            ValError::BadAuthMarker
        );
        let rent = Rent::get()?.minimum_balance(8 + Membership::INIT_SPACE);
        for (who, marker) in initial_authed.iter().zip(ctx.remaining_accounts.iter()) {
            let (pda, bump) =
                Pubkey::find_program_address(&[AUTHED_SEED, who.as_ref()], ctx.program_id);
            require_keys_eq!(marker.key(), pda, ValError::BadAuthMarker);
            invoke_signed(
                &system_instruction::create_account(
                    &ctx.accounts.payer.key(),
                    &pda,
                    rent,
                    (8 + Membership::INIT_SPACE) as u64,
                    ctx.program_id,
                ),
                &[
                    ctx.accounts.payer.to_account_info(),
                    marker.clone(),
                    ctx.accounts.system_program.to_account_info(),
                ],
                &[&[AUTHED_SEED, who.as_ref(), &[bump]]],
            )?;
            // Write the Membership layout the `membership!` macro defines:
            // discriminator ++ who ++ set ++ bump.
            let mut data = marker.try_borrow_mut_data()?;
            data[..8].copy_from_slice(Membership::DISCRIMINATOR);
            data[8..40].copy_from_slice(who.as_ref());
            data[40] = AUTHED;
            data[41] = bump;
            emit!(AuthGranted { caller: Pubkey::default(), who: *who });
        }
        Ok(())
    }

    /// `rely(who)`: add an authed member. Only callable by auth'ed callers.
    pub fn rely(ctx: Context<Rely>, who: Pubkey) -> Result<()> {
        ctx.accounts.new_member.grant(who, AUTHED, ctx.bumps.new_member);
        emit!(AuthGranted { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// `deny(who)`: remove an authed member. Only callable by auth'ed callers.
    pub fn deny(ctx: Context<Deny>, who: Pubkey) -> Result<()> {
        emit!(AuthRenounced { caller: *ctx.accounts.authority.key, who });
        Ok(())
    }

    /// Mints a new child feed named `name`, and optionally its route in the
    /// same call: with the router accounts supplied it CPIs the router's
    /// `init_route` so the route targets the new child; with them omitted the
    /// feed is unrouted (a route can be added later via `init_route`
    /// directly). Like uScribe, `wat = keccak256(name)`. The router gates
    /// route creation on the *target program's* auth set, so the caller's
    /// factory marker forwards as the CPI's auth — being auth'ed here is all
    /// it takes.
    pub fn create(ctx: Context<Create>, name: String) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_NAME,
            ValError::BadName
        );
        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let verifier_program = ctx.accounts.factory.verifier_program;
        let verifier_config = ctx.accounts.factory.verifier_config;
        let index = ctx.accounts.factory.count;
        ctx.accounts.factory.count = index.checked_add(1).unwrap();

        let child = &mut ctx.accounts.child;
        child.wat = wat;
        child.name = name.clone();
        child.verifier_program = verifier_program;
        child.verifier_config = verifier_config;
        child.index = index;
        child.bump = ctx.bumps.child;
        child.decimals = ValStore::DECIMALS;
        child.proof_uri = String::new();
        let child = ctx.accounts.child.key();

        emit!(Created {
            wat,
            name: name.clone(),
            decimals: ValStore::DECIMALS,
            verifier_program,
            verifier_config,
            child,
            index
        });

        match (&ctx.accounts.router_program, &ctx.accounts.route) {
            (Some(router_program), Some(route)) => {
                let cpi = CpiContext::new(
                    router_program.to_account_info(),
                    uscribe_val_router::cpi::accounts::InitRoute {
                        route: route.to_account_info(),
                        target_program: ctx.accounts.this_program.to_account_info(),
                        target_store: ctx.accounts.child.to_account_info(),
                        authority: ctx.accounts.authority.to_account_info(),
                        caller_authed: ctx.accounts.caller_authed.to_account_info(),
                        system_program: ctx.accounts.system_program.to_account_info(),
                    },
                );
                uscribe_val_router::cpi::init_route(cpi, wat, name)
            }
            (None, None) => Ok(()),
            _ => err!(ValError::PartialRouterAccounts),
        }
    }

    /// Handles a verified poke forwarded by the verifier. The signed `payload`
    /// is uScribe's `abi.encode(PokeData { uint48 age, uint128 val })` — two
    /// left-padded 32-byte words. `val` is stored as-is (an 18-decimal
    /// `u128`, [`ValStore::DECIMALS`]); `age` must be strictly increasing.
    pub fn poke(
        ctx: Context<Poke>,
        wat: [u8; 32],
        payload: Vec<u8>,
        proof_uri: String,
    ) -> Result<()> {
        require!(payload.len() == 64, ValError::BadPayload);
        require!(proof_uri.len() <= MAX_PROOF_URI, ValError::ProofUriTooLong);

        // Word 0: uint48 age. Padding must be clean, as abi.decode enforces.
        require!(payload[..26] == [0u8; 26], ValError::BadPayload);
        let mut age_be = [0u8; 8];
        age_be[2..].copy_from_slice(&payload[26..32]);
        let age = u64::from_be_bytes(age_be);

        // Word 1: uint128 val.
        require!(payload[32..48] == [0u8; 16], ValError::BadPayload);
        let val = u128::from_be_bytes(payload[48..].try_into().unwrap());

        let store = &mut ctx.accounts.store;
        require_keys_eq!(
            ctx.accounts.verifier.key(),
            store.verifier_config,
            ValError::NotVerifier
        );
        require!(store.wat == wat, ValError::WrongWat);
        require!(age > store.age, ValError::StaleMessage);

        store.age = age;
        store.val = val;
        store.proof_uri = proof_uri;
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
        set_return_data(&ValueAge { val: s.val, age: s.age }.try_to_vec()?);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

/// Pins the verifier bound at `init_factory` and counts minted children. The
/// count plus `Created` events make the set of live children fetchable.
#[account]
#[derive(InitSpace)]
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
}

/// Max feed-name length; like uScribe, `wat = keccak256(name)`.
pub const MAX_NAME: usize = 32;
/// Max stored proof-URI length.
pub const MAX_PROOF_URI: usize = 128;

/// A child feed — a PDA seeded by its factory `index`, so many can exist per
/// wat. Like uScribe, it has a `name` with `wat == keccak256(name)`.
#[account]
#[derive(InitSpace)]
pub struct ValStore {
    pub wat: [u8; 32],
    #[max_len(MAX_NAME)]
    pub name: String,
    /// Stamped from the factory: the verifier **program** that owns the toll
    /// markers gating this feed's readers.
    pub verifier_program: Pubkey,
    /// Stamped from the factory: the verifier **config PDA** allowed to `poke`.
    pub verifier_config: Pubkey,
    /// The latest value, [`Self::DECIMALS`]-decimal fixed point.
    pub val: u128,
    pub age: u64,
    pub index: u64,
    pub bump: u8,
    /// The value's decimal places; always [`Self::DECIMALS`].
    pub decimals: u8,
    /// The proof URI of the latest poke (eg ipfs://…) — part of the message
    /// the validators signed, so the stored value is traceable to its proof.
    #[max_len(MAX_PROOF_URI)]
    pub proof_uri: String,
}

impl ValStore {
    pub const SEED: &'static [u8] = b"val";
    /// Values are 18-decimal fixed point, exactly as poked (uScribe's uint128).
    pub const DECIMALS: u8 = 18;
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
pub struct InitFactory<'info> {
    #[account(init, payer = payer, space = 8 + Factory::INIT_SPACE, seeds = [Factory::SEED], bump)]
    pub factory: Account<'info, Factory>,
    // The default auth list's marker PDAs arrive as remaining accounts, one
    // uninitialized `[AUTHED_SEED, who]` PDA per member, in `initial_authed`
    // order; the handler creates and writes each.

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
    pub program: Program<'info, crate::program::UscribeValConsumer>,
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

/// `create`: mints the child; with the optional router leg supplied (all
/// three or none), also CPIs the router's `init_route`. The router validates
/// its own accounts (route PDA, the forwarded auth marker); this program just
/// forwards them with the caller's signature.
#[derive(Accounts)]
pub struct Create<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// The child PDA, seeded by the current factory counter.
    #[account(
        init,
        payer = authority,
        space = 8 + ValStore::INIT_SPACE,
        seeds = [ValStore::SEED, &factory.count.to_le_bytes()],
        bump,
    )]
    pub child: Account<'info, ValStore>,
    /// An auth'ed caller (pays the child's and the route's rent).
    #[account(mut)]
    pub authority: Signer<'info>,
    /// The auth gate: the caller's marker PDA at `[AUTHED_SEED, authority]`
    /// under this program — its existence is the proof of auth.
    #[account(seeds = [AUTHED_SEED, authority.key().as_ref()], bump = caller_authed.bump)]
    pub caller_authed: Account<'info, Membership>,
    /// This program's executable account — the route's target program. Always
    /// required: it can't join the optional pair because Anchor encodes a
    /// `None` optional as the executing program's id, which is this account's
    /// only legitimate value.
    pub this_program: Program<'info, crate::program::UscribeValConsumer>,
    pub system_program: Program<'info, System>,

    /// The router program to CPI, for a routed feed.
    pub router_program: Option<Program<'info, uscribe_val_router::program::UscribeValRouter>>,
    /// The route PDA to create; validated by the router's `init` constraints.
    /// CHECK: validated by the router.
    #[account(mut)]
    pub route: Option<UncheckedAccount<'info>>,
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
    pub decimals: u8,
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
    #[msg("Payload is not an abi-encoded PokeData (uint48 age, uint128 val)")]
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
    #[msg("Default auth list must not be empty")]
    EmptyAuthList,
    #[msg("Auth marker account does not match the expected PDA")]
    BadAuthMarker,
    #[msg("Proof URI exceeds the maximum length")]
    ProofUriTooLong,
    #[msg("Router accounts must be supplied together (all or none)")]
    PartialRouterAccounts,
}
