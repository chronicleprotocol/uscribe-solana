#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::program::set_return_data;

declare_id!("Djgn79LQEdmzH5hXfUtzacw62kJGrJn6c4sGC4R2SNSr");

/// # Val-Consumer Router (uScribe router) + factory
///
/// Mirrors the val-consumer factory: `init_factory` bootstraps a
/// [`Factory`], `create` mints `Route` PDAs off its counter, seeded
/// `["route", index]`. Note that a Router does not require that 
/// the consumer it points to have the same `wat` value.
/// 
/// Roles:
///     - `owner` - governs the factory: repoints live routes to a different
///                 consumer.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
#[program]
pub mod uscribe_val_router {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Bootstraps the route factory.
    /// Only callable by this program's upgrade authority.
    pub fn init_factory(ctx: Context<InitFactory>, owner: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.owner = owner;
        f.bump = ctx.bumps.factory;
        emit!(OwnerUpdated { old_owner: Pubkey::default(), new_owner: owner });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Role Management


    /// Hands the owner role to a new key. Only callable by the owner.
    /// 
    /// `new_owner`: The new factory owner.
    pub fn set_owner(ctx: Context<SetOwner>, new_owner: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        emit!(OwnerUpdated { old_owner: f.owner, new_owner });
        f.owner = new_owner;
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Router Management

    /// Mints a route at `["route", creator, nonce]`, pointing at the consumer
    /// `(program, store)`. Many routes per wat are possible.
    ///
    /// Permissionless, but seeded on the **creator**, who must sign: a caller
    /// owns their own address space, so the address they are about to mint at
    /// cannot be squatted, and no shared counter serializes minting.
    ///
    /// `wat`:   The feed identifier (keccak256(name)) to route.
    /// `nonce`: The creator's salt, distinguishing their routes.
    pub fn create(ctx: Context<Create>, wat: [u8; 32], nonce: u64) -> Result<()> {
        let creator = ctx.accounts.creator.key();
        let route = &mut ctx.accounts.route;
        route.creator = creator;
        route.nonce = nonce;
        route.wat = wat;
        route.program = ctx.accounts.consumer_program.key();
        route.store = ctx.accounts.consumer_store.key();
        route.bump = ctx.bumps.route;
        emit!(Created {
            wat,
            program: route.program,
            store: route.store,
            route: route.key(),
            creator,
            nonce,
        });
        Ok(())
    }

    /// Points an existing route at a different consumer, moving every reader
    /// of that route at once. Only callable by the owner.
    pub fn set_consumer(ctx: Context<SetConsumer>) -> Result<()> {
        let route = &mut ctx.accounts.route;
        route.program = ctx.accounts.consumer_program.key();
        route.store = ctx.accounts.consumer_store.key();
        emit!(ConsumerUpdated {
            wat: route.wat,
            program: route.program,
            store: route.store,
            creator: route.creator,
            nonce: route.nonce,
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Mirror

    /// Records a routed consumer's newly poked `(val, age)`, so readers need
    /// only the route account. Only callable by the router consumer store PDA.
    ///
    /// `val`: The new value, 18-decimal fixed point.
    /// `age`: The validator-signed timestamp of the value.
    pub fn refresh(ctx: Context<Refresh>, val: u128, age: u64) -> Result<()> {
        let route = &mut ctx.accounts.route;
        
        // Don't fail if the store is wrong. This is deliberate to allow
        // a consumer to be rotated whilst both consumers are being poked
        // in parrallel.
        if ctx.accounts.store.key() != route.store {
            return Ok(());
        }

        route.val = val;
        route.age = age;
        emit!(Refreshed {
            wat: route.wat,
            creator: route.creator,
            nonce: route.nonce,
            val,
            age,
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Read Interface

    /// `readWithAge()` - `(val, age)` as return data, for callers
    /// who would rather the router enforce than parse the account themselves.
    pub fn read_with_age(ctx: Context<ReadWithAge>) -> Result<()> {
        let route = &ctx.accounts.route;
        require!(route.age != 0, RouterError::NoValue);
        let mut buf = Vec::new();
        ValueAge { val: route.val, age: route.age }.serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

#[account]
#[derive(InitSpace)]
pub struct Factory {
    /// Repoints live routes (`set_consumer`) and hands the role on.
    pub owner: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// Per-feed pointer **and** value mirror: clients derive `["route", index]`
/// and read the price straight out of it, with no second account and no CPI.
#[account]
#[derive(InitSpace)]
pub struct Route {
    /// The feed identifier (keccak256(name)).
    pub wat: [u8; 32],
    /// Mirrored value, [`Route::DECIMALS`] fixed point. Zero until the first
    /// `refresh`.
    pub val: u128,
    /// Mirrored validator-signed timestamp. Zero means "never refreshed".
    pub age: u64,
    /// The active consumer program.
    pub program: Pubkey,
    /// The active store account, owned by `program`.
    pub store: Pubkey,
    /// Who minted this route. Part of the PDA seeds, so a route's address is
    /// unreachable to anyone else.
    pub creator: Pubkey,
    /// The creator's chosen salt, so one creator can mint many routes.
    pub nonce: u64,
    pub bump: u8,
}

impl Route {
    pub const SEED: &'static [u8] = b"route";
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
    #[account(
        init,
        payer = payer,
        space = 8 + Factory::INIT_SPACE,
        seeds = [Factory::SEED],
        bump,
    )]
    pub factory: Account<'info, Factory>,
    /// Must be this program's upgrade authority, only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ RouterError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeValRouter>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ RouterError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetOwner<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    #[account(constraint = authority.key() == factory.owner @ RouterError::NotOwner)]
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
#[instruction(wat: [u8; 32], nonce: u64)]
pub struct Create<'info> {
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// The route, in the creator's own address space.
    #[account(
        init,
        payer = payer,
        space = 8 + Route::INIT_SPACE,
        seeds = [Route::SEED, creator.key().as_ref(), &nonce.to_le_bytes()],
        bump,
    )]
    pub route: Account<'info, Route>,
    /// Must sign: without this anyone could mint into another key's address
    /// space, which is exactly the squatting the seeds exist to prevent.
    pub creator: Signer<'info>,

    /// The consumer program to route to.
    /// CHECK: constrained `executable`; further pinned by owning `consumer_store`.
    #[account(executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// The store to route to. Required to be **owned by `consumer_program`**.
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = consumer_program.key())]
    pub consumer_store: UncheckedAccount<'info>,

    /// Pays the route's rent. Unconstrained: minting is permissionless.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetConsumer<'info> {
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    #[account(
        mut,
        seeds = [Route::SEED, route.creator.as_ref(), &route.nonce.to_le_bytes()],
        bump = route.bump
    )]
    pub route: Account<'info, Route>,

    /// CHECK: constrained `executable`; further pinned by owning `consumer_store`.
    #[account(executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = consumer_program.key())]
    pub consumer_store: UncheckedAccount<'info>,

    /// CHECK: constrained to be the factory's owner.
    #[account(constraint = authority.key() == factory.owner @ RouterError::NotOwner)]
    pub authority: Signer<'info>,
}

/// Pushing costs the poker one account; **reading costs nobody anything** —
/// that is the point of the mirror.
#[derive(Accounts)]
pub struct Refresh<'info> {
    #[account(
        mut,
        seeds = [Route::SEED, route.creator.as_ref(), &route.nonce.to_le_bytes()],
        bump = route.bump
    )]
    pub route: Account<'info, Route>,

    /// The consumer store pushing its value. Deliberately **not** pinned to
    /// `route.store` by a constraint.
    pub store: Signer<'info>,
}

/// One account. The val-reader SDK's `read_via_cpi` builds this instruction by
/// hand, so the shape is ABI.
#[derive(Accounts)]
pub struct ReadWithAge<'info> {
    #[account(
        seeds = [Route::SEED, route.creator.as_ref(), &route.nonce.to_le_bytes()],
        bump = route.bump
    )]
    pub route: Account<'info, Route>,
}

//------------------------------------------------------------------------------
// Events & Errors

#[event]
pub struct OwnerUpdated {
    pub old_owner: Pubkey,
    pub new_owner: Pubkey,
}

#[event]
pub struct Created {
    pub wat: [u8; 32],
    pub program: Pubkey,
    pub store: Pubkey,
    pub route: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

#[event]
pub struct ConsumerUpdated {
    pub wat: [u8; 32],
    pub program: Pubkey,
    pub store: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

#[event]
pub struct Refreshed {
    pub wat: [u8; 32],
    pub creator: Pubkey,
    pub nonce: u64,
    pub val: u128,
    pub age: u64,
}

#[error_code]
pub enum RouterError {
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("Routed consumer returned no data")]
    NoReturnData,
    #[msg("Caller is not the router owner")]
    NotOwner,
    #[msg("Routed consumer's return data is malformed")]
    BadReturnData,
    #[msg("Route holds no value")]
    NoValue,
}
