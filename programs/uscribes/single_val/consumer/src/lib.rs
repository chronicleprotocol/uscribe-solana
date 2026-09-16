#![allow(deprecated)] // anchor-lang 0.31 #[program] macro uses AccountInfo::realloc

use anchor_lang::prelude::*;
use anchor_lang::AccountsExit;
use solana_program::keccak;
use solana_program::program::set_return_data;
use solana_sdk_ids::bpf_loader_upgradeable;

use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::program::invoke;
use consumer_interface::{expected_poke_authority, PokeArgs};

declare_id!("12GQBmek8oyDSCcQdA9RvdtbSeT2AvjuR4WzFohiNhJe");

/// Anchor discriminator of the router's `pull`: `sha256("global:pull")[..8]`.
/// A test compares it with the router crate.
pub const PULL_DISCRIMINATOR: [u8; 8] = [78, 119, 161, 115, 9, 167, 75, 125];

/// Tells the router to pull. The router reads its own consumer, which is not
/// always the consumer that made this call.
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
    invoke(
        &ix,
        &[router.clone(), consumer.clone(), router_program.clone()],
    )
    .map_err(Into::into)
}

/// # Single-val consumer
///
/// One program holds the factory and all of its consumers. A consumer keeps
/// the latest `(val, age)` and the proof URI.
///
/// The verifier checks a poke, then calls `poke` here. It signs as its config
/// PDA. This program then checks the caller and the `wat`. Each `age` must be
/// larger than the last.
///
/// Roles:
///     - `owner` - retires and revives consumers.
///
/// author Chronicle Labs, Inc
/// security-contact security@chroniclelabs.org
#[program]
pub mod uscribe_single_val_consumer {
    use super::*;

    //------------------------------------------------------------------------------
    // Init

    /// Starts the factory and binds it to a verifier and a router program.
    ///
    /// `owner`: Retires and revives consumers.
    ///
    /// Only callable by the program upgrade authority.
    pub fn init_factory(ctx: Context<InitFactory>, owner: Pubkey) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.owner = owner;
        f.verifier_program = ctx.accounts.verifier_program.key();
        f.verifier_config = ctx.accounts.verifier_config.key();
        f.router_program = ctx.accounts.router_program.key();
        f.bump = ctx.bumps.factory;
        emit!(OwnerUpdated {
            old_owner: Pubkey::default(),
            new_owner: owner
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Role Management

    /// Gives the factory to `new_owner`.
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
    // Consumer Management

    /// Retires a consumer. The value becomes zero and pokes stop.
    /// Also updates the router.
    ///
    /// Only callable by the owner.
    pub fn offboard(ctx: Context<Offboard>) -> Result<()> {
        let consumer = &mut ctx.accounts.consumer;
        consumer.val = 0;
        consumer.proof_uri = String::new();
        consumer.offboarded = true;
        emit!(Offboarded {
            wat: consumer.wat,
            consumer: consumer.key()
        });

        match (&ctx.accounts.router_program, &ctx.accounts.router) {
            (Some(router_program), Some(router)) => {
                // Anchor writes an `Account` back only after the handler
                // ends. The router reads this account during the CPI. Thus
                // the data must go to the account first.
                ctx.accounts.consumer.exit(&crate::ID)?;
                cpi_pull(
                    router_program,
                    router,
                    &ctx.accounts.consumer.to_account_info(),
                )?;
            }
            // A consumer with a router must give the two accounts. If not,
            // the router keeps the old value and hides the retirement.
            _ => require!(
                consumer.router == Pubkey::default(),
                ValError::RouterMissing
            ),
        }
        Ok(())
    }

    /// Re-enable poking. The value stays zero until
    /// the next poke.
    ///
    /// Only callable by the owner.
    pub fn onboard(ctx: Context<Onboard>) -> Result<()> {
        let consumer = &mut ctx.accounts.consumer;
        consumer.offboarded = false;
        emit!(Onboarded {
            wat: consumer.wat,
            consumer: consumer.key()
        });
        Ok(())
    }

    /// Makes a consumer at `["val", creator, nonce]`, where
    /// `wat = keccak256(name)`.
    ///
    /// Permissionless, but the creator must sign. The seeds hold the
    /// creator and a salt provided by the creator.
    ///
    /// `name`:  The consumer name. 128 bytes at most.
    /// `nonce`: The creator's salt.
    pub fn create(ctx: Context<Create>, name: String, nonce: u64) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_NAME,
            ValError::BadName
        );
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

    /// Sets the router that each poke tells to pull.
    ///
    /// This is not part of `create`. A router points to a consumer, thus the
    /// consumer must exist first. A later call also avoids pre-computation of
    /// addresses.
    ///
    /// Only callable once, by the consumer's creator.
    pub fn init_router(ctx: Context<InitRouter>) -> Result<()> {
        let router = &ctx.accounts.router;
        let consumer = &mut ctx.accounts.consumer;
        require!(consumer.router == Pubkey::default(), ValError::AlreadyBound);
        require_keys_eq!(*router.owner, consumer.router_program, ValError::NotRouter);
        consumer.router = router.key();
        emit!(RouterInitialized {
            wat: consumer.wat,
            consumer: consumer.key(),
            router: router.key()
        });
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Poke

    /// Takes a poke that the verifier checked.
    ///
    /// `payload` is uScribe's `abi.encode(PokeData { uint48 age, uint128 val })`.
    /// That is two 32-byte words with padding on the left. The program keeps
    /// `val` as it is, at [`Consumer::DECIMALS`]. Each `age` must be larger
    /// than the last.
    ///
    /// `args`: The `wat`, the `payload` and the `proof_uri`.
    pub fn poke<'info>(ctx: Context<'info, Poke<'info>>, args: PokeArgs) -> Result<()> {
        // The signer must be the verifier's poke authority for these exact
        // arguments. A signer flag passes through CPI, thus a fixed authority
        // would let any program the verifier poked poke this consumer with a
        // payload of its own. The arguments in the seeds stop that.
        require_keys_eq!(
            ctx.accounts.poke_authority.key(),
            expected_poke_authority(&ctx.accounts.consumer.verifier_program, &args),
            ValError::NotVerifier
        );

        // Borsh writes a struct as its fields in sequence. Thus this shared
        // struct has the same bytes as separate arguments.
        let PokeArgs {
            wat,
            payload,
            proof_uri,
        } = args;
        require!(payload.len() == 64, ValError::BadPayload);
        require!(proof_uri.len() <= MAX_PROOF_URI, ValError::ProofUriTooLong);

        // Word 0: uint48 age. The padding must be zero, as abi.decode needs.
        require!(payload[..26] == [0u8; 26], ValError::BadPayload);
        let mut age_be = [0u8; 8];
        age_be[2..].copy_from_slice(&payload[26..32]);
        let age = u64::from_be_bytes(age_be);

        // Word 1: uint128 val.
        require!(payload[32..48] == [0u8; 16], ValError::BadPayload);
        let val = u128::from_be_bytes(payload[48..].try_into().unwrap());

        let consumer = &mut ctx.accounts.consumer;

        // The consumer must be in service. The wat must agree. The age must
        // move forward.
        require!(!consumer.offboarded, ValError::ConsumerOffboarded);
        require!(consumer.wat == wat, ValError::WrongWat);
        require!(age > consumer.age, ValError::StaleMessage);

        // Keep the new value and age.
        consumer.age = age;
        consumer.val = val;
        consumer.proof_uri = proof_uri.clone();
        let (router_program, bound_router) = (consumer.router_program, consumer.router);
        emit!(Poked {
            wat,
            age,
            proof_uri
        });

        // Tell the router to pull the new value. A reader then needs only the
        // router account.
        if bound_router != Pubkey::default() {
            // Solana needs the name of each account before execution. Thus
            // the poker gives both accounts. The poker does not choose them.
            // Both must agree with what `init_router` set.
            let [given_program, router, ..] = ctx.remaining_accounts else {
                return err!(ValError::RouterMissing);
            };
            require_keys_eq!(given_program.key(), router_program, ValError::NotRouter);
            require_keys_eq!(router.key(), bound_router, ValError::WrongRouter);

            // Anchor writes an `Account` back only after the handler ends.
            // The router reads this account during the CPI. Thus the data
            // must go to the account first.
            // Anchor calls this again after the handler ends. There is no way
            // to tell it not to, and the second write costs little.
            ctx.accounts.consumer.exit(&crate::ID)?;
            cpi_pull(
                given_program,
                router,
                &ctx.accounts.consumer.to_account_info(),
            )?;
        }
        Ok(())
    }

    //------------------------------------------------------------------------------
    // Read Interface

    /// Returns the consumer identifier, `keccak256(name)`.
    pub fn wat(ctx: Context<Read>) -> Result<()> {
        set_return_data(&ctx.accounts.consumer.wat);
        Ok(())
    }

    /// Returns the consumer name.
    pub fn name(ctx: Context<Read>) -> Result<()> {
        let mut buf = Vec::new();
        ctx.accounts.consumer.name.serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }

    /// Returns the latest `(val, age)`. It fails if the consumer holds no
    /// value.
    pub fn read_with_age(ctx: Context<Read>) -> Result<()> {
        let s = &ctx.accounts.consumer;
        require!(s.age != 0, ValError::NoValue);
        let mut buf = Vec::new();
        ValueAge {
            val: s.val,
            age: s.age,
        }
        .serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

/// Holds the keys that `init_factory` bound, and the owner role. Every
/// consumer takes a copy of these keys when it is made.
#[account]
#[derive(InitSpace)]
pub struct Factory {
    /// Retires and revives consumers, and hands the role on.
    pub owner: Pubkey,
    /// The verifier program this factory trusts. Its poke authority signs
    /// each `poke` CPI.
    pub verifier_program: Pubkey,
    /// The verifier config PDA. It holds the validator set and `bar`.
    pub verifier_config: Pubkey,
    /// The router program that each consumer tells to pull.
    pub router_program: Pubkey,
    pub bump: u8,
}

impl Factory {
    pub const SEED: &'static [u8] = b"factory";
}

/// The largest consumer name. As in uScribe, `wat = keccak256(name)`.
pub const MAX_NAME: usize = 128;
/// The largest proof URI.
pub const MAX_PROOF_URI: usize = 256;

/// A consumer. The PDA is at `["val", creator, nonce]`.
///
/// The first three fields are the val/age ABI. Each val/age account starts
/// with `wat ++ val ++ age` after the discriminator. Thus a reader parses
/// fixed offsets, and a change to the later fields does not break it. See
/// `sdk/val-reader`.
#[account]
#[derive(InitSpace)]
pub struct Consumer {
    pub wat: [u8; 32],
    pub val: u128,
    pub age: u64,

    /// Copied from the factory: the verifier program this consumer trusts.
    /// Its poke authority for the message signs each `poke`.
    pub verifier_program: Pubkey,
    /// Copied from the factory: the verifier config PDA.
    pub verifier_config: Pubkey,
    /// Copied from the factory: the router program.
    pub router_program: Pubkey,
    /// Set by `init_router`. While it is set, a poke and an offboard tell
    /// this router to pull.
    pub router: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
    pub bump: u8,
    /// The decimal places of `val`. Always [`Self::DECIMALS`].
    pub decimals: u8,
    /// Set by `offboard` and cleared by `onboard`. While true, pokes fail.
    pub offboarded: bool,
    #[max_len(MAX_NAME)]
    pub name: String,
    /// The proof URI of the latest poke, for example `ipfs://…`. It is part
    /// of the message the validators signed. Thus the value has a proof.
    #[max_len(MAX_PROOF_URI)]
    pub proof_uri: String,
}

impl Consumer {
    pub const SEED: &'static [u8] = b"val";
    /// The value is 18-decimal fixed point, as poked. uScribe uses uint128.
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
    #[account(init, payer = payer, space = 8 + Factory::INIT_SPACE, seeds = [Factory::SEED], bump)]
    pub factory: Account<'info, Factory>,

    /// The verifier program this factory binds to.
    /// CHECK: must be executable, must own `verifier_config`, and must have
    /// the `ProgramData` account below.
    #[account(executable)]
    pub verifier_program: UncheckedAccount<'info>,
    /// The verifier config PDA.
    /// CHECK: the `owner` constraint checks it.
    #[account(owner = verifier_program.key())]
    pub verifier_config: UncheckedAccount<'info>,

    /// The router program that consumers tell to pull. It is bound here, not
    /// per consumer. Anyone can call `create`, thus a caller must not be able
    /// to choose the router.
    /// CHECK: must be executable. It is only a CPI target.
    #[account(executable)]
    pub router_program: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority. Only the deployer starts it.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ ValError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeSingleValConsumer>,
    // CHECK: the payer must be its upgrade authority.
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ ValError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    /// The verifier's ProgramData. This consumer and the verifier must share
    /// one upgrade authority.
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
    /// The new consumer, in the creator's own address space.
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
    /// Pays the rent. It does not have to be the creator.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// `init_router`: set the router a consumer tells to pull.
///
/// Only callable by the consumer's creator.
#[derive(Accounts)]
pub struct InitRouter<'info> {
    #[account(
        mut,
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
    /// The router to set. The handler checks its owner.
    /// CHECK: checked in the handler.
    pub router: UncheckedAccount<'info>,
    /// CHECK: must be the consumer's creator.
    #[account(constraint = creator.key() == consumer.creator @ ValError::NotCreator)]
    pub creator: Signer<'info>,
}

#[derive(Accounts)]
pub struct SetOwner<'info> {
    #[account(mut, seeds = [Factory::SEED], bump = factory.bump)]
    pub factory: Account<'info, Factory>,
    /// CHECK: must be the factory owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
}

/// `offboard`: retire a consumer. Only the factory owner.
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
    /// CHECK: must be the factory owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
    // The retirement must reach the router. These two accounts do that.
    // They are optional, because a consumer can have no router.
    /// CHECK: pinned by `address` to the consumer's router program.
    #[account(address = consumer.router_program)]
    pub router_program: Option<UncheckedAccount<'info>>,
    /// CHECK: pinned by `address` to the consumer's router.
    #[account(mut, address = consumer.router)]
    pub router: Option<UncheckedAccount<'info>>,
}

/// `onboard`: put a consumer back in service. The value stays zero until the
/// next poke. Thus the router has nothing to copy.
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
    /// CHECK: must be the factory owner.
    #[account(constraint = authority.key() == factory.owner @ ValError::NotOwner)]
    pub authority: Signer<'info>,
}

/// The context of the verifier's `poke` CPI. The CPI fixes the account order:
/// 0 is the poke authority, which signs, and 1 is the consumer.
#[derive(Accounts)]
pub struct Poke<'info> {
    /// The verifier's poke authority: the PDA `["poke", poke_digest(args)]`
    /// of `consumer.verifier_program`. It must sign. The handler derives and
    /// compares it.
    pub poke_authority: Signer<'info>,
    /// The seeds prove this is a consumer the factory made.
    #[account(
        mut,
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
}

/// The public readers. The seeds prove the account is a consumer the factory
/// made.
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
    #[msg("Payload is not an abi-encoded PokeData(uint48 age, uint128 val)")]
    BadPayload,
    #[msg("Signer is not the trusted verifier's poke authority for this message")]
    NotVerifier,
    #[msg("Consumer wat does not match the poked wat")]
    WrongWat,
    #[msg("Poke age does not move forward")]
    StaleMessage,
    #[msg("Consumer name is empty or too long")]
    BadName,
    #[msg("Consumer has no value yet")]
    NoValue,
    #[msg("Initializer is not the program upgrade authority")]
    NotUpgradeAuthority,
    #[msg("This program and the verifier must share an upgrade authority")]
    UpgradeAuthorityMismatch,
    #[msg("Proof URI is too long")]
    ProofUriTooLong,
    #[msg("Caller is not the factory owner")]
    NotOwner,
    #[msg("Consumer is retired. Onboard it before a poke")]
    ConsumerOffboarded,
    #[msg("Given router program is not the one the factory bound")]
    NotRouter,
    #[msg("Poke does not carry this consumer's bound router")]
    WrongRouter,
    #[msg("Consumer has a router. The call must carry it")]
    RouterMissing,
    #[msg("Consumer already has a router. This is possible one time only")]
    AlreadyBound,
    #[msg("Caller is not the consumer's creator")]
    NotCreator,
}
