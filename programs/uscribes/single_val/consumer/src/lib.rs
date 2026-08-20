#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use anchor_lang::AccountsExit;
use solana_sdk_ids::bpf_loader_upgradeable;
use solana_program::keccak;
use solana_program::program::set_return_data;

use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::program::invoke;
use consumer_interface::PokeArgs;

declare_id!("3nnkzydQABD7cWKiqzT4t1cRJTzJrY2SMyi3Vjjbc73h");

/// Anchor discriminator of the router's `pull()` instruction:
/// `sha256("global:pull")[..8]`. A test pins it against the router crate.
pub const PULL_DISCRIMINATOR: [u8; 8] = [78, 119, 161, 115, 9, 167, 75, 125];

/// Trigger a pull in the router from the router's configured consumer. 
/// Note that this may not be the same consumer that triggered the pull.
fn cpi_pull<'info>(
    router_program: &AccountInfo<'info>,
    router: &AccountInfo<'info>,
    consumer: &AccountInfo<'info>,
) -> Result<()> {
    let ix = Instruction {
        program_id: *router_program.key,
        accounts: vec![
            AccountMeta::new(*router.key, false),
            AccountMeta::new_readonly(*consumer.key, false),
        ],
        data: PULL_DISCRIMINATOR.to_vec(),
    };
    invoke(&ix, &[router.clone(), consumer.clone(), router_program.clone()]).map_err(Into::into)
}

/// # Val Consumer (uScribe consumer) + factory
///
/// Single program shared by all deployed consumers. Factory also shares the same program
/// as the consumer logic.
///
/// Roles:
///     - `owner` - governs the factory: retires and revives consumers, and
///                 hands the role on.
///
/// After validating a poke the verifier CPIs `poke` on a child, signed as its
/// config PDA; the child checks caller == verifier and wat == expected. All pokes
/// must have monotonically increasing age, and the child consumers the latest
/// `(val, age)` and proof URI.
/// Reads are public getters.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
#[program]
pub mod uscribe_single_val_consumer {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Bootstraps the factory with its owner, binding it to a verifier.
    ///
    /// The verifier is supplied as **accounts, not a hardcoded id**; both keys
    /// are recorded and added to every consumer.
    ///
    /// `owner`: Governs offboarding functionality.
    pub fn init_factory(ctx: Context<InitFactory>, owner: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.owner = owner;
        f.verifier_program = ctx.accounts.verifier_program.key();
        f.verifier_config = ctx.accounts.verifier_config.key();
        f.router_program = ctx.accounts.router_program.key();
        f.bump = ctx.bumps.factory;
        emit!(OwnerUpdated { old_owner: Pubkey::default(), new_owner: owner });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Role Management

    /// Hands the factory to a new owner. 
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
    // Consumer Management

    /// Retires a consumer. The value becomes zero and pokes stop. 
    /// Only callable by the owner.
    ///
    /// The router must mirror offboarded state so pull is called in the router.
    pub fn offboard(ctx: Context<Offboard>) -> Result<()> {
        let consumer = &mut ctx.accounts.consumer;
        consumer.val = 0;
        consumer.proof_uri = String::new();
        consumer.offboarded = true;
        emit!(Offboarded { wat: consumer.wat, consumer: consumer.key() });

        match (&ctx.accounts.router_program, &ctx.accounts.router) {
            (Some(router_program), Some(router)) => {
                // Anchor writes an `Account` back only after the handler
                // returns. The router reads this account during the CPI.
                // Thus the new data must go to the account first.
                ctx.accounts.consumer.exit(&crate::ID)?;
                cpi_pull(router_program, router, &ctx.accounts.consumer.to_account_info())?;
            }
            // A consumer with a router must give the two accounts. If it
            // does not, the router keeps the old value and a reader cannot
            // see the retirement.
            _ => require!(consumer.router == Pubkey::default(), ValError::RouterMissing),
        }
        Ok(())
    }

    /// Re-enables poking on an offboarded consumer. The value remains 0 until the 
    /// next poke.
    /// Only callable by the owner.
    pub fn onboard(ctx: Context<Onboard>) -> Result<()> {
        let consumer = &mut ctx.accounts.consumer;
        consumer.offboarded = false;
        emit!(Onboarded { wat: consumer.wat, consumer: consumer.key() });
        Ok(())
    }

    /// Mints a new consumer named `name` at `["val", creator, nonce]`.
    /// `wat = keccak256(name)`.
    ///
    /// Permissionless, but seeded on the **creator**, who must sign. 
    /// Also seeded on a creator provided nonce.
    ///
    /// `name`:  The human-readable consumer name, max 128 bytes.
    /// `nonce`: The creator's salt, distinguishing their consumers.
    pub fn create(ctx: Context<Create>, name: String, nonce: u64) -> Result<()> {
        require!(!name.is_empty() && name.len() <= MAX_NAME, ValError::BadName);
        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let verifier_program = ctx.accounts.factory.verifier_program;
        let verifier_config = ctx.accounts.factory.verifier_config;
        let router_program = ctx.accounts.factory.router_program;
        let creator = ctx.accounts.creator.key();

        let child = &mut ctx.accounts.child;
        child.wat = wat;
        child.name = name.clone();
        child.verifier_program = verifier_program;
        child.verifier_config = verifier_config;
        child.router_program = router_program;
        child.creator = creator;
        child.nonce = nonce;
        child.bump = ctx.bumps.child;
        child.decimals = Consumer::DECIMALS;
        child.proof_uri = String::new();
        let child = ctx.accounts.child.key();

        emit!(Created {
            wat,
            name,
            decimals: Consumer::DECIMALS,
            verifier_program,
            verifier_config,
            child,
            creator,
            nonce,
        });
        Ok(())
    }

    /// Pins the router this consumer refreshes on every poke.
    /// 
    /// Not included in `create` to prevent having to pre-compute addresses. 
    /// This is due to the router also pointing to the consumer.
    /// Can only be called once, and only by the consumer's creator.
    pub fn init_router(ctx: Context<InitRouter>) -> Result<()> {
        let router = &ctx.accounts.router;
        let consumer = &mut ctx.accounts.consumer;
        require!(consumer.router == Pubkey::default(), ValError::AlreadyBound);
        require_keys_eq!(*router.owner, consumer.router_program, ValError::NotRouter);
        consumer.router = router.key();
        emit!(RouterInitialized { wat: consumer.wat, consumer: consumer.key(), router: router.key() });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Poke

    /// Handles a verified poke forwarded by the verifier. The signed `payload`
    /// is uScribe's `abi.encode(PokeData { uint48 age, uint128 val })`; two
    /// left-padded 32-byte words. `val` is stored as-is (an 18-decimal
    /// `u128`, [`Consumer::DECIMALS`]); `age` must be strictly increasing.
    ///
    /// `args`: The poke arguments, including the `wat`, `payload`, and `proof_uri`.
    pub fn poke<'info>(ctx: Context<'info, Poke<'info>>, args: PokeArgs) -> Result<()> {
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

        let consumer = &mut ctx.accounts.consumer;

        // Require the verifier PDA that signed the poke.
        require_keys_eq!(ctx.accounts.verifier.key(), consumer.verifier_config, ValError::NotVerifier);
        // Require the consumer is not offboarded, the wat matches, and the age is strictly increasing.
        require!(!consumer.offboarded, ValError::FeedOffboarded);
        require!(consumer.wat == wat, ValError::WrongWat);
        require!(age > consumer.age, ValError::StaleMessage);

        // Update the consumer with the new value and age, and emit an event.
        consumer.age = age;
        consumer.val = val;
        consumer.proof_uri = proof_uri.clone();
        let (router_program, bound_router) = (consumer.router_program, consumer.router);
        emit!(Poked { wat, age, proof_uri });

        // Tell the router to pull the new value. A reader then needs only the
        // router account.
        if bound_router != Pubkey::default() {
            // Solana needs the name of each account before execution. Thus
            // the poker gives the router program and the router account as
            // trailing accounts. The poker does not choose them. Both must
            // agree with what `init_router` set.
            let [given_program, router, ..] = ctx.remaining_accounts else {
                return err!(ValError::RouterMissing);
            };
            require_keys_eq!(given_program.key(), router_program, ValError::NotRouter);
            require_keys_eq!(router.key(), bound_router, ValError::WrongRouter);

            // Anchor writes an `Account` back only after the handler returns.
            // The router reads this account during the CPI. Thus the new data
            // must go to the account first.
            ctx.accounts.consumer.exit(&crate::ID)?;
            cpi_pull(given_program, router, &ctx.accounts.consumer.to_account_info())?;
        }
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Read Interface

    /// `wat()` - the consumer identifier (`keccak256(name)`).
    pub fn wat(ctx: Context<Read>) -> Result<()> {
        set_return_data(&ctx.accounts.consumer.wat);
        Ok(())
    }

    /// `name()` - the human-readable consumer name.
    pub fn name(ctx: Context<Read>) -> Result<()> {
        let mut buf = Vec::new();
        ctx.accounts.consumer.name.serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }

    /// `readWithAge()`  the latest `(value, age)`; errors if the consumer has no
    /// value yet.
    pub fn read_with_age(ctx: Context<Read>) -> Result<()> {
        let s = &ctx.accounts.consumer;
        require!(s.age != 0, ValError::NoValue);
        let mut buf = Vec::new();
        ValueAge { val: s.val, age: s.age }.serialize(&mut buf)?;
        set_return_data(&buf);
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
    /// Governs retirement, and is the fallback authority for `bind_router`.
    pub owner: Pubkey,
    /// May retire consumers (`offboard`,`onboard`).
    /// The verifier **program** this factory is bound to.
    pub verifier_program: Pubkey,
    /// The verifier's global **config PDA**; the signer of `poke` CPIs.
    pub verifier_config: Pubkey,
    /// The router **program**.
    pub router_program: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// Max consumer-name length; like uScribe, `wat = keccak256(name)`.
pub const MAX_NAME: usize = 128;
/// Max stored proof-URI length.
pub const MAX_PROOF_URI: usize = 256;

/// A consumer; PDA at `["val", index]`
///
/// NOTE: The first three fields are the **val/age ABI**: any val/age-style
/// consumer starts with `wat ++ val ++ age` after its discriminator, so
/// direct (zero-CPI) readers parse fixed offsets across data-model
/// migrations, see `sdk/val-reader`.
#[account]
#[derive(InitSpace)]
pub struct Consumer {
    pub wat: [u8; 32],
    pub val: u128,
    pub age: u64,

    /// Stamped from the factory: the verifier **program** this consumer trusts.
    pub verifier_program: Pubkey,
    /// Stamped from the factory: the verifier **config PDA** allowed to `poke`.
    pub verifier_config: Pubkey,
    /// Stamped from the factory: the router **program** this consumer pushes its
    /// value into after a poke.
    pub router_program: Pubkey,
    /// Set by `bind_router` once the router exists. On a poke or offboarding event,
    /// the consumer will call "pull" on this router if set.
    pub router: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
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

impl Consumer {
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

    /// The router program children push their value into. Bound here rather
    /// than per-consumer so a permissionless `create` cannot point a consumer at a
    /// router of the caller's choosing.
    /// CHECK: constrained `executable`; only ever used as a CPI target, and
    /// every push is a no-op unless the router it is given points back.
    #[account(executable)]
    pub router_program: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority, only the deployer bootstraps.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ ValError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeSingleValConsumer>,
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
#[instruction(name: String, nonce: u64)]
pub struct Create<'info> {
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// The consumer PDA, in the creator's own address space.
    #[account(
        init,
        payer = payer,
        space = 8 + Consumer::INIT_SPACE,
        seeds = [Consumer::SEED, creator.key().as_ref(), &nonce.to_le_bytes()],
        bump
    )]
    pub child: Account<'info, Consumer>,
    /// Must sign: without this anyone could mint into another key's address
    /// space.
    pub creator: Signer<'info>,
    /// Pays the child's rent; need not be the creator.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// The public readers: any consumer account that self-validates as the canonical
/// factory PDA for its own `index`.
#[derive(Accounts)]
pub struct InitRouter<'info> {
    #[account(
        mut,
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
    /// CHECK: read and checked in the handler.
    pub router: UncheckedAccount<'info>,
    /// CHECK: constrained to be the consumer's creator.
    #[account(constraint = creator.key() == consumer.creator @ ValError::NotCreator)]
    pub creator: Signer<'info>,
}

#[derive(Accounts)]
pub struct SetOwner<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// CHECK: constrained to be the factory's owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
}

/// `offboard`: retire a consumer. Gated on the factory's owner.
#[derive(Accounts)]
pub struct Offboard<'info> {
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    #[account(
        mut,
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
    /// CHECK: constrained to be the factory's owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
    #[account(address = consumer.router_program)]
    pub router_program: Option<UncheckedAccount<'info>>,
    #[account(mut, address = consumer.router)]
    pub router: Option<UncheckedAccount<'info>>,
}

/// `onboard`: put a consumer back in service. The value stays empty until the
/// next poke. Thus the router has nothing to copy, and no router accounts are
/// necessary.
#[derive(Accounts)]
pub struct Onboard<'info> {
    #[account(seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    #[account(
        mut,
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
    /// CHECK: constrained to be the factory's owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
}

/// Interface context for the verifier's `poke` CPI. Account order (fixed by
/// the CPI): 0 = verifier authority (signer), 1 = the child consumer.
#[derive(Accounts)]
pub struct Poke<'info> {
    /// The caller; must equal the child's stored `verifier_config` and have signed.
    pub verifier: Signer<'info>,
    /// Self-validates as the canonical factory PDA for its own `index`,
    /// so only factory-minted consumers can be poked.
    #[account(
        mut,
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
}

#[derive(Accounts)]
pub struct Read<'info> {
    #[account(
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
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
    pub creator: Pubkey,
    pub nonce: u64,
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
pub struct RouterInitialized {
    pub wat: [u8; 32],
    pub consumer: Pubkey,
    pub router: Pubkey,
}

#[event]
pub struct Offboarded {
    pub wat: [u8; 32],
    pub consumer: Pubkey,
}

#[event]
pub struct Onboarded {
    pub wat: [u8; 32],
    pub consumer: Pubkey,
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
    #[msg("Consumer name is empty or too long")]
    BadName,
    #[msg("Consumer has no value yet")]
    NoValue,
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("This program and the verifier must share an upgrade authority")]
    UpgradeAuthorityMismatch,
    #[msg("Proof URI exceeds the maximum length")]
    ProofUriTooLong,
    #[msg("Caller is not the factory owner")]
    NotOwner,
    #[msg("Consumer is offboarded; onboard it before poking")]
    FeedOffboarded,
    #[msg("Supplied router is not the factory-bound router program")]
    NotRouter,
    #[msg("Poke does not carry this consumer's bound router")]
    WrongRouter,
    #[msg("Consumer is bound to a router; the poke must carry it")]
    RouterMissing,
    #[msg("Consumer is already bound to a router; binding is once only")]
    AlreadyBound,
    #[msg("Caller is not the consumer's creator")]
    NotCreator,
}
