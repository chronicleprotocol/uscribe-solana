use anchor_lang::prelude::*;
use anchor_lang::AccountsExit;
use solana_program::keccak;
use solana_program::program::set_return_data;
use solana_sdk_ids::bpf_loader_upgradeable;

use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::program::invoke;
use consumer_interface::PokeArgs;

declare_id!("3GuVb3xKXzGaMq2vc2koewLkuQvaLGACe6kpxNoFoQ9p");

/// Anchor discriminator of the router's `pull`: `sha256("global:pull")[..8]`.
pub const PULL_DISCRIMINATOR: [u8; 8] = [78, 119, 161, 115, 9, 167, 75, 125];

/// The largest acceptable consumer name, in bytes.
pub const MAX_LEN_NAME: usize = 128;
/// The largest acceptable proof URI, in bytes.
pub const MAX_LEN_PROOF_URI: usize = 256;

/// How far ahead of the chain's clock a poke's `age` may be, in seconds.
pub const MAX_AGE_AHEAD: u64 = 10 * 60;

/// The poke payload: `abi.encode(PokeData { uint48 age, uint128 val })`, two
/// 32-byte words with the padding on the left.
const LEN_POKE_PAYLOAD: usize = 64;
const AGE_PAD_END: usize = 26;
const AGE_END: usize = 32;
const VAL_PAD_END: usize = 48;

/// Tells the router to pull. NO-OP on the router's side if it doesn't point
/// at this consumer.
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

/// Decodes `abi.encode(PokeData { uint48 age, uint128 val })` into
/// `(age, val)`.
///
/// The payload is two 32-byte words with zero padding on the left.
fn decode_poke_payload(payload: &[u8]) -> Result<(u128, u64)> {
    require!(payload.len() == LEN_POKE_PAYLOAD, ConsumerError::BadPayload);

    // Word 0: uint48 age.
    require!(
        payload[..AGE_PAD_END] == [0u8; AGE_PAD_END],
        ConsumerError::BadPayload
    );
    let mut age_be = [0u8; 8];
    age_be[2..].copy_from_slice(&payload[AGE_PAD_END..AGE_END]);
    let age = u64::from_be_bytes(age_be);

    // Word 1: uint128 val.
    require!(
        payload[AGE_END..VAL_PAD_END] == [0u8; VAL_PAD_END - AGE_END],
        ConsumerError::BadPayload
    );
    let val = u128::from_be_bytes(payload[VAL_PAD_END..].try_into().unwrap());

    Ok((val, age))
}

/// # single_val Consumer
///
/// Consumer implementation for `(val, age)` payloads with proof URI.
///
/// The consumer receives payloads, verified to be originated from Chronicle
/// Protocol, from the verifier. The consumer ensures `age` to be strictly
/// increasing.
///
/// ---
///
/// Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>
#[program]
pub mod uscribe_single_val_consumer {
    use super::*;

    //--------------------------------------------------------------------------
    // Init

    /// Starts the factory and binds it to a verifier and a router program.
    ///
    /// Only callable by the program upgrade authority.
    pub fn init_factory(ctx: Context<InitFactory>) -> Result<()> {
        let f = &mut ctx.accounts.factory;
        f.verifier_program = ctx.accounts.verifier_program.key();
        f.verifier_config = ctx.accounts.verifier_config.key();
        f.router_program = ctx.accounts.router_program.key();
        f.bump = ctx.bumps.factory;
        Ok(())
    }

    //--------------------------------------------------------------------------
    // Consumer Management

    /// Makes a consumer at `["consumer", creator, nonce]`, where
    /// `wat = keccak256(name)`, bound to `router` for life.
    ///
    /// Permissionless, but the creator must sign. The seeds hold the
    /// creator and a salt provided by the creator.
    ///
    /// `name`: The consumer's name. 128 bytes at most.
    /// `nonce`: The creator's salt.
    pub fn create(ctx: Context<Create>, name: String, nonce: u64) -> Result<()> {
        require!(
            !name.is_empty() && name.len() <= MAX_LEN_NAME,
            ConsumerError::BadName
        );

        let wat = keccak::hash(name.as_bytes()).to_bytes();
        let verifier_program = ctx.accounts.factory.verifier_program;
        let verifier_config = ctx.accounts.factory.verifier_config;
        let router_program = ctx.accounts.factory.router_program;
        let creator = ctx.accounts.creator.key();
        let router = ctx.accounts.router.key();

        let child = &mut ctx.accounts.child;
        child.wat = wat;
        child.verifier_program = verifier_program;
        child.verifier_config = verifier_config;
        child.router_program = router_program;
        child.router = router;
        child.creator = creator;
        child.nonce = nonce;
        child.decimals = Consumer::DECIMALS;
        child.bump = ctx.bumps.child;
        child.name = name.clone();
        child.proof_uri = String::new();
        emit!(Created {
            wat,
            name,
            decimals: Consumer::DECIMALS,
            verifier_program,
            verifier_config,
            router,
            consumer: child.key(),
            creator,
            nonce,
        });
        Ok(())
    }

    //--------------------------------------------------------------------------
    // Poke

    /// Takes a poke that the verifier checked.
    ///
    /// `payload` is uScribe's `abi.encode(PokeData { uint48 age, uint128 val })`.
    /// Val and age are stored as is, with val expected to be in
    /// [`Consumer::DECIMALS`] precision. Age is required to be strictly
    /// monotonically increasing, and at most [`MAX_AGE_AHEAD`] ahead of the
    /// chain's clock.
    ///
    /// `args`: The `wat`, the `payload` and the `proof_uri`.
    pub fn poke<'info>(ctx: Context<'info, Poke<'info>>, args: PokeArgs) -> Result<()> {
        // Fail if verifier did not sign arguments.
        let expected_signer = args.find_signer(&ctx.accounts.consumer.verifier_program);
        require_keys_eq!(
            ctx.accounts.poke_signer.key(),
            expected_signer,
            ConsumerError::NotVerifier
        );

        let consumer = &mut ctx.accounts.consumer;
        let PokeArgs {
            wat,
            payload,
            proof_uri,
        } = args;

        // Fail if wats mismatch.
        require!(consumer.wat == wat, ConsumerError::WrongWat);

        // Fail if proof URI exceeds max allowed length.
        require!(
            proof_uri.len() <= MAX_LEN_PROOF_URI,
            ConsumerError::ProofUriTooLong
        );

        // Decode poke payload.
        let (val, age) = decode_poke_payload(&payload)?;

        // Fail if age not strictly monotonically increasing.
        require!(age > consumer.age, ConsumerError::StaleMessage);

        // Get current timestamp and slot number.
        let clock = Clock::get()?;
        let poke_age = clock.unix_timestamp.max(0) as u64;
        let poke_slot = clock.slot;

        // Fail if age too far ahead of the chain's clock.
        require!(
            age <= poke_age.saturating_add(MAX_AGE_AHEAD),
            ConsumerError::FutureMessage
        );

        // Store poke data with current slot and chain's timestamp.
        consumer.age = age;
        consumer.val = val;
        consumer.poke_age = poke_age;
        consumer.poke_slot = clock.slot;
        consumer.proof_uri = proof_uri.clone();
        emit!(Poked {
            consumer: consumer.key(),
            wat,
            val,
            age,
            poke_age,
            poke_slot,
            proof_uri,
        });

        // Get router from context.
        let [router_program, router, ..] = ctx.remaining_accounts else {
            return err!(ConsumerError::RouterMissing);
        };

        // Fail if program mismatch.
        require_keys_eq!(
            router_program.key(),
            consumer.router_program,
            ConsumerError::NotRouter
        );

        // Fail if router mismatch.
        require_keys_eq!(router.key(), consumer.router, ConsumerError::WrongRouter);

        // Instruct router to pull updated state.
        //
        // Note that Anchor writes the account back only after the handler, but
        // the router reads it during the CPI. So write it now. Anchor writes it
        // again after, which is harmless.
        ctx.accounts.consumer.exit(&crate::ID)?;
        cpi_pull(
            router_program,
            router,
            &ctx.accounts.consumer.to_account_info(),
        )
    }

    //--------------------------------------------------------------------------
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

    /// Returns the consumer's latest data. It fails if the consumer holds no
    /// value.
    pub fn read(ctx: Context<Read>) -> Result<()> {
        let consumer = &ctx.accounts.consumer;
        require!(consumer.age != 0, ConsumerError::NoValue);
        let mut buf = Vec::new();
        UScribeSingleValueData {
            val: consumer.val,
            age: consumer.age,
            poke_age: consumer.poke_age,
            poke_slot: consumer.poke_slot,
        }
        .serialize(&mut buf)?;
        set_return_data(&buf);
        Ok(())
    }
}

//------------------------------------------------------------------------------
// State

/// Holds the keys that `init_factory` bound. Every consumer takes a copy of
/// these keys when it is made.
#[account]
#[derive(InitSpace)]
pub struct Factory {
    /// The verifier program this factory trusts. Its poke signer signs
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

/// A consumer at `["consumer", creator, nonce]`.
///
/// The first five fields are the single_val ABI. Each such account starts with
/// `wat ++ val ++ age ++ poke_age ++ poke_slot` after the discriminator. Thus a
/// reader parses fixed offsets, and a change to the later fields does not
/// break it. See `sdk/single_val`.
#[account]
#[derive(InitSpace)]
pub struct Consumer {
    pub wat: [u8; 32],
    pub val: u128,
    /// When the validators observed `val`. It is part of the message they
    /// signed, so it comes from off chain.
    pub age: u64,
    /// The chain's clock when the poke that wrote `val` landed. Zero until the
    /// first poke.
    ///
    /// This is the field to measure staleness against: unlike `age`, no signer
    /// chooses it.
    pub poke_age: u64,
    /// The slot the poke that wrote `val` landed in. Zero until the first
    /// poke.
    ///
    /// A slot is a consensus counter, so it neither drifts nor can be moved by
    /// a payload. Useful for ordering and monitoring; `poke_age` is the better
    /// staleness measure, as slot durations vary.
    pub poke_slot: u64,

    /// Copied from the factory: the verifier program this consumer is poked
    /// by.
    /// Its poke signer for the message signs each `poke`.
    pub verifier_program: Pubkey,
    /// Copied from the factory: the verifier config PDA.
    pub verifier_config: Pubkey,
    /// Copied from the factory: the router program.
    pub router_program: Pubkey,
    /// The creator of the PDA.
    pub creator: Pubkey,
    /// Bound at `create` and never changed. Each poke tells this router to
    /// pull.
    pub router: Pubkey,
    /// The creator's nonce for the PDA.
    pub nonce: u64,
    /// The decimal places of `val`. Always [`Self::DECIMALS`].
    pub decimals: u8,
    /// PDA bump seed.
    pub bump: u8,
    #[max_len(MAX_LEN_NAME)]
    pub name: String,
    /// The proof URI of the latest poke, for example `ipfs://…`. It is part
    /// of the message the validators signed.
    #[max_len(MAX_LEN_PROOF_URI)]
    pub proof_uri: String,
}

impl Consumer {
    pub const SEED: &'static [u8] = b"consumer";
    /// The value is a 18-decimal fixed point.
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

    /// The router program that consumers call to pull. It is bound here, not
    /// per consumer. Anyone can call `create`, thus a caller must not be able
    /// to choose the router.
    /// CHECK: must be executable. It is only a CPI target.
    #[account(executable)]
    pub router_program: UncheckedAccount<'info>,

    /// Must be this program's upgrade authority. Only the deployer starts it.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ ConsumerError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeSingleValConsumer>,
    // CHECK: the payer must be its upgrade authority.
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ ConsumerError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    /// The verifier's ProgramData. This consumer and the verifier must share
    /// one upgrade authority.
    #[account(
        seeds = [verifier_program.key().as_ref()],
        bump,
        seeds::program = bpf_loader_upgradeable::ID,
        constraint = program_data.upgrade_authority_address
            == verifier_program_data.upgrade_authority_address
            @ ConsumerError::UpgradeAuthorityMismatch,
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
    /// The router this consumer tells to pull, bound for life.
    /// CHECK: `owner` pins it to the factory's router program.
    #[account(owner = factory.router_program)]
    pub router: UncheckedAccount<'info>,
    /// Pays the rent. It does not have to be the creator.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// The context of the verifier's `poke` CPI. The CPI fixes the account order:
/// 0 is the poke signer, which signs, and 1 is the consumer.
#[derive(Accounts)]
pub struct Poke<'info> {
    /// The verifier's poke signer. The handler derives and compares it.
    pub poke_signer: Signer<'info>,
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
    pub router: Pubkey,
    pub consumer: Pubkey,
    pub creator: Pubkey,
    pub nonce: u64,
}

#[event]
pub struct Poked {
    pub consumer: Pubkey,
    pub wat: [u8; 32],
    pub val: u128,
    pub age: u64,
    pub poke_age: u64,
    pub poke_slot: u64,
    pub proof_uri: String,
}

#[error_code]
pub enum ConsumerError {
    #[msg("Payload is not an abi-encoded PokeData(uint48 age, uint128 val)")]
    BadPayload,
    #[msg("Signer is not the trusted verifier's poke signer for this message")]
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
    #[msg("Given router program is not the one the factory bound")]
    NotRouter,
    #[msg("Poke does not carry this consumer's bound router")]
    WrongRouter,
    #[msg("Consumer has a router. The call must carry it")]
    RouterMissing,
    #[msg("Poke age is too far ahead of the chain's clock")]
    FutureMessage,
}
