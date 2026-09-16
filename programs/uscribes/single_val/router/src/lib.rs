#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::program::set_return_data;

declare_id!("3pjNHmz4ZuxVAU51K5EFy3g2Mb4M5XbxCMdATg7akTrS");

/// # Single-val router
///
/// A router is a stable address for one price. It holds a pointer to a
/// consumer, and a copy of that consumer's value. A reader needs the router
/// account and nothing else.
///
/// `create` makes a router at `["router", creator, nonce]`. A router does not
/// have to hold the same `wat` as the consumer it points to.
///
/// Roles:
///     - `owner` - points a live router at a different consumer.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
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
        let f = &mut ctx.accounts.factory;
        emit!(OwnerUpdated {
            old_owner: f.owner,
            new_owner
        });
        f.owner = new_owner;
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Router Management

    /// Makes a router at `["router", creator, nonce]` for one consumer. A
    /// creator can make many routers for the same `wat`.
    ///
    /// Permissionless, but the creator must sign. The seeds hold the
    /// creator. Thus no other key can take the address, and no shared counter
    /// puts mints in sequence.
    ///
    /// `name`:  The pair name, for example `ETH/USD`. 128 bytes at most.
    /// `nonce`: The creator's salt.
    pub fn create(ctx: Context<Create>, name: String, nonce: u64) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_NAME,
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
        router.consumer_program = ctx.accounts.consumer_program.key();
        router.consumer = ctx.accounts.consumer.key();
        router.bump = ctx.bumps.router;
        emit!(Created {
            wat,
            name,
            consumer_program: router.consumer_program,
            consumer: router.consumer,
            router: router.key(),
            creator,
            nonce,
        });
        Ok(())
    }

    /// Points a router at a different consumer.
    ///
    /// Only callable by the owner.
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

    /// Copies the consumer's value into the router, if the router points to
    /// that consumer.
    ///
    /// The router reads the consumer account. The val/age ABI puts `val` and
    /// `age` at known offsets. Thus no CPI is necessary.
    ///
    /// Permissionless. Anyone can call it, with any consumer. A consumer
    /// that the router does not point to is ignored, and the call succeeds.
    /// Thus a consumer bound to this router takes pokes whether or not the
    /// router points back. Two consumers can be poked side by side, and the
    /// owner switches between them with `set_consumer`.
    ///
    /// An event occurs only when `age` changes.
    pub fn pull(ctx: Context<Pull>) -> Result<()> {
        let consumer = &ctx.accounts.consumer;
        let router = &mut ctx.accounts.router;
        if consumer.key() != router.consumer {
            return Ok(());
        }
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
    /// The program that owns the active consumer.
    pub consumer_program: Pubkey,
    /// The active consumer account.
    pub consumer: Pubkey,
    /// The key that made this router. It is part of the PDA seeds. Thus no
    /// other key can take the address.
    pub creator: Pubkey,
    /// The creator's salt. It lets one creator make many routers.
    pub nonce: u64,
    pub bump: u8,
    /// The decimal places of `val`. Always [`Router::DECIMALS`]. It is here,
    /// and not only a constant, so a client that reads the account alone can
    /// see the scale.
    pub decimals: u8,
    /// The pair name, for example `ETH/USD`. A reader cannot get it back from
    /// `wat`, because `wat` is a hash. Thus the name is here as well.
    #[max_len(MAX_NAME)]
    pub name: String,
}

/// The largest pair name.
pub const MAX_NAME: usize = 128;

/// The val/age ABI. A consumer account starts with the 8-byte discriminator,
/// then `wat`, then `val`, then `age`. The router reads the last two here.
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
const VAL_AGE_END: usize = 64;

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

    /// The program that owns the consumer.
    /// CHECK: must be executable, and must own `consumer`.
    #[account(executable)]
    pub consumer_program: UncheckedAccount<'info>,
    /// The consumer this router points to.
    /// CHECK: the `owner` constraint checks it.
    #[account(owner = consumer_program.key())]
    pub consumer: UncheckedAccount<'info>,

    /// Pays the rent. Anyone can mint, thus this key has no constraint.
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

/// One account. The val-reader SDK builds this instruction by hand. Thus the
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

#[event]
pub struct Created {
    pub wat: [u8; 32],
    pub name: String,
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
}
