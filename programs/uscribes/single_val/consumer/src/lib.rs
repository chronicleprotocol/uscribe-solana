//! The consumer for Chronicle uScribe single_val oracles.
//!
//! See [`uscribe_single_val_consumer`] for the program itself.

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

/// The largest `age` the payload's `uint48` word carries.
pub const MAX_AGE: u64 = (1 << 48) - 1;

/// The length of a poke payload, `abi.encode(PokeData { uint48 age,
/// uint128 val })`, which is two 32-byte words.
pub const LEN_POKE_PAYLOAD: usize = 64;

// The offsets within those two words.
const AGE_PAD_END: usize = 26;
const AGE_END: usize = 32;
const VAL_PAD_END: usize = 48;

/// Instructs the router to pull.
///
/// NO-OP on the router's side unless the router names this consumer, which is
/// what lets a consumer rotate.
///
/// Fails if:
/// * The router refuses the pull
///
/// Arguments:
/// * `router_program` - The program that owns `router`.
/// * `router` - The router to tell.
/// * `consumer` - This consumer, which the router reads.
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

/// Encodes `(val, age)` as `abi.encode(PokeData { uint48 age, uint128 val })`,
/// the inverse of [`decode_poke_payload`].
///
/// Fails if:
/// * `age` runs over [`MAX_AGE`], which the `uint48` word cannot carry
///
/// Arguments:
/// * `val` - The value, in [`Consumer::DECIMALS`] precision.
/// * `age` - When the validators signed the value.
pub fn encode_poke_payload(val: u128, age: u64) -> Result<Vec<u8>> {
    require!(age <= MAX_AGE, ConsumerError::BadPayload);

    let mut payload = vec![0u8; LEN_POKE_PAYLOAD];
    payload[AGE_PAD_END..AGE_END].copy_from_slice(&age.to_be_bytes()[2..]);
    payload[VAL_PAD_END..].copy_from_slice(&val.to_be_bytes());
    Ok(payload)
}

/// Decodes `abi.encode(PokeData { uint48 age, uint128 val })` into
/// `(val, age)`, the inverse of [`encode_poke_payload`].
///
/// The payload is two 32-byte words, each padded on the left. That padding
/// must be zero, as `abi.decode` needs.
///
/// Fails if:
/// * `payload` is not [`LEN_POKE_PAYLOAD`] bytes
/// * The padding of the `uint48` word is not zero
/// * The padding of the `uint128` word is not zero
///
/// Arguments:
/// * `payload` - The abi-encoded `PokeData`.
pub fn decode_poke_payload(payload: &[u8]) -> Result<(u128, u64)> {
    require!(payload.len() == LEN_POKE_PAYLOAD, ConsumerError::BadPayload);

    require!(
        payload[..AGE_PAD_END] == [0u8; AGE_PAD_END],
        ConsumerError::BadPayload
    );
    let mut age_be = [0u8; 8];
    age_be[2..].copy_from_slice(&payload[AGE_PAD_END..AGE_END]);
    let age = u64::from_be_bytes(age_be);

    require!(
        payload[AGE_END..VAL_PAD_END] == [0u8; VAL_PAD_END - AGE_END],
        ConsumerError::BadPayload
    );
    let val = u128::from_be_bytes(payload[VAL_PAD_END..].try_into().unwrap());

    Ok((val, age))
}

/// # single_val Consumer
///
/// Consumer implementation for single_val payloads with proof URI.
///
/// The consumer receives payloads, verified to be originated from Chronicle
/// Protocol, from the verifier. It requires `age` to move forward, and to stay
/// near the chain's clock.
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
    /// Fails if:
    /// * The factory exists already
    /// * `verifier_program` or `router_program` is not executable
    /// * `verifier_program` does not own `verifier_config`
    /// * This program and the verifier do not share one upgrade authority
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
    /// Fails if:
    /// * The name is empty
    /// * The name runs over [`MAX_LEN_NAME`] bytes
    /// * The `(creator, nonce)` pair has a consumer already
    /// * The factory's router program does not own `router`
    ///
    /// Arguments:
    /// * `name` - The consumer's name. 128 bytes at most.
    /// * `nonce` - The creator's salt.
    ///
    /// Permissionless, but the creator must sign. The seeds hold the creator
    /// and a salt provided by the creator.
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
    /// [`Consumer::DECIMALS`] precision. The chain's own view of the poke goes
    /// in beside them, as `poke_age` and `poke_slot`.
    ///
    /// Fails if:
    /// * The signer is not the verifier's poke signer for these arguments
    /// * The `wat` is not this consumer's
    /// * The proof URI runs over [`MAX_LEN_PROOF_URI`] bytes
    /// * The payload is not [`LEN_POKE_PAYLOAD`] bytes, or its padding is dirty
    /// * The age does not move forward
    /// * The age runs more than [`MAX_AGE_AHEAD`] past the chain's clock
    /// * The call does not carry this consumer's router program and router
    ///
    /// Arguments:
    /// * `args` - The `wat`, the `payload` and the `proof_uri`.
    pub fn poke<'info>(ctx: Context<'info, Poke<'info>>, args: PokeArgs) -> Result<()> {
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

        require!(consumer.wat == wat, ConsumerError::WrongWat);
        require!(
            proof_uri.len() <= MAX_LEN_PROOF_URI,
            ConsumerError::ProofUriTooLong
        );

        let (val, age) = decode_poke_payload(&payload)?;
        require!(age > consumer.age, ConsumerError::StaleMessage);

        let clock = Clock::get()?;
        let poke_age = clock.unix_timestamp.max(0) as u64;
        let poke_slot = clock.slot;
        require!(
            age <= poke_age.saturating_add(MAX_AGE_AHEAD),
            ConsumerError::FutureMessage
        );

        consumer.age = age;
        consumer.val = val;
        consumer.poke_age = poke_age;
        consumer.poke_slot = poke_slot;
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

        let [router_program, router, ..] = ctx.remaining_accounts else {
            return err!(ConsumerError::RouterMissing);
        };
        require_keys_eq!(
            router_program.key(),
            consumer.router_program,
            ConsumerError::NotRouter
        );
        require_keys_eq!(router.key(), consumer.router, ConsumerError::WrongRouter);

        // Anchor writes the account back only after the handler, but the router
        // reads it during the CPI. So write it now. Anchor writes it again
        // after, which is harmless.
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

    /// Returns the consumer's latest data.
    ///
    /// Fails if:
    /// * The consumer holds no value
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
    /// PDA bump seed.
    pub bump: u8,
}

impl Factory {
    /// The only seed of the factory PDA, which makes it a singleton.
    pub const SEED: &'static [u8] = b"factory";

    /// The factory PDA and its bump.
    pub fn pda() -> (Pubkey, u8) {
        Pubkey::find_program_address(&[Self::SEED], &crate::ID)
    }
}

/// A consumer at `["consumer", creator, nonce]`.
#[account]
#[derive(InitSpace)]
pub struct Consumer {
    /// The oracle identifier, derived from `keccak256(name)`.
    pub wat: [u8; 32],
    /// The value, in [`Consumer::DECIMALS`] precision. Zero until the first
    /// poke.
    pub val: u128,
    /// When the validators signed `val`.
    pub age: u64,
    /// The chain's clock when the poke that wrote `val` landed. Zero until the
    /// first poke.
    pub poke_age: u64,
    /// The slot the poke that wrote `val` landed in. Zero until the first
    /// poke.
    pub poke_slot: u64,

    /// The verifier program this consumer is poked by, copied from the
    /// factory. Its poke signer for the message signs each `poke`.
    pub verifier_program: Pubkey,
    /// The verifier config PDA, copied from the factory.
    pub verifier_config: Pubkey,
    /// The router program, copied from the factory.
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
    /// The oracle name, for example `ETH/USD`.
    #[max_len(MAX_LEN_NAME)]
    pub name: String,
    /// The proof URI of the latest poke, for example `ipfs://…`. It is part
    /// of the message the validators signed.
    #[max_len(MAX_LEN_PROOF_URI)]
    pub proof_uri: String,
}

impl Consumer {
    /// The first seed of a consumer PDA. The creator and the nonce follow.
    pub const SEED: &'static [u8] = b"consumer";

    /// The value is a 18-decimal fixed point.
    pub const DECIMALS: u8 = 18;

    /// The consumer PDA of `(creator, nonce)` and its bump.
    pub fn pda(creator: &Pubkey, nonce: u64) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[Self::SEED, creator.as_ref(), &nonce.to_le_bytes()],
            &crate::ID,
        )
    }
}

/// The return value of `read`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct UScribeSingleValueData {
    /// The value, in [`Consumer::DECIMALS`] precision.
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

/// Starts the factory singleton and binds it for life.
#[derive(Accounts)]
pub struct InitFactory<'info> {
    /// The factory this call makes.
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
    /// This program, whose upgrade authority the constraint reads.
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ ConsumerError::NotUpgradeAuthority)]
    pub program: Program<'info, crate::program::UscribeSingleValConsumer>,
    /// Holds the upgrade authority the constraint compares.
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
    /// Funds the new account.
    pub system_program: Program<'info, System>,
}

/// Makes a consumer in the creator's address space.
#[derive(Accounts)]
#[instruction(name: String, nonce: u64)]
pub struct Create<'info> {
    /// Holds the keys the new consumer copies.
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
    /// Must sign. Without this, any key could mint into another key's
    /// address space.
    pub creator: Signer<'info>,
    /// The router this consumer tells to pull, bound for life.
    /// CHECK: `owner` pins it to the factory's router program.
    #[account(owner = factory.router_program)]
    pub router: UncheckedAccount<'info>,
    /// Pays the rent. It does not have to be the creator.
    #[account(mut)]
    pub payer: Signer<'info>,
    /// Funds the new account.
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
    /// The consumer to read.
    #[account(
        seeds = [Consumer::SEED, consumer.creator.as_ref(), &consumer.nonce.to_le_bytes()],
        bump = consumer.bump
    )]
    pub consumer: Account<'info, Consumer>,
}

//------------------------------------------------------------------------------
// Events & Errors

/// A consumer was made, bound to its verifier and router for life.
#[event]
pub struct Created {
    /// The oracle identifier.
    pub wat: [u8; 32],
    /// The oracle name.
    pub name: String,
    /// The decimal precision of the value.
    pub decimals: u8,
    /// The verifier program the consumer trusts.
    pub verifier_program: Pubkey,
    /// The verifier config holding the validator set.
    pub verifier_config: Pubkey,
    /// The router this consumer tells to pull.
    pub router: Pubkey,
    /// The consumer account.
    pub consumer: Pubkey,
    /// The key that made the consumer. It is a PDA seed.
    pub creator: Pubkey,
    /// The creator's salt. It is a PDA seed.
    pub nonce: u64,
}

/// A consumer took a verified poke.
#[event]
pub struct Poked {
    /// The consumer account.
    pub consumer: Pubkey,
    /// The oracle identifier.
    pub wat: [u8; 32],
    /// The value poked.
    pub val: u128,
    /// When the validators signed the value.
    pub age: u64,
    /// The chain's clock when the poke landed.
    pub poke_age: u64,
    /// The slot the poke landed in.
    pub poke_slot: u64,
    /// The URI of the proof the validators signed.
    pub proof_uri: String,
}

/// Why an instruction failed.
#[error_code]
pub enum ConsumerError {
    /// The payload is not an abi-encoded `PokeData`.
    #[msg("bad payload")]
    BadPayload,
    /// The signer is not the verifier's poke signer for these arguments.
    #[msg("not verifier")]
    NotVerifier,
    /// The poked `wat` is not this consumer's.
    #[msg("wrong wat")]
    WrongWat,
    /// The age does not move forward.
    #[msg("stale message")]
    StaleMessage,
    /// The name is empty, or over [`MAX_LEN_NAME`] bytes.
    #[msg("bad name")]
    BadName,
    /// The consumer holds no value yet.
    #[msg("no value")]
    NoValue,
    /// The signer is not this program's upgrade authority.
    #[msg("not upgrade authority")]
    NotUpgradeAuthority,
    /// This program and the verifier do not share one upgrade authority.
    #[msg("upgrade authority mismatch")]
    UpgradeAuthorityMismatch,
    /// The proof URI runs over [`MAX_LEN_PROOF_URI`] bytes.
    #[msg("proof uri too long")]
    ProofUriTooLong,
    /// The call carries a program the factory did not bind.
    #[msg("wrong router program")]
    NotRouter,
    /// The call carries a router this consumer is not bound to.
    #[msg("wrong router")]
    WrongRouter,
    /// The call carries no router accounts.
    #[msg("router missing")]
    RouterMissing,
    /// The age runs too far past the chain's clock.
    #[msg("future message")]
    FutureMessage,
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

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

    #[test]
    fn decode_poke_payload_reads_the_boundaries() {
        for (age, val) in [(0, 0), (MAX_AGE, u128::MAX), (MAX_AGE, 0), (1, u128::MAX)] {
            assert_eq!(
                decode_poke_payload(&encode_poke_payload(val, age).unwrap()).unwrap(),
                (val, age)
            );
        }
    }

    #[test]
    fn decode_poke_payload_fails_if_length_is_wrong() {
        let payload = encode_poke_payload(1, 1).unwrap();
        for len in [0, 1, AGE_END, LEN_POKE_PAYLOAD - 1] {
            assert_err(decode_poke_payload(&payload[..len]), "BadPayload");
        }

        let mut longer = payload;
        longer.push(0);
        assert_err(decode_poke_payload(&longer), "BadPayload");
    }

    #[test]
    fn encode_poke_payload_fails_if_age_does_not_fit() {
        assert!(encode_poke_payload(1, MAX_AGE).is_ok());
        for age in [MAX_AGE + 1, u64::MAX] {
            assert_err(encode_poke_payload(1, age), "BadPayload");
        }
    }

    /// Anchor numbers a user error enum from 6000, in declaration order, so a
    /// new variant must not move one that exists.
    #[test]
    fn error_codes() {
        for (err, code) in [
            (ConsumerError::BadPayload, 6000),
            (ConsumerError::NotVerifier, 6001),
            (ConsumerError::WrongWat, 6002),
            (ConsumerError::StaleMessage, 6003),
            (ConsumerError::BadName, 6004),
            (ConsumerError::NoValue, 6005),
            (ConsumerError::NotUpgradeAuthority, 6006),
            (ConsumerError::UpgradeAuthorityMismatch, 6007),
            (ConsumerError::ProofUriTooLong, 6008),
            (ConsumerError::NotRouter, 6009),
            (ConsumerError::WrongRouter, 6010),
            (ConsumerError::RouterMissing, 6011),
            (ConsumerError::FutureMessage, 6012),
        ] {
            assert_eq!(u32::from(err), code, "{err:?}");
        }
    }

    proptest! {
        /// Every pair the two words can carry reads back, so the offsets and
        /// the big-endian widening hold across the whole range.
        #[test]
        fn prop_decode_poke_payload_round_trips(age in 0u64..=MAX_AGE, val: u128) {
            prop_assert_eq!(decode_poke_payload(&encode_poke_payload(val, age).unwrap()).unwrap(), (val, age));
        }

        #[test]
        fn prop_decode_poke_payload_fails_if_padding_is_dirty(
            index in prop_oneof![0usize..AGE_PAD_END, AGE_END..VAL_PAD_END],
            byte in 1u8..=u8::MAX,
        ) {
            let mut payload = encode_poke_payload(1, 1).unwrap();
            payload[index] = byte;
            assert_err(decode_poke_payload(&payload), "BadPayload");
        }
    }
}
