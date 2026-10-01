use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::program::set_return_data;

declare_id!("4rwYTjb2pjZdGYrsHseCXhBLGHr7MyPRxi6pgyqefkqi");

/// The largest acceptable router name, in bytes.
pub const MAX_LEN_NAME: usize = 128;

/// The single_val ABI. A consumer account starts with the 8-byte discriminator,
/// then `wat`, `val`, `age`, `poke_age` and `poke_slot`. The router reads
/// everything but the `wat`.
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
const POKE_AGE_OFFSET: usize = 64;
const POKE_SLOT_OFFSET: usize = 72;
const PREFIX_END: usize = 80;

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

    //--------------------------------------------------------------------------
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

    //--------------------------------------------------------------------------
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

    //--------------------------------------------------------------------------
    // Router Management

    /// Makes a router at `["router", creator, nonce]`. A creator can make many
    /// routers for the same `wat`.
    ///
    /// The router starts without pointing to any consumer, and `pull` does
    /// nothing until `set_consumer` points it.
    ///
    /// Permissionless, but the creator must sign. The seeds hold the creator.
    ///
    /// `name`: The router's name. 128 bytes at most.
    /// `nonce`: The creator's salt.
    pub fn create(ctx: Context<Create>, name: String, nonce: u64) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_LEN_NAME,
            RouterError::BadName
        );

        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let creator = ctx.accounts.creator.key();

        let router = &mut ctx.accounts.router;
        router.wat = wat;
        router.consumer_program = Pubkey::default();
        router.consumer = Pubkey::default();
        router.creator = creator;
        router.nonce = nonce;
        router.decimals = Router::DECIMALS;
        router.bump = ctx.bumps.router;
        router.name = name.clone();
        emit!(Created {
            wat,
            name,
            router: router.key(),
            creator,
            nonce,
        });
        Ok(())
    }

    /// Points a fresh router at its first consumer and pulls from it.
    ///
    /// Only callable once, while the router points at nothing, and only by
    /// the router's creator.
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
            router: router.key(),
            consumer_program: router.consumer_program,
            consumer: router.consumer,
        });
        pull_from_consumer(router, &ctx.accounts.consumer)
    }

    /// Points a router at a different consumer and pulls from it.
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
            router: router.key(),
            consumer_program: router.consumer_program,
            consumer: router.consumer,
        });
        pull_from_consumer(router, &ctx.accounts.consumer)
    }

    //--------------------------------------------------------------------------
    // Pull

    /// Copies the consumer's value into the router, if the router points to
    /// that consumer.
    ///
    /// The router reads the consumer account. The `(val, age)` ABI puts `val`
    /// and `age` at known offsets. Thus no CPI is necessary.
    ///
    /// Permissionless, this is necessary to allow for consumer rotation.
    ///
    /// An event occurs only when the value or the age changes.
    pub fn pull(ctx: Context<Pull>) -> Result<()> {
        let consumer = &ctx.accounts.consumer;
        let router = &mut ctx.accounts.router;

        // NO-OP if consumer not set.
        //
        // An unpointed router copies nothing. This check must come first as the
        // default pubkey is the system program's address, thus without it a
        // caller could pass that account and reach the comparison below.
        if router.consumer == Pubkey::default() {
            return Ok(());
        }

        // NO-OP if consumer does not match.
        //
        // Important that this doesn't error to allow a new consumer
        // try and call pull on a router that hasn't migrated to it yet.
        if consumer.key() != router.consumer {
            return Ok(());
        }

        pull_from_consumer(router, consumer)
    }

    //--------------------------------------------------------------------------
    // Read Interface

    /// Returns the router's data as return data, for a caller that prefers a
    /// CPI to parsing the account.
    pub fn read(ctx: Context<Read>) -> Result<()> {
        let router = &ctx.accounts.router;
        require!(router.age != 0, RouterError::NoValue);
        let mut buf = Vec::new();
        UScribeSingleValueData {
            val: router.val,
            age: router.age,
            poke_age: router.poke_age,
            poke_slot: router.poke_slot,
        }
        .serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }
}

/// Pulls `consumer`'s value into `router`. The consumer program must own the
/// account, and the account must be long enough to hold the single_val prefix.
fn pull_from_consumer(router: &mut Account<Router>, consumer: &AccountInfo) -> Result<()> {
    require_keys_eq!(
        *consumer.owner,
        router.consumer_program,
        RouterError::NotConsumerProgram
    );

    let data = consumer.try_borrow_data()?;
    require!(data.len() >= PREFIX_END, RouterError::NotSingleValConsumer);

    let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
    let age = u64::from_le_bytes(data[AGE_OFFSET..POKE_AGE_OFFSET].try_into().unwrap());
    let poke_age = u64::from_le_bytes(data[POKE_AGE_OFFSET..POKE_SLOT_OFFSET].try_into().unwrap());
    let poke_slot = u64::from_le_bytes(data[POKE_SLOT_OFFSET..PREFIX_END].try_into().unwrap());
    drop(data);

    let updated = age != router.age
        || val != router.val
        || poke_age != router.poke_age
        || poke_slot != router.poke_slot;
    if updated {
        router.val = val;
        router.age = age;
        router.poke_age = poke_age;
        router.poke_slot = poke_slot;
        emit!(Pulled {
            wat: router.wat,
            router: router.key(),
            val,
            age,
            poke_age,
            poke_slot,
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

/// A pointer to a consumer, and a copy of its value. A client reads this one
/// account.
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
    /// The copied chain clock of the consumer's poke. Zero means "no value".
    ///
    /// This is the field to measure staleness against: unlike `age`, no signer
    /// chooses it. It is the consumer's poke time, not the time of the `pull`.
    pub poke_age: u64,
    /// The copied slot of the consumer's poke. Zero means "no value".
    pub poke_slot: u64,
    /// The program that owns the active consumer. The default pubkey until
    /// `set_consumer` points this router.
    pub consumer_program: Pubkey,
    /// The active consumer account. The default pubkey until `set_consumer`
    /// points this router; while it is unset, `pull` does nothing.
    pub consumer: Pubkey,
    /// The creator of the PDA.
    pub creator: Pubkey,
    /// The creator's nonce for the PDA.
    pub nonce: u64,
    /// The decimal places of `val`. Always [`Router::DECIMALS`].
    pub decimals: u8,
    /// PDA bump seed.
    pub bump: u8,
    /// The name, for example `ETH/USD`.
    #[max_len(MAX_LEN_NAME)]
    pub name: String,
}

impl Router {
    pub const SEED: &'static [u8] = b"router";
    pub const DECIMALS: u8 = 18;
}

/// The return value of `read`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct UScribeSingleValueData {
    pub val: u128,
    /// When the validators observed `val`.
    pub age: u64,
    /// The chain's clock when the poke landed. Measure staleness against this.
    pub poke_age: u64,
    /// The slot the poke landed in.
    pub poke_slot: u64,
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

    /// Pays the rent. It does not have to be the creator.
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

    /// CHECK: the handler compares it with `router.consumer`, then
    /// `pull_from_consumer` checks its owner.
    pub consumer: UncheckedAccount<'info>,
}

#[derive(Accounts)]
pub struct Read<'info> {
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

/// A router was made. It is unpointed until `init_consumer`.
#[event]
pub struct Created {
    pub wat: [u8; 32],
    pub name: String,
    pub router: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

/// A fresh router was pointed at its first consumer. A repoint is
/// `ConsumerUpdated`.
#[event]
pub struct ConsumerInitialized {
    pub wat: [u8; 32],
    pub router: Pubkey,
    pub consumer_program: Pubkey,
    pub consumer: Pubkey,
}

#[event]
pub struct ConsumerUpdated {
    pub wat: [u8; 32],
    pub router: Pubkey,
    pub consumer_program: Pubkey,
    pub consumer: Pubkey,
}

#[event]
pub struct Pulled {
    pub wat: [u8; 32],
    pub router: Pubkey,
    pub val: u128,
    pub age: u64,
    pub poke_age: u64,
    pub poke_slot: u64,
}

#[error_code]
pub enum RouterError {
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("Caller is not the router owner")]
    NotOwner,
    #[msg("Router holds no value")]
    NoValue,
    #[msg("Account does not hold a single_val payload")]
    NotSingleValConsumer,
    #[msg("The consumer the router points to is not owned by its consumer program")]
    NotConsumerProgram,
    #[msg("Router name is empty or too long")]
    BadName,
    #[msg("Router already points at a consumer. Use set_consumer to repoint")]
    AlreadyPointed,
    #[msg("Caller is not the router's creator")]
    NotCreator,
}

#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::Discriminator;
    use uscribe_single_val_consumer::Consumer;

    #[test]
    fn offsets_match_the_consumer_layout() {
        let consumer = Consumer {
            wat: [7u8; 32],
            val: 3000u128 * 10u128.pow(18),
            age: 1_784_620_000,
            poke_age: 1_784_620_007,
            poke_slot: 123_456_789,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: crate::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 3,
            decimals: 18,
            bump: 255,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://demo".into(),
        };
        let mut data = Consumer::DISCRIMINATOR.to_vec();
        consumer.serialize(&mut data).unwrap();

        assert!(data.len() >= PREFIX_END);
        assert_eq!(data[8..VAL_OFFSET], consumer.wat);
        assert_eq!(
            u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap()),
            consumer.val
        );
        assert_eq!(
            u64::from_le_bytes(data[AGE_OFFSET..POKE_AGE_OFFSET].try_into().unwrap()),
            consumer.age
        );
        assert_eq!(
            u64::from_le_bytes(data[POKE_AGE_OFFSET..POKE_SLOT_OFFSET].try_into().unwrap()),
            consumer.poke_age
        );
        assert_eq!(
            u64::from_le_bytes(data[POKE_SLOT_OFFSET..PREFIX_END].try_into().unwrap()),
            consumer.poke_slot
        );
    }
}
