#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::program::{get_return_data, invoke, set_return_data};
use anchor_lang::Discriminator;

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
        f.count = 0;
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

    /// Mints the next route (seeded by the factory counter; many routes per
    /// wat are possible), pointing at the consumer `(program, store)`.
    ///
    /// Permissionless; the signer only pays rent. The index comes from the
    /// factory counter *at execution*, so callers must read it from the
    /// `Created` event rather than predicting it.
    /// 
    /// `wat`: The feed identifier (keccak256(name)) to route.
    pub fn create(ctx: Context<Create>, wat: [u8; 32]) -> Result<()> {
        let index = ctx.accounts.factory.count;
        ctx.accounts.factory.count = index.checked_add(1).unwrap();

        let route = &mut ctx.accounts.route;
        route.wat = wat;
        route.program = ctx.accounts.consumer_program.key();
        route.store = ctx.accounts.consumer_store.key();
        route.index = index;
        route.bump = ctx.bumps.route;
        emit!(Created {
            wat,
            program: route.program,
            store: route.store,
            route: route.key(),
            index,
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
            index: route.index,
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Routed Consumer CPI

    /// Forwards `read_with_age` to the routed consumer and re-emits its
    /// return data (`ValueAge`).
    ///
    /// Every routable consumer must expose `read_with_age`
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
pub struct Factory {
    /// Creates routers (`create`).
    pub owner: Pubkey,
    /// Route factory counter (used for route PDA seed).
    pub count: u64,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// Per-feed pointer: clients derive `["route", index]` and follow it to the
/// active consumer.
/// NOTE that the offsets here must match the offsets defined for a router in 
/// `sdk/val-reader`.
#[account]
#[derive(InitSpace)]
pub struct Route {
    /// The feed identifier (keccak256(name)).
    pub wat: [u8; 32],
    /// The active consumer program.
    pub program: Pubkey,
    /// The active store account, owned by `program`.
    pub store: Pubkey,
    /// The factory counter at creation.
    pub index: u64,
    pub bump: u8,
}

impl Route {
    pub const SEED: &'static [u8] = b"route";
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
pub struct Create<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// The next route, seeded by the factory counter.
    #[account(
        init,
        payer = payer,
        space = 8 + Route::INIT_SPACE,
        seeds = [Route::SEED, &factory.count.to_le_bytes()],
        bump,
    )]
    pub route: Account<'info, Route>,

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
    #[account(mut, seeds = [Route::SEED, &route.index.to_le_bytes()], bump = route.bump)]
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

/// Account order (route, consumer_program, store) is ABI: the val-reader
/// SDK's `read_via_cpi` builds this instruction by hand, so the order must be maintained.
#[derive(Accounts)]
pub struct ReadWithAge<'info> {
    #[account(seeds = [Route::SEED, &route.index.to_le_bytes()], bump = route.bump)]
    pub route: Account<'info, Route>,

    /// The routed consumer program.
    #[account(address = route.program, executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: pinned by `address` to the routed store.
    #[account(address = route.store)]
    pub store: UncheckedAccount<'info>,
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
    pub index: u64,
}

#[event]
pub struct ConsumerUpdated {
    pub wat: [u8; 32],
    pub program: Pubkey,
    pub store: Pubkey,
    pub index: u64,
}

#[error_code]
pub enum RouterError {
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("Routed consumer returned no data")]
    NoReturnData,
    #[msg("Caller is not the router owner")]
    NotOwner,
}
