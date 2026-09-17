#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::program::set_return_data;

declare_id!("4rwYTjb2pjZdGYrsHseCXhBLGHr7MyPRxi6pgyqefkqi");

/// The largest acceptable router name, in bytes.
pub const MAX_LEN_NAME: usize = 128;

/// The val/age ABI. A consumer account starts with the 8-byte discriminator,
/// then `wat`, then `val`, then `age`. The router reads the last two here.
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
const VAL_AGE_END: usize = 64;

/// # single_val Router
///
/// Router implementation for `(val, age)` payloads.
///
/// The router holds a pointer to a consumer from which it pulls its payload.
/// Readers only need the router's account to integrate uScribe oracles.
///
/// Note that a router does not have to hold the same `wat` as the consumer it
/// points to.
///
/// ## Roles
///
/// - `owner` - points a live router at a different consumer.
///
/// ---
///
/// Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>
#[program]
pub mod uscribe_single_val_router {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Starts the factory.
    ///
    /// Only callable by the program upgrade authority.
    pub fn init_factory(ctx: Context<InitFactory>, owner: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.owner = owner;
        f.bump = ctx.bumps.factory;
        emit!(OwnerUpdated {
            old_owner: Pubkey::default(),
            new_owner: owner
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Role Management

    /// Gives the owner role to `new_owner`.
    ///
    /// Only callable by the owner.
    pub fn set_owner(ctx: Context<SetOwner>, new_owner: Pubkey) -> Result<()> {
        // Return early if possible.
        let f = &mut ctx.accounts.factory;
        if f.owner == new_owner {
            return Ok(());
        }

        // Otherwise update state.
        emit!(OwnerUpdated {
            old_owner: f.owner,
            new_owner
        });
        f.owner = new_owner;
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Router Management

    /// Makes a router at `["router", creator, nonce]`. A creator can make many
    /// routers for the same `wat`.
    ///
    /// The router starts unpointed: it names no consumer, and `pull` does
    /// nothing until `set_consumer` points it. A consumer names this router
    /// when it is made, thus the router must exist first.
    ///
    /// Permissionless, but the creator must sign. The seeds hold the
    /// creator. Thus no other key can take the address, and no shared counter
    /// puts mints in sequence.
    ///
    /// `name`: The name, for example `ETH/USD`. 128 bytes at most.
    /// `nonce`: The creator's salt.
    pub fn create(ctx: Context<Create>, name: String, nonce: u64) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_LEN_NAME,
            RouterError::BadName
        );
        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let creator = ctx.accounts.creator.key();
        let router = &mut ctx.accounts.router;
        router.creator = creator;
        router.nonce = nonce;
        router.wat = wat;
        router.decimals = Router::DECIMALS;
        router.name = name.clone();
        router.consumer_program = Pubkey::default();
        router.consumer = Pubkey::default();
        router.bump = ctx.bumps.router;
        emit!(Created {
            wat,
            name,
            router: router.key(),
            creator,
            nonce,
        });
        Ok(())
    }

    /// Points a fresh router at its first consumer.
    ///
    /// Only callable once, while the router points at nothing, and only by
    /// the router's creator. Thus making an oracle stays permissionless: the
    /// router, the consumer and this call go in one transaction. Pointing a
    /// live router somewhere else is `set_consumer`, which is the owner's.
    pub fn init_consumer(ctx: Context<InitConsumer>) -> Result<()> {
        let router = &mut ctx.accounts.router;
        require!(
            router.consumer == Pubkey::default(),
            RouterError::AlreadyPointed
        );
        router.consumer_program = ctx.accounts.consumer_program.key();
        router.consumer = ctx.accounts.consumer.key();
        emit!(ConsumerInitialized {
            wat: router.wat,
            consumer_program: router.consumer_program,
            consumer: router.consumer,
            creator: router.creator,
            nonce: router.nonce,
        });
        Ok(())
    }

    /// Points a router at a different consumer, then copies that consumer's
    /// value. Thus the router shows the new consumer at once. A consumer
    /// that holds no value yet leaves the router with no value.
    ///
    /// Only callable by the owner.
    pub fn set_consumer(ctx: Context<SetConsumer>) -> Result<()> {
        // Return early if possible.
        let (consumer_program, consumer) = (
            ctx.accounts.consumer_program.key(),
            ctx.accounts.consumer.key(),
        );
        let router = &mut ctx.accounts.router;
        if router.consumer == consumer && router.consumer_program == consumer_program {
            return Ok(());
        }

        // Otherwise update state.
        router.consumer_program = consumer_program;
        router.consumer = consumer;
        emit!(ConsumerUpdated {
            wat: router.wat,
            consumer_program: router.consumer_program,
            consumer: router.consumer,
            creator: router.creator,
            nonce: router.nonce,
        });
        mirror(router, &ctx.accounts.consumer)
    }

    //------------------------------------------------------------------------------
    // Mirror

    /// Copies the consumer's value into the router, if the router points to
    /// that consumer.
    ///
    /// The router reads the consumer account. The val/age ABI puts `val` and
    /// `age` at known offsets. Thus no CPI is necessary.
    ///
    /// Permissionless, this is necessary to allow for consumer rotation.
    ///
    /// An event occurs only when the value or the age changes.
    pub fn pull(ctx: Context<Pull>) -> Result<()> {
        let consumer = &ctx.accounts.consumer;
        let router = &mut ctx.accounts.router;
        // An unpointed router copies nothing. This check comes first: the
        // default pubkey is the system program's address, thus without it a
        // caller could pass that account and reach the comparison below.
        if router.consumer == Pubkey::default() {
            return Ok(());
        }
        // Important that this doesn't error to allow a new consumer
        // try and call pull on a router that hasn't migrated to it yet.
        if consumer.key() != router.consumer {
            return Ok(());
        }
        mirror(router, consumer)
    }

    //------------------------------------------------------------------------------
    // Read Interface

    /// Returns `(val, age)` as return data, for a caller that prefers a CPI
    /// to a parse of the account.
    pub fn read_with_age(ctx: Context<ReadWithAge>) -> Result<()> {
        let router = &ctx.accounts.router;
        require!(router.age != 0, RouterError::NoValue);
        let mut buf = Vec::new();
        ValueAge {
            val: router.val,
            age: router.age,
        }
        .serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }
}

/// Copies `consumer`'s `(val, age)` into `router`. The consumer program must
/// own the account, and it must hold the val/age prefix. An event occurs only
/// when the value or the age changes. A retirement zeroes the value and keeps
/// the age, thus the value is part of the test.
fn mirror(router: &mut Account<Router>, consumer: &AccountInfo) -> Result<()> {
    require_keys_eq!(
        *consumer.owner,
        router.consumer_program,
        RouterError::NotConsumerProgram
    );
    let data = consumer.try_borrow_data()?;
    require!(data.len() >= VAL_AGE_END, RouterError::NotValAgeConsumer);
    let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
    let age = u64::from_le_bytes(data[AGE_OFFSET..VAL_AGE_END].try_into().unwrap());
    drop(data);

    let moved = age != router.age || val != router.val;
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
// State

#[account]
#[derive(InitSpace)]
pub struct Factory {
    /// Points live routers at a different consumer, and hands the role on.
    pub owner: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// A pointer to a consumer, and a copy of its value. A client reads the
/// price out of this one account. No second account and no CPI are
/// necessary.
#[account]
#[derive(InitSpace)]
pub struct Router {
    /// The consumer identifier (keccak256(name)).
    pub wat: [u8; 32],
    /// The copied value, [`Router::DECIMALS`] fixed point. Zero until the
    /// first `pull`.
    pub val: u128,
    /// The copied timestamp, signed by the validators. Zero means "no value".
    pub age: u64,
    /// The program that owns the active consumer. The default pubkey until
    /// `set_consumer` points this router.
    pub consumer_program: Pubkey,
    /// The active consumer account. The default pubkey until `set_consumer`
    /// points this router; while it is unset, `pull` does nothing.
    pub consumer: Pubkey,
    /// The key that made this router. It is part of the PDA seeds. Thus no
    /// other key can take the address.
    pub creator: Pubkey,
    /// The creator's salt. It lets one creator make many routers.
    pub nonce: u64,
    /// The decimal places of `val`. Always [`Router::DECIMALS`]. It is here,
    /// and not only a constant, so a client that reads the account alone can
    /// see the scale.
    pub decimals: u8,
    /// PDA bump seed.
    pub bump: u8,
    /// The name, for example `ETH/USD`. A reader cannot get it back from
    /// `wat`, because `wat` is a hash. Thus the name is here as well.
    #[max_len(MAX_LEN_NAME)]
    pub name: String,
}

impl Router {
    pub const SEED: &'static [u8] = b"router";
    pub const DECIMALS: u8 = 18;
}

/// The return value of `read_with_age`.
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
    /// Must be this program's upgrade authority. Only the deployer starts it.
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
#[instruction(name: String, nonce: u64)]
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
    /// Must sign. Without this, any key could mint into another key's
    /// address space.
    pub creator: Signer<'info>,

    /// Pays the rent. Anyone can mint, thus this key has no constraint.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// `init_consumer`: the first pointing, by the router's creator.
#[derive(Accounts)]
pub struct InitConsumer<'info> {
    #[account(
        mut,
        seeds = [Router::SEED, router.creator.as_ref(), &router.nonce.to_le_bytes()],
        bump = router.bump
    )]
    pub router: Account<'info, Router>,

    /// CHECK: must be executable, and must own `consumer`.
    #[account(executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = consumer_program.key())]
    pub consumer: UncheckedAccount<'info>,

    /// CHECK: must be the router's creator.
    #[account(constraint = creator.key() == router.creator @ RouterError::NotCreator)]
    pub creator: Signer<'info>,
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

    /// CHECK: must be executable, and must own `consumer`.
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

    /// A consumer. The router copies from it only if it is the consumer the
    /// router points to.
    /// CHECK: the handler compares it with `router.consumer`, and then
    /// checks that the consumer program owns it.
    pub consumer: UncheckedAccount<'info>,
}

/// One account. The single_val SDK builds this instruction by hand. Thus the
/// shape is an ABI.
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

/// A router was made. It is unpointed until `set_consumer`.
#[event]
pub struct Created {
    pub wat: [u8; 32],
    pub name: String,
    pub router: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

/// A fresh router was pointed at its first consumer, as part of making an
/// oracle. A later repoint is `ConsumerUpdated`, which is a governance act.
#[event]
pub struct ConsumerInitialized {
    pub wat: [u8; 32],
    pub consumer_program: Pubkey,
    pub consumer: Pubkey,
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
    #[msg("Caller is not the router owner")]
    NotOwner,
    #[msg("Router holds no value")]
    NoValue,
    #[msg("Account is too small to hold a val/age prefix")]
    NotValAgeConsumer,
    #[msg("The consumer the router points to is not owned by its consumer program")]
    NotConsumerProgram,
    #[msg("Router name is empty or too long")]
    BadName,
    #[msg("Router already points at a consumer. Use set_consumer to repoint")]
    AlreadyPointed,
    #[msg("Caller is not the router's creator")]
    NotCreator,
}
