#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::program::set_return_data;

declare_id!("Djgn79LQEdmzH5hXfUtzacw62kJGrJn6c4sGC4R2SNSr");

/// # Val-Consumer Router (uScribe router) + factory
///
/// Mirrors the val-consumer factory: `init_factory` bootstraps a
/// [`Factory`], `create` mints `Router` PDAs off its counter, seeded
/// `["router", index]`. Note that a Router does not require that 
/// the consumer it points to have the same `wat` value.
/// 
/// Roles:
///     - `owner` - governs the factory: repoints live routers to a different
///                 consumer.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
#[program]
pub mod uscribe_single_val_router {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Bootstraps the router factory.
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


    /// Hands the owner role to a new key.
    /// Only callable by the owner.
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

    /// Mints a router at `["router", creator, nonce]`, pointing at the consumer
    /// `(program, store)`. Many routers per wat are possible.
    ///
    /// Permissionless, but seeded on the **creator**, who must sign: a caller
    /// owns their own address space, so the address they are about to mint at
    /// cannot be squatted, and no shared counter serializes minting.
    ///
    /// `wat`:   The consumer identifier (keccak256(name)) to router.
    /// `nonce`: The creator's salt, distinguishing their routers.
    pub fn create(ctx: Context<Create>, wat: [u8; 32], nonce: u64) -> Result<()> {
        let creator = ctx.accounts.creator.key();
        let router = &mut ctx.accounts.router;
        router.creator = creator;
        router.nonce = nonce;
        router.wat = wat;
        router.consumer_program = ctx.accounts.consumer_program.key();
        router.consumer = ctx.accounts.consumer.key();
        router.bump = ctx.bumps.router;
        emit!(Created {
            wat,
            consumer_program: router.consumer_program,
            consumer: router.consumer,
            router: router.key(),
            creator,
            nonce,
        });
        Ok(())
    }

    /// Points an existing router at a different consumer, moving every reader
    /// of that router at once. Only callable by the owner.
    pub fn set_consumer(ctx: Context<SetConsumer>) -> Result<()> {
        let router = &mut ctx.accounts.router;
        router.consumer_program = ctx.accounts.consumer_program.key();
        router.consumer = ctx.accounts.consumer.key();
        emit!(ConsumerUpdated {
            wat: router.wat,
            consumer_program: router.consumer_program,
            consumer: router.consumer,
            creator: router.creator,
            nonce: router.nonce,
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Mirror

    /// Copies the consumer's value into the router.
    ///
    /// The router reads the consumer account directly. The val/age ABI puts
    /// `wat`, `val` and `age` at known offsets. Thus no CPI is necessary.
    ///
    /// This instruction is permissionless. The account checks are the
    /// authority, not the caller: the router accepts data only from the
    /// consumer that the router points to, and the consumer program must own
    /// that account.
    ///
    /// An event occurs only when `age` changes, this prevents spamming the 
    /// logs.
    pub fn pull(ctx: Context<Pull>) -> Result<()> {
        if ctx.accounts.consumer.key() != ctx.accounts.router.consumer {
            return Ok(());
        }
        require_keys_eq!(
            *ctx.accounts.consumer.owner,
            ctx.accounts.router.consumer_program,
            RouterError::NotRoutedConsumer
        );

        let data = ctx.accounts.consumer.try_borrow_data()?;
        require!(data.len() >= VAL_AGE_END, RouterError::NotValAgeConsumer);
        let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
        let age = u64::from_le_bytes(data[AGE_OFFSET..VAL_AGE_END].try_into().unwrap());
        drop(data);

        let router = &mut ctx.accounts.router;
        let moved = age != router.age;
        router.val = val;
        router.age = age;

        if moved {
            emit!(Pulled {
                wat: router.wat,
                creator: router.creator,
                nonce: router.nonce,
                val,
                age,
            });
        }
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Read Interface

    /// `readWithAge()` - `(val, age)` as return data, for callers
    /// who would rather the router enforce than parse the account themselves.
    pub fn read_with_age(ctx: Context<ReadWithAge>) -> Result<()> {
        let router = &ctx.accounts.router;
        require!(router.age != 0, RouterError::NoValue);
        let mut buf = Vec::new();
        ValueAge { val: router.val, age: router.age }.serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

#[account]
#[derive(InitSpace)]
pub struct Factory {
    /// Repoints live routers (`set_consumer`) and hands the role on.
    pub owner: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// A pointer to a consumer, and a copy of its value. A client derives
/// `["router", creator, nonce]`
/// and read the price straight out of it, with no second account and no CPI.
#[account]
#[derive(InitSpace)]
pub struct Router {
    /// The consumer identifier (keccak256(name)).
    pub wat: [u8; 32],
    /// Mirrored value, [`Router::DECIMALS`] fixed point. Zero until the first
    /// `refresh`.
    pub val: u128,
    /// Mirrored validator-signed timestamp. Zero means "never refreshed".
    pub age: u64,
    /// The program that owns the active consumer.
    pub consumer_program: Pubkey,
    /// The active consumer account.
    pub consumer: Pubkey,
    /// Who minted this router. Part of the PDA seeds, so a router's address is
    /// unreachable to anyone else.
    pub creator: Pubkey,
    /// The creator's chosen salt, so one creator can mint many routers.
    pub nonce: u64,
    pub bump: u8,
}

/// The val/age ABI. Each routable consumer account starts with the 8-byte
/// discriminator, then `wat`, then `val`, then `age`. The router reads the
/// last two at these offsets.
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
const VAL_AGE_END: usize = 64;

impl Router {
    pub const SEED: &'static [u8] = b"router";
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
    pub program: Program<'info, crate::program::UscribeSingleValRouter>,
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
    /// The router, in the creator's own address space.
    #[account(
        init,
        payer = payer,
        space = 8 + Router::INIT_SPACE,
        seeds = [Router::SEED, creator.key().as_ref(), &nonce.to_le_bytes()],
        bump,
    )]
    pub router: Account<'info, Router>,
    /// Must sign: without this anyone could mint into another key's address
    /// space.
    pub creator: Signer<'info>,

    /// The consumer program to router to.
    /// CHECK: constrained `executable`; further pinned by owning `consumer_store`.
    #[account(executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// The consumer to router to. Required to be **owned by `consumer_program`**.
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = consumer_program.key())]
    pub consumer: UncheckedAccount<'info>,

    /// Pays the router's rent. Unconstrained: minting is permissionless.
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
        seeds = [Router::SEED, router.creator.as_ref(), &router.nonce.to_le_bytes()],
        bump = router.bump
    )]
    pub router: Account<'info, Router>,

    /// CHECK: constrained `executable`; further pinned by owning `consumer_store`.
    #[account(executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = consumer_program.key())]
    pub consumer: UncheckedAccount<'info>,

    /// CHECK: constrained to be the factory's owner.
    #[account(constraint = authority.key() == factory.owner @ RouterError::NotOwner)]
    pub authority: Signer<'info>,
}


#[derive(Accounts)]
pub struct Pull<'info> {
    #[account(
        mut,
        seeds = [Router::SEED, router.creator.as_ref(), &router.nonce.to_le_bytes()],
        bump = router.bump
    )]
    pub router: Account<'info, Router>,

    /// The consumer that this router points to. Deliberately unconstrained
    /// here: the handler compares it with `router.consumer` and does nothing
    /// when they differ.
    /// CHECK: checked in the handler.
    pub consumer: UncheckedAccount<'info>,
}

/// One account. The val-reader SDK's `read_via_cpi` builds this instruction by
/// hand, so the shape is ABI.
#[derive(Accounts)]
pub struct ReadWithAge<'info> {
    #[account(
        seeds = [Router::SEED, router.creator.as_ref(), &router.nonce.to_le_bytes()],
        bump = router.bump
    )]
    pub router: Account<'info, Router>,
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
    pub consumer_program: Pubkey,
    pub consumer: Pubkey,
    pub router: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

#[event]
pub struct ConsumerUpdated {
    pub wat: [u8; 32],
    pub consumer_program: Pubkey,
    pub consumer: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

#[event]
pub struct Pulled {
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
    #[msg("Router holds no value")]
    NoValue,
    #[msg("Account is too small to hold a val/age prefix")]
    NotValAgeConsumer,
    #[msg("Routed program does not own the consumer account")]
    NotRoutedConsumer,
}
