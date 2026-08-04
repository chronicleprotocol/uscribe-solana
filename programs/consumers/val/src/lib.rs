#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable;
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::set_return_data;

use consumer_interface::PokeArgs;

declare_id!("3nnkzydQABD7cWKiqzT4t1cRJTzJrY2SMyi3Vjjbc73h");

/// # Val Consumer (uScribe consumer) + factory
///
/// Single program shared by all deployed consumers. Factory also shares the same program
/// as the consumer logic.
///
/// Roles:
///     - `owner`      - factory owner, governs creation of new consumers.
///     - `offboarder` - consumer offboarder, governs retirement of consumers.
///
/// After validating a poke the verifier CPIs `poke` on a child, signed as its
/// config PDA; the child checks caller == verifier and wat == expected. All pokes
/// must have monotonically increasing age, and the child stores the latest
/// `(val, age)` and proof URI.
/// Reads are public getters.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
#[program]
pub mod uscribe_val_consumer {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Bootstraps the factory with its owner, binding it to a verifier.
    ///
    /// The verifier is supplied as **accounts, not a hardcoded id**; both keys
    /// are recorded and added to every consumer.
    ///
    /// `owner`: The factory owner, governs creation of new consumers.
    /// `offboarder`: The factory offboarder, governs retirement of consumers.
    pub fn init_factory(
        ctx: Context<InitFactory>,
        owner: Pubkey,
        offboarder: Pubkey
    ) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.count = 0;
        f.owner = owner;
        f.offboarder = offboarder;
        f.verifier_program = ctx.accounts.verifier_program.key();
        f.verifier_config = ctx.accounts.verifier_config.key();
        f.bump = ctx.bumps.factory;
        emit!(OwnerUpdated { old_owner: Pubkey::default(), new_owner: owner });
        emit!(OffboarderUpdated { old_offboarder: Pubkey::default(), new_offboarder: offboarder });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Role Management

    /// Hands the factory to a new owner. Only callable by the owner.
    ///
    /// `new_owner`: The new factory owner.
    pub fn set_owner(ctx: Context<SetOwner>, new_owner: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        emit!(OwnerUpdated { old_owner: f.owner, new_owner });
        f.owner = new_owner;
        Ok(())
    }

    /// Hands the offboard role to a new key. Only callable by the offboarder.
    ///
    /// `new_offboarder`: The new factory offboarder.
    pub fn set_offboarder(ctx: Context<SetOffboarder>, new_offboarder: Pubkey) -> Result<()> {
        let f: &mut Account<'_, Factory> = &mut ctx.accounts.factory;
        emit!(OffboarderUpdated { old_offboarder: f.offboarder, new_offboarder });
        f.offboarder = new_offboarder;
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Consumer Management

    /// Retires a feed: zeroes its `(val, age)` and marks it un-pokable, so a
    /// decommissioned feed serves nothing until re-onboarded. Only callable by
    /// the offboarder.
    pub fn offboard(ctx: Context<Offboard>) -> Result<()> {
        let store = &mut ctx.accounts.store;
        store.val = 0;
        store.age = 0;
        store.proof_uri = String::new();
        store.offboarded = true;
        emit!(Offboarded {
            wat: store.wat,
            store: store.key(),
        });
        Ok(())
    }

    /// Re-onboards an offboarded feed so it can be poked again (its value
    /// stays empty until the next poke).
    /// Only callable by the offboarder.
    pub fn onboard(ctx: Context<Offboard>) -> Result<()> {
        let store = &mut ctx.accounts.store;
        store.offboarded = false;
        emit!(Onboarded {
            wat: store.wat,
            store: store.key(),
        });
        Ok(())
    }

    /// Mints a new child feed named `name` at `["val", index]`, the factory
    /// counter makes many feeds per wat possible. `wat = keccak256(name)``.
    /// Only callable by the factory owner.
    ///
    /// `name`: The human-readable feed name, max 128 bytes. The
    ///         `wat` is derived as `keccak256(name)`.
    pub fn create(ctx: Context<Create>, name: String) -> Result<()> {
        require!(!name.is_empty() && name.len() <= MAX_NAME, ValError::BadName);
        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let verifier_program = ctx.accounts.factory.verifier_program;
        let verifier_config = ctx.accounts.factory.verifier_config;
        let index = ctx.accounts.factory.count;

        // Increment the factory counter for the next child.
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
            name,
            decimals: ValStore::DECIMALS,
            verifier_program,
            verifier_config,
            child,
            index,
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Poke

    /// Handles a verified poke forwarded by the verifier. The signed `payload`
    /// is uScribe's `abi.encode(PokeData { uint48 age, uint128 val })`; two
    /// left-padded 32-byte words. `val` is stored as-is (an 18-decimal
    /// `u128`, [`ValStore::DECIMALS`]); `age` must be strictly increasing.
    ///
    /// `args`: The poke arguments, including the `wat`, `payload`, and `proof_uri`.
    pub fn poke(ctx: Context<Poke>, args: PokeArgs) -> Result<()> {
        // Borsh encodes a struct as its fields back-to-back, so taking the
        // shared `PokeArgs` is byte-identical to separate arguments.
        let PokeArgs { wat, payload, proof_uri } = args;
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

        // Require the verifier PDA that signed the poke.
        require_keys_eq!(ctx.accounts.verifier.key(), store.verifier_config, ValError::NotVerifier);
        // Require the feed is not offboarded, the wat matches, and the age is strictly increasing.
        require!(!store.offboarded, ValError::FeedOffboarded);
        require!(store.wat == wat, ValError::WrongWat);
        require!(age > store.age, ValError::StaleMessage);

        // Update the store with the new value and age, and emit an event.
        store.age = age;
        store.val = val;
        store.proof_uri = proof_uri.clone();
        emit!(Poked { wat, age, proof_uri });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Read Interface

    /// `wat()` - the feed identifier (`keccak256(name)`).
    pub fn wat(ctx: Context<Read>) -> Result<()> {
        set_return_data(&ctx.accounts.store.wat);
        Ok(())
    }

    /// `name()` - the human-readable feed name.
    pub fn name(ctx: Context<Read>) -> Result<()> {
        set_return_data(&ctx.accounts.store.name.try_to_vec()?);
        Ok(())
    }

    /// `readWithAge()`  the latest `(value, age)`; errors if the feed has no
    /// value yet.
    pub fn read_with_age(ctx: Context<Read>) -> Result<()> {
        let s = &ctx.accounts.store;
        require!(s.age != 0, ValError::NoValue);
        set_return_data(&(ValueAge { val: s.val, age: s.age }).try_to_vec()?);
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
    /// Create consumers (`create`).
    pub owner: Pubkey,
    /// May retire feeds (`offboard`,`onboard`).
    pub offboarder: Pubkey,
    /// The verifier **program** this factory is bound to.
    pub verifier_program: Pubkey,
    /// The verifier's global **config PDA**; the signer of `poke` CPIs.
    pub verifier_config: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// Max feed-name length; like uScribe, `wat = keccak256(name)`.
pub const MAX_NAME: usize = 128;
/// Max stored proof-URI length.
pub const MAX_PROOF_URI: usize = 256;

/// A child feed; PDA at `["val", index]`
///
/// NOTE: The first three fields are the **val/age ABI**: any val/age-style
/// store starts with `wat ++ val ++ age` after its discriminator, so
/// direct (zero-CPI) readers parse fixed offsets across data-model
/// migrations, see `sdk/val-reader`.
#[account]
#[derive(InitSpace)]
pub struct ValStore {
    pub wat: [u8; 32],
    pub val: u128,
    pub age: u64,

    /// Stamped from the factory: the verifier **program** this feed trusts.
    pub verifier_program: Pubkey,
    /// Stamped from the factory: the verifier **config PDA** allowed to `poke`.
    pub verifier_config: Pubkey,
    pub index: u64,
    pub bump: u8,
    /// The value's decimal places; always [`Self::DECIMALS`].
    pub decimals: u8,
    /// Set by `offboard` (cleared by `onboard`): while true, pokes are rejected.
    pub offboarded: bool,
    #[max_len(MAX_NAME)]
    pub name: String,
    /// The proof URI of the latest poke (eg ipfs://…), part of the message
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

    /// The verifier program to bind this factory to.
    /// CHECK: constrained `executable`; further pinned by owning `verifier_config`
    /// and by having a `ProgramData` at the expected address below.
    #[account(executable)]
    pub verifier_program: UncheckedAccount<'info>,
    /// The verifier's global config PDA (the `poke` CPI signer).`**.
    /// CHECK: validated by the `owner` constraint.
    #[account(owner = verifier_program.key())]
    pub verifier_config: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority, only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ ValError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeValConsumer>,
    // CHECK: constrained to have the payer as its upgrade authority.
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ ValError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    /// The verifier program's ProgramData, constrains this consumer to share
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
    /// The consumer PDA, seeded by the the factory counter.
    #[account(
        init,
        payer = authority,
        space = 8 + ValStore::INIT_SPACE,
        seeds = [ValStore::SEED, &factory.count.to_le_bytes()],
        bump
    )]
    pub child: Account<'info, ValStore>,
    /// The factory owner (pays the child's rent).
    /// CHECK: constrained to be the factory's owner.
    #[account(mut, constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetOwner<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// CHECK: constrained to be the factory's owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
pub struct SetOffboarder<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// CHECK: constrained to be the factory's offboarder.
    #[account(constraint = authority.key() == factory.offboarder @ ValError::NotOffboarder)]
    pub authority: Signer<'info>,
}

/// `offboard`/`onboard`: retire or revive a feed. Gated on the factory's
/// offboarder.
#[derive(Accounts)]
pub struct Offboard<'info> {
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// Self-validates as the canonical factory PDA for its own `index`.
    #[account(mut, seeds = [ValStore::SEED, &store.index.to_le_bytes()], bump = store.bump)]
    pub store: Account<'info, ValStore>,
    /// CHECK: constrained to be the factory's offboarder.
    #[account(constraint = authority.key() == factory.offboarder @ ValError::NotOffboarder)]
    pub authority: Signer<'info>,
}

/// Interface context for the verifier's `poke` CPI. Account order (fixed by
/// the CPI): 0 = verifier authority (signer), 1 = the child store.
#[derive(Accounts)]
pub struct Poke<'info> {
    /// The caller; must equal the child's stored `verifier_config` and have signed.
    pub verifier: Signer<'info>,
    /// Self-validates as the canonical factory PDA for its own `index`,
    /// so only genuine factory-minted feeds can be poked.
    #[account(mut, seeds = [ValStore::SEED, &store.index.to_le_bytes()], bump = store.bump)]
    pub store: Account<'info, ValStore>,
}

/// The public readers: any store account that self-validates as the canonical
/// factory PDA for its own `index`.
#[derive(Accounts)]
pub struct Read<'info> {
    #[account(seeds = [ValStore::SEED, &store.index.to_le_bytes()], bump = store.bump)]
    pub store: Account<'info, ValStore>,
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
pub struct Poked {
    pub wat: [u8; 32],
    pub age: u64,
    pub proof_uri: String,
}

#[event]
pub struct OwnerUpdated {
    pub old_owner: Pubkey,
    pub new_owner: Pubkey,
}

#[event]
pub struct OffboarderUpdated {
    pub old_offboarder: Pubkey,
    pub new_offboarder: Pubkey,
}

#[event]
pub struct Offboarded {
    pub wat: [u8; 32],
    pub store: Pubkey,
}

#[event]
pub struct Onboarded {
    pub wat: [u8; 32],
    pub store: Pubkey,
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
    #[msg("Proof URI exceeds the maximum length")]
    ProofUriTooLong,
    #[msg("Caller is not the factory owner")]
    NotOwner,
    #[msg("Caller is not the offboarder")]
    NotOffboarder,
    #[msg("Feed is offboarded; onboard it before poking")]
    FeedOffboarded,
}
