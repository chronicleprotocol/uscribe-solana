//! The router for Chronicle uScribe single_val oracles.
//!
//! See [`uscribe_single_val_router`] for the program itself.

use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::program::set_return_data;

declare_id!("Fp6eJ9m1rNBAH73Y5G1YL8RjPNcZfPqgHNkM6wTkeSai");

/// The largest acceptable router name, in bytes.
pub const MAX_LEN_NAME: usize = 128;

// The uScribe single_val ABI.
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
const POKE_AGE_OFFSET: usize = 64;
const POKE_SLOT_OFFSET: usize = 72;
const PREFIX_END: usize = 80;

/// # single_val Router
///
/// Router implementation for single_val payloads.
///
/// The router is linked to a consumer it pulls from, and holds a copy of that
/// consumer's value. Readers only need the router's account to integrate uScribe
/// oracles.
///
/// Note that a router does not have to hold the same `wat` as the consumer it
/// pulls from.
///
/// ## Roles
///
/// - `authority` - links a live router to another consumer.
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
    /// Fails if:
    /// * The factory exists already
    ///
    /// Only callable by the program upgrade authority.
    pub fn init_factory(ctx: Context<InitFactory>, authority: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.authority = authority;
        f.bump = ctx.bumps.factory;
        emit!(AuthorityUpdated {
            old_authority: Pubkey::default(),
            new_authority: authority
        });
        Ok(())
    }

    //--------------------------------------------------------------------------
    // Role Management

    /// Gives the authority role to `new_authority`.
    ///
    /// Only callable by the authority.
    pub fn set_authority(ctx: Context<SetAuthority>, new_authority: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        if f.authority == new_authority {
            return Ok(());
        }

        emit!(AuthorityUpdated {
            old_authority: f.authority,
            new_authority
        });
        f.authority = new_authority;
        Ok(())
    }

    //--------------------------------------------------------------------------
    // Router Management

    /// Makes a router at `["router", creator, nonce]`. A creator can make many
    /// routers for the same `wat`.
    ///
    /// The router starts linked to no consumer, and `pull` does nothing until
    /// `init_router` links router to its first consumer.
    ///
    /// Fails if:
    /// * The name is empty
    /// * The name runs over [`MAX_LEN_NAME`] bytes
    /// * The `(creator, nonce)` pair has a router already
    ///
    /// Arguments:
    /// * `name` - The router's name. 128 bytes at most
    /// * `nonce` - The creator's salt
    ///
    /// Permissionless, but the creator must sign. The seeds hold the creator.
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

    /// Links a fresh router to a consumer and pulls from it.
    ///
    /// Fails if:
    /// * The router is linked already
    /// * `consumer_program` is not executable
    /// * `consumer_program` does not own `consumer`
    /// * `pull_from_consumer` refuses
    ///
    /// Only callable by the router's creator, and only once.
    pub fn init_router(ctx: Context<InitRouter>) -> Result<()> {
        let router = &mut ctx.accounts.router;
        require!(
            router.consumer == Pubkey::default(),
            RouterError::AlreadyInitialized
        );

        router.consumer_program = ctx.accounts.consumer_program.key();
        router.consumer = ctx.accounts.consumer.key();
        emit!(RouterInitialized {
            wat: router.wat,
            router: router.key(),
            consumer_program: router.consumer_program,
            consumer: router.consumer,
        });

        pull_from_consumer(router, &ctx.accounts.consumer)
    }

    /// Links a live router to another consumer and pulls from it.
    ///
    /// Fails if:
    /// * `consumer_program` is not executable
    /// * `consumer_program` does not own `consumer`
    /// * `pull_from_consumer` refuses
    ///
    /// Only callable by the authority.
    pub fn set_consumer(ctx: Context<SetConsumer>) -> Result<()> {
        let (consumer_program, consumer) = (
            ctx.accounts.consumer_program.key(),
            ctx.accounts.consumer.key(),
        );
        let router = &mut ctx.accounts.router;
        if router.consumer == consumer && router.consumer_program == consumer_program {
            return Ok(());
        }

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

    /// Copies the consumer's value into the router, if the account given is
    /// the consumer it is linked to.
    ///
    /// The router reads the consumer account. The single_val ABI puts the
    /// value and its timestamps at known offsets, so no CPI is necessary.
    ///
    /// It does nothing, rather than failing, while the router is linked to
    /// nothing, or the account given is not what it is linked to.
    ///
    /// Fails if:
    /// * `pull_from_consumer` refuses
    ///
    /// An event occurs only when the data changes.
    ///
    /// Callable by anyone.
    pub fn pull(ctx: Context<Pull>) -> Result<()> {
        let consumer = &ctx.accounts.consumer;
        let router = &mut ctx.accounts.router;

        // This check must come first. The default pubkey is the system
        // program's address, so without it a caller could pass that account
        // and reach the comparison below.
        if router.consumer == Pubkey::default() {
            return Ok(());
        }

        // This must not fail, so that a consumer can call `pull` on a router
        // that is not linked to it yet.
        if consumer.key() != router.consumer {
            return Ok(());
        }

        pull_from_consumer(router, consumer)
    }

    //--------------------------------------------------------------------------
    // Read Interface

    /// Returns the router's data as return data, for a caller that prefers a
    /// CPI to parsing the account.
    ///
    /// Fails if:
    /// * The router holds no value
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

/// Pulls `consumer`'s value into `router`.
///
/// Fails if:
/// * `router.consumer_program` does not own the account
/// * The account is too short for the single_val prefix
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

/// The one factory, at the PDA `[b"factory"]`. It holds the authority role.
#[account]
#[derive(InitSpace)]
pub struct Factory {
    /// Links a live router to another consumer, and hands the role on.
    pub authority: Pubkey,
    /// PDA bump seed.
    pub bump: u8,
}

impl Factory {
    /// The only seed of the factory PDA, which makes it a singleton.
    pub const SEED: &'static [u8] = b"factory";

    /// The factory PDA and its bump.
    pub fn find_pda() -> (Pubkey, u8) {
        Pubkey::find_program_address(&[Self::SEED], &crate::ID)
    }
}

/// A link to a consumer, and a copy of its value. A client reads this one
/// account.
#[account]
#[derive(InitSpace)]
pub struct Router {
    /// The consumer identifier derived from `keccak256(name)`.
    pub wat: [u8; 32],
    /// The copied value, [`Router::DECIMALS`] fixed point. Zero until the
    /// first `pull`.
    pub val: u128,
    /// The copied timestamp, signed by the validators. Zero means "no value".
    pub age: u64,
    /// The copied chain clock of the consumer's poke. Zero means "no value".
    pub poke_age: u64,
    /// The copied slot of the consumer's poke. Zero means "no value".
    pub poke_slot: u64,
    /// The program that owns the linked consumer. The default pubkey until
    /// the router is linked.
    pub consumer_program: Pubkey,
    /// The linked consumer account. The default pubkey until the router is
    /// linked. Until then, `pull` does nothing.
    pub consumer: Pubkey,
    /// The creator of the PDA.
    pub creator: Pubkey,
    /// The creator's nonce for the PDA.
    pub nonce: u64,
    /// The decimal precision of `val`. Always [`Router::DECIMALS`].
    pub decimals: u8,
    /// PDA bump seed.
    pub bump: u8,
    /// The name, for example `ETH/USD`.
    #[max_len(MAX_LEN_NAME)]
    pub name: String,
}

impl Router {
    /// The first seed of a router PDA. The creator and the nonce follow.
    pub const SEED: &'static [u8] = b"router";

    /// The router PDA of `(creator, nonce)` and its bump.
    pub fn find_pda(creator: &Pubkey, nonce: u64) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[Self::SEED, creator.as_ref(), &nonce.to_le_bytes()],
            &crate::ID,
        )
    }
    /// The decimal precision every router's `val` carries.
    pub const DECIMALS: u8 = 18;
}

/// The return value of `read`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct UScribeSingleValueData {
    /// The value, in [`Router::DECIMALS`] precision.
    pub val: u128,
    /// When the validators signed `val`.
    pub age: u64,
    /// The chain's clock when the poke landed.
    pub poke_age: u64,
    /// The slot the poke landed in.
    pub poke_slot: u64,
}

//------------------------------------------------------------------------------
// Accounts

/// Starts the factory singleton.
#[derive(Accounts)]
pub struct InitFactory<'info> {
    /// The factory this call makes.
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
    /// This program, whose upgrade authority the constraint reads.
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ RouterError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeSingleValRouter>,
    /// Holds the upgrade authority the constraint compares.
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ RouterError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    /// Funds the new account.
    pub system_program: Program<'info, System>,
}

/// Hands the authority role on.
#[derive(Accounts)]
pub struct SetAuthority<'info> {
    /// The factory this call changes.
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// Must be the current authority.
    #[account(constraint = authority.key() == factory.authority @ RouterError::NotAuthority)]
    pub authority: Signer<'info>,
}

/// Makes a router in the creator's address space.
#[derive(Accounts)]
#[instruction(name: String, nonce: u64)]
pub struct Create<'info> {
    /// Proves the factory is started. The router takes no state from it.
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
    /// Funds the new account.
    pub system_program: Program<'info, System>,
}

/// The first link, made by the router's creator.
#[derive(Accounts)]
pub struct InitRouter<'info> {
    /// The router this call gives a consumer.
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

/// A later consumer, set by the authority.
#[derive(Accounts)]
pub struct SetConsumer<'info> {
    /// Holds the authority the signer is compared against.
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// The router this call changes.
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

    /// CHECK: constrained to be the factory's authority.
    #[account(constraint = authority.key() == factory.authority @ RouterError::NotAuthority)]
    pub authority: Signer<'info>,
}

/// Copies a consumer's value into the router that names it.
#[derive(Accounts)]
pub struct Pull<'info> {
    /// The router to update.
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

/// Returns a router's data as return data.
#[derive(Accounts)]
pub struct Read<'info> {
    /// The router to read.
    #[account(
        seeds = [Router::SEED, router.creator.as_ref(), &router.nonce.to_le_bytes()],
        bump = router.bump
    )]
    pub router: Account<'info, Router>,
}

//------------------------------------------------------------------------------
// Events & Errors

/// The factory's authority changed.
#[event]
pub struct AuthorityUpdated {
    /// The authority before this call.
    pub old_authority: Pubkey,
    /// The authority after this call.
    pub new_authority: Pubkey,
}

/// A router was created.
#[event]
pub struct Created {
    /// The router's identifier.
    pub wat: [u8; 32],
    /// The router's name.
    pub name: String,
    /// The router account.
    pub router: Pubkey,
    /// The key that made the router. It is a PDA seed.
    pub creator: Pubkey,
    /// The creator's salt. It is a PDA seed.
    pub nonce: u64,
}

/// A router's consumer was set.
#[event]
pub struct RouterInitialized {
    /// The router's identifier.
    pub wat: [u8; 32],
    /// The router account.
    pub router: Pubkey,
    /// The program that owns the consumer.
    pub consumer_program: Pubkey,
    /// The consumer the router pulls from.
    pub consumer: Pubkey,
}

/// A live router's consumer was changed.
#[event]
pub struct ConsumerUpdated {
    /// The router's identifier.
    pub wat: [u8; 32],
    /// The router account.
    pub router: Pubkey,
    /// The program that owns the consumer.
    pub consumer_program: Pubkey,
    /// The consumer the router pulls from.
    pub consumer: Pubkey,
}

/// A router copied its consumer's value. It is raised only when the data
/// changes, so a pull that finds nothing new is silent.
#[event]
pub struct Pulled {
    /// The router's identifier.
    pub wat: [u8; 32],
    /// The router account.
    pub router: Pubkey,
    /// The value copied.
    pub val: u128,
    /// When the validators signed the value.
    pub age: u64,
    /// The chain's clock when the poke landed.
    pub poke_age: u64,
    /// The slot the poke landed in.
    pub poke_slot: u64,
}

/// Why an instruction failed.
#[error_code]
pub enum RouterError {
    /// The signer is not this program's upgrade authority.
    #[msg("not upgrade authority")]
    NotUpgradeAuthority,
    /// The signer is not the factory's authority.
    #[msg("not authority")]
    NotAuthority,
    /// The router holds no value yet.
    #[msg("no value")]
    NoValue,
    /// The account is too short for the single_val prefix.
    #[msg("not a single_val consumer")]
    NotSingleValConsumer,
    /// The router's consumer program does not own the account.
    #[msg("wrong consumer program")]
    NotConsumerProgram,
    /// The name is empty, or over [`MAX_LEN_NAME`] bytes.
    #[msg("bad name")]
    BadName,
    /// The router has a consumer already.
    #[msg("already linked")]
    AlreadyInitialized,
    /// The signer is not the router's creator.
    #[msg("not creator")]
    NotCreator,
}

#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::Discriminator;
    use proptest::prelude::*;
    use uscribe_single_val_consumer::Consumer;

    #[track_caller]
    fn assert_err<T: std::fmt::Debug>(res: Result<T>, expected: &str) {
        match res {
            Ok(v) => panic!("expected {expected}, got Ok({v:?})"),
            Err(err) => {
                let s = format!("{err:?}");
                assert!(s.contains(expected), "expected {expected}, got {s}");
            }
        }
    }

    /// A consumer account as its program writes it.
    fn consumer_bytes(val: u128, age: u64, poke_age: u64, poke_slot: u64) -> Vec<u8> {
        let consumer = Consumer {
            wat: [7u8; 32],
            val,
            age,
            poke_age,
            poke_slot,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: crate::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 3,
            decimals: Consumer::DECIMALS,
            bump: 255,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://demo".into(),
        };
        let mut data = Consumer::DISCRIMINATOR.to_vec();
        consumer.serialize(&mut data).unwrap();
        data
    }

    /// A router that pulls from `consumer_program` and holds no value.
    fn unpulled_router(consumer_program: Pubkey) -> Router {
        Router {
            wat: [7u8; 32],
            val: 0,
            age: 0,
            poke_age: 0,
            poke_slot: 0,
            consumer_program,
            consumer: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 11,
            decimals: Router::DECIMALS,
            bump: 254,
            name: "ETH/USD".into(),
        }
    }

    /// Runs `f` over a router account and a consumer account built from bytes.
    ///
    /// Both borrow their buffers, so neither can outlive the call that makes
    /// them. Hence the closure.
    fn with_accounts<R>(
        router: &Router,
        consumer_data: &mut [u8],
        consumer_owner: &Pubkey,
        f: impl FnOnce(&mut Account<Router>, &AccountInfo) -> R,
    ) -> R {
        let mut router_data = Router::DISCRIMINATOR.to_vec();
        router.serialize(&mut router_data).unwrap();
        router_data.resize(8 + Router::INIT_SPACE, 0);

        let router_key = Pubkey::new_unique();
        let mut router_lamports = 1u64;
        let program = crate::ID;
        let router_info = AccountInfo::new(
            &router_key,
            false,
            true,
            &mut router_lamports,
            &mut router_data,
            &program,
            false,
        );
        let mut router_account: Account<Router> = Account::try_from(&router_info).unwrap();

        let consumer_key = Pubkey::new_unique();
        let mut consumer_lamports = 1u64;
        let consumer_info = AccountInfo::new(
            &consumer_key,
            false,
            false,
            &mut consumer_lamports,
            consumer_data,
            consumer_owner,
            false,
        );
        f(&mut router_account, &consumer_info)
    }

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

    //--------------------------------------------------------------------------
    // pull_from_consumer

    #[test]
    fn pull_from_consumer_copies_every_field() {
        let program = Pubkey::new_unique();
        let router = unpulled_router(program);
        let mut data = consumer_bytes(
            3000 * 10u128.pow(18),
            1_784_620_000,
            1_784_620_007,
            371_000_000,
        );

        with_accounts(&router, &mut data, &program, |r, info| {
            pull_from_consumer(r, info).unwrap();
            assert_eq!(r.val, 3000 * 10u128.pow(18));
            assert_eq!(r.age, 1_784_620_000);
            assert_eq!(r.poke_age, 1_784_620_007);
            assert_eq!(r.poke_slot, 371_000_000);
        });
    }

    #[test]
    fn pull_from_consumer_fails_if_consumer_program_does_not_own_account() {
        let router = unpulled_router(Pubkey::new_unique());
        let mut data = consumer_bytes(1, 1, 1, 1);
        let other = Pubkey::new_unique();

        with_accounts(&router, &mut data, &other, |r, info| {
            assert_err(pull_from_consumer(r, info), "NotConsumerProgram");
            assert_eq!(r.age, 0, "the failed call wrote nothing");
        });
    }

    #[test]
    fn pull_from_consumer_fails_if_account_is_shorter_than_prefix() {
        let program = Pubkey::new_unique();
        let router = unpulled_router(program);
        let mut data = consumer_bytes(1, 1, 1, 1);
        data.truncate(PREFIX_END - 1);

        with_accounts(&router, &mut data, &program, |r, info| {
            assert_err(pull_from_consumer(r, info), "NotSingleValConsumer");
            assert_eq!(r.age, 0, "the failed call wrote nothing");
        });
    }

    //--------------------------------------------------------------------------
    // Pins

    #[test]
    fn pull_discriminator_matches_the_consumer() {
        assert_eq!(
            crate::instruction::Pull::DISCRIMINATOR,
            uscribe_single_val_consumer::PULL_DISCRIMINATOR
        );
    }

    #[test]
    fn decimals_match_the_consumer() {
        assert_eq!(Router::DECIMALS, Consumer::DECIMALS);
    }

    /// Anchor numbers a user error enum from 6000, in declaration order, so a
    /// new variant must not move one that exists.
    #[test]
    fn error_codes() {
        for (err, code) in [
            (RouterError::NotUpgradeAuthority, 6000),
            (RouterError::NotAuthority, 6001),
            (RouterError::NoValue, 6002),
            (RouterError::NotSingleValConsumer, 6003),
            (RouterError::NotConsumerProgram, 6004),
            (RouterError::BadName, 6005),
            (RouterError::AlreadyInitialized, 6006),
            (RouterError::NotCreator, 6007),
        ] {
            assert_eq!(u32::from(err), code, "{err:?}");
        }
    }

    //--------------------------------------------------------------------------
    // Properties

    proptest! {
        #[test]
        fn prop_pull_from_consumer_round_trips(
            val: u128, age: u64, poke_age: u64, poke_slot: u64,
        ) {
            let program = Pubkey::new_unique();
            let router = unpulled_router(program);
            let mut data = consumer_bytes(val, age, poke_age, poke_slot);

            with_accounts(&router, &mut data, &program, |r, info| {
                pull_from_consumer(r, info).unwrap();
                prop_assert_eq!(r.val, val);
                prop_assert_eq!(r.age, age);
                prop_assert_eq!(r.poke_age, poke_age);
                prop_assert_eq!(r.poke_slot, poke_slot);
                Ok(())
            })?;
        }
    }
}
