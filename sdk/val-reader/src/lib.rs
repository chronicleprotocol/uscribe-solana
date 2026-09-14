//! # Chronicle val-reader
//!
//! Read a Chronicle price from a Solana program. `solana-program` is the only
//! dependency. This crate holds each address, discriminator and offset it
//! needs.
//!
//! ```ignore
//! use uscribe_val_reader::read;
//!
//! // `router` must be an address you pinned. See "Which router" below.
//! let ValueAge { val, age } = read(router)?;
//! ```
//!
//! `val` is 18-decimal fixed point. `age` is the unix time of the value.
//!
//! ## Which router
//!
//! Making a router is permissionless, so the address is the identity of a
//! feed. Anyone can make a router, call it `ETH/USD`, and put any number in
//! it. Neither [`read`] nor [`read_via_cpi`] can tell you who made the
//! account it was given.
//!
//! So record the router address you trust, and compare each account you
//! receive against that record. In Anchor that is `#[account(address = ...)]`
//! or `has_one`.
//!
//! `Integration.md` gives the full contract and worked examples.
//!
//! ## Which read
//!
//! | | accounts | cost | who parses |
//! |---|---|---|---|
//! | [`read`] | router | no CPI | this crate |
//! | [`read_via_cpi`] | router + router program | one CPI | the router program |
//!
//! Use [`read`]. The CPI form is for a caller that prefers a CPI to a parse
//! of the account. Both need a pinned address.
//!
//! ## Licence
//!
//! MIT. The programs this crate reads are under the Business Source
//! License 1.1.

#![deny(missing_docs)]

use solana_program::account_info::AccountInfo;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::program::{get_return_data, invoke};
use solana_program::program_error::ProgramError;
use solana_program::pubkey;
use solana_program::pubkey::Pubkey;

/// The router program.
pub const VAL_CONSUMER_ROUTER_ID: Pubkey = pubkey!("3pjNHmz4ZuxVAU51K5EFy3g2Mb4M5XbxCMdATg7akTrS");

/// Seed prefix of a router PDA (`["router", creator, nonce]`).
const ROUTER_SEED: &[u8] = b"router";

/// Anchor discriminator of the `Router` account:
/// `sha256("account:Router")[..8]`.
const ROUTER_DISCRIMINATOR: [u8; 8] = [94, 226, 217, 169, 186, 4, 198, 7];

/// Anchor discriminator of `read_with_age`:
/// `sha256("global:read_with_age")[..8]`.
const READ_WITH_AGE_DISCRIMINATOR: [u8; 8] = [9, 4, 74, 254, 89, 241, 83, 38];

/// The val/age ABI. A router and a consumer both start with `wat ++ val ++
/// age` after the 8-byte discriminator. Thus one parser reads both, and a
/// change to the later fields does not move these offsets.
const WAT_OFFSET: usize = 8;
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
/// The smallest val/age account.
const PREFIX_END: usize = 64;

// Router layout: <val/age prefix> ++ consumer_program ++ consumer ++ creator
// ++ nonce ++ bump ++ decimals ++ name.
//
// `name` is a Borsh string: four bytes of length, then the bytes. It comes
// last, thus a change to its length moves nothing before it.
const ROUTER_PROGRAM: usize = 64;
const ROUTER_CONSUMER: usize = 96;
const ROUTER_CREATOR: usize = 128;
const ROUTER_NONCE: usize = 160;
const ROUTER_BUMP: usize = 168;
const ROUTER_DECIMALS: usize = 169;
const ROUTER_NAME_LEN: usize = 170;
const ROUTER_FIXED_END: usize = 174;

/// Each value is 18-decimal fixed point. The router keeps the same number in
/// its account, thus a client that cannot read this constant can still see
/// the scale.
pub const VAL_DECIMALS: u8 = 18;

/// A consumer's latest `(val, age)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueAge {
    /// The price, at [`VAL_DECIMALS`] decimal places.
    pub val: u128,
    /// The unix time of the price.
    pub age: u64,
}

/// Why a read failed. As a [`ProgramError`] each one is `7000 + n`, in the
/// order below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The expected program does not own the account.
    InvalidOwner,
    /// The router account is too short, or has the wrong discriminator.
    InvalidRoute,
    /// The account is not a router PDA.
    WrongRoute,
    /// The account is too small for the val/age prefix.
    NotValAgeStore,
    /// The router exists but holds no value.
    NoValue,
    /// The account data is not available.
    AccountBorrowFailed,
    /// The given program account is not the router.
    WrongProgram,
    /// The router CPI failed.
    CpiFailed,
    /// The router CPI returned no data, or bad data.
    BadReturnData,
}

impl From<ReadError> for ProgramError {
    fn from(e: ReadError) -> Self {
        ProgramError::Custom(7000 + e as u32)
    }
}

/// Reads `(val, age)` from a router. No CPI is necessary.
///
/// It fails with [`ReadError::NoValue`] while the router holds no value. Apply
/// your own staleness limit to `age`.
///
/// # What this checks
///
/// Making a router is permissionless. This function checks that `router` is a
/// router: the router program owns it, it holds the `Router` discriminator,
/// and it sits at its own PDA. It does not check who made it, so the `name`
/// and `wat` inside it are labels rather than proof.
///
/// Pin the address you trust and compare it before you call this. See
/// `Integration.md`, section "What a router guarantees".
pub fn read(router: &AccountInfo) -> Result<ValueAge, ReadError> {
    let data = router
        .try_borrow_data()
        .map_err(|_| ReadError::AccountBorrowFailed)?;
    let r = parse::router(&data, router.owner)?;
    let expected = Pubkey::create_program_address(
        &[
            ROUTER_SEED,
            r.creator.as_ref(),
            &r.nonce.to_le_bytes(),
            &[r.bump],
        ],
        &VAL_CONSUMER_ROUTER_ID,
    )
    .map_err(|_| ReadError::WrongRoute)?;
    if router.key != &expected {
        return Err(ReadError::WrongRoute);
    }
    if r.age == 0 {
        return Err(ReadError::NoValue);
    }
    Ok(ValueAge {
        val: r.val,
        age: r.age,
    })
}

/// Reads `(val, age)` with a CPI to `read_with_age`. The answer is the same
/// as [`read`], but the router does the checks.
pub fn read_via_cpi<'info>(
    router_program: &AccountInfo<'info>,
    router: &AccountInfo<'info>,
) -> Result<ValueAge, ReadError> {
    if router_program.key != &VAL_CONSUMER_ROUTER_ID {
        return Err(ReadError::WrongProgram);
    }
    let ix = Instruction {
        program_id: VAL_CONSUMER_ROUTER_ID,
        accounts: vec![AccountMeta::new_readonly(*router.key, false)],
        data: READ_WITH_AGE_DISCRIMINATOR.to_vec(),
    };
    invoke(&ix, &[router.clone(), router_program.clone()]).map_err(|_| ReadError::CpiFailed)?;

    let (pid, data) = get_return_data().ok_or(ReadError::BadReturnData)?;
    if pid != VAL_CONSUMER_ROUTER_ID {
        return Err(ReadError::BadReturnData);
    }
    parse::value_age(&data)
}

/// Parsers for a caller that has the raw account bytes: an RPC client, an
/// indexer, or a program that loaded the data. A program that reads on-chain
/// must use the functions above. These parsers do fewer checks.
pub mod parse {
    use super::*;

    /// A router: the copied value, and the consumer behind it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Router {
        /// `keccak256(name)`. The consumer behind the router answers to it.
        pub wat: [u8; 32],
        /// The price, at `decimals` decimal places.
        pub val: u128,
        /// The unix time of the price. Zero while the router holds no value.
        pub age: u64,
        /// The program that owns `consumer`.
        pub consumer_program: Pubkey,
        /// The consumer the router copies. It can change; the router cannot.
        pub consumer: Pubkey,
        /// The key that made the router. It is a PDA seed.
        pub creator: Pubkey,
        /// The creator's counter. It is a PDA seed.
        pub nonce: u64,
        /// PDA bump seed.
        pub bump: u8,
        /// The decimal places of `val`.
        pub decimals: u8,
        /// The pair name, for example `ETH/USD`.
        pub name: String,
    }

    /// Parses a router account. It checks the owner and the discriminator.
    pub fn router(data: &[u8], owner: &Pubkey) -> Result<Router, ReadError> {
        if owner != &VAL_CONSUMER_ROUTER_ID {
            return Err(ReadError::InvalidOwner);
        }
        if data.len() < ROUTER_FIXED_END || data[..8] != ROUTER_DISCRIMINATOR {
            return Err(ReadError::InvalidRoute);
        }
        Ok(Router {
            wat: data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap(),
            val: u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap()),
            age: u64::from_le_bytes(data[AGE_OFFSET..PREFIX_END].try_into().unwrap()),
            consumer_program: Pubkey::new_from_array(
                data[ROUTER_PROGRAM..ROUTER_CONSUMER].try_into().unwrap(),
            ),
            consumer: Pubkey::new_from_array(
                data[ROUTER_CONSUMER..ROUTER_CREATOR].try_into().unwrap(),
            ),
            creator: Pubkey::new_from_array(data[ROUTER_CREATOR..ROUTER_NONCE].try_into().unwrap()),
            nonce: u64::from_le_bytes(data[ROUTER_NONCE..ROUTER_BUMP].try_into().unwrap()),
            bump: data[ROUTER_BUMP],
            decimals: data[ROUTER_DECIMALS],
            name: {
                let len =
                    u32::from_le_bytes(data[ROUTER_NAME_LEN..ROUTER_FIXED_END].try_into().unwrap())
                        as usize;
                let end = ROUTER_FIXED_END
                    .checked_add(len)
                    .filter(|e| *e <= data.len())
                    .ok_or(ReadError::InvalidRoute)?;
                String::from_utf8(data[ROUTER_FIXED_END..end].to_vec())
                    .map_err(|_| ReadError::InvalidRoute)?
            },
        })
    }

    /// Parses the val/age prefix of a consumer account. `linked_program` must
    /// own it. It fails while the consumer holds no value.
    ///
    /// Use it to read a consumer directly. In a migration, this compares a new
    /// consumer with the linked one before the change.
    pub fn store(
        data: &[u8],
        owner: &Pubkey,
        linked_program: &Pubkey,
    ) -> Result<ValueAge, ReadError> {
        if owner != linked_program {
            return Err(ReadError::InvalidOwner);
        }
        if data.len() < PREFIX_END {
            return Err(ReadError::NotValAgeStore);
        }
        let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
        let age = u64::from_le_bytes(data[AGE_OFFSET..PREFIX_END].try_into().unwrap());
        if age == 0 {
            return Err(ReadError::NoValue);
        }
        Ok(ValueAge { val, age })
    }

    /// The `wat` of a val/age account: a router or a consumer. After a
    /// migration the two can differ. The router's `wat` is the stable one for
    /// a client.
    pub fn wat(data: &[u8]) -> Result<[u8; 32], ReadError> {
        if data.len() < PREFIX_END {
            return Err(ReadError::NotValAgeStore);
        }
        Ok(data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap())
    }

    /// Parses the return data of a `read_with_age` CPI. Borsh writes it as
    /// `val u128 LE ++ age u64 LE`.
    pub fn value_age(data: &[u8]) -> Result<ValueAge, ReadError> {
        if data.len() < 24 {
            return Err(ReadError::BadReturnData);
        }
        Ok(ValueAge {
            val: u128::from_le_bytes(data[..16].try_into().unwrap()),
            age: u64::from_le_bytes(data[16..24].try_into().unwrap()),
        })
    }
}

// These tests compare the constants above with the real program crates. The
// crates are dev-dependencies. A user of this SDK does not get them.
#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};

    fn account_bytes<T: AnchorSerialize>(disc: &[u8], value: &T) -> Vec<u8> {
        let mut data = disc.to_vec();
        value.serialize(&mut data).unwrap();
        data
    }

    fn a_router() -> uscribe_single_val_router::Router {
        uscribe_single_val_router::Router {
            wat: [7u8; 32],
            val: 3000u128 * 10u128.pow(18),
            age: 1_784_620_000,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 5,
            bump: 254,
            decimals: 18,
            name: "ETH/USD".into(),
        }
    }

    /// Builds a router account the way the program writes it, at its own PDA.
    fn router_account(val: u128, age: u64) -> (Pubkey, Vec<u8>) {
        let creator = Pubkey::new_unique();
        let nonce = 11u64;
        let (key, bump) = Pubkey::find_program_address(
            &[ROUTER_SEED, creator.as_ref(), &nonce.to_le_bytes()],
            &VAL_CONSUMER_ROUTER_ID,
        );
        let router = uscribe_single_val_router::Router {
            wat: [3u8; 32],
            val,
            age,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator,
            nonce,
            bump,
            decimals: 18,
            name: "ETH/USD".into(),
        };
        (
            key,
            account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router),
        )
    }

    /// `read` gives the value of a router account at its own PDA.
    #[test]
    fn read_accepts_a_router_at_its_own_pda() {
        let (key, mut data) = router_account(42 * 10u128.pow(18), 1_784_620_000);
        let mut lamports = 1u64;
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut data,
            &VAL_CONSUMER_ROUTER_ID,
            false,
        );
        assert_eq!(
            read(&info).unwrap(),
            ValueAge {
                val: 42 * 10u128.pow(18),
                age: 1_784_620_000
            }
        );
    }

    /// A different program must not own the account.
    #[test]
    fn read_rejects_a_foreign_owner() {
        let (key, mut data) = router_account(1, 2);
        let mut lamports = 1u64;
        let other = Pubkey::new_unique();
        let info = AccountInfo::new(&key, false, false, &mut lamports, &mut data, &other, false);
        assert_eq!(read(&info), Err(ReadError::InvalidOwner));
    }

    /// The bytes can be correct while the address is not the PDA of the seeds
    /// inside them. `read` refuses that account.
    #[test]
    fn read_rejects_an_address_that_is_not_the_pda() {
        let (_, mut data) = router_account(1, 2);
        let wrong = Pubkey::new_unique();
        let mut lamports = 1u64;
        let info = AccountInfo::new(
            &wrong,
            false,
            false,
            &mut lamports,
            &mut data,
            &VAL_CONSUMER_ROUTER_ID,
            false,
        );
        assert_eq!(read(&info), Err(ReadError::WrongRoute));
    }

    /// A router with no value gives `NoValue`, not a zero price.
    #[test]
    fn read_rejects_a_router_with_no_value() {
        let (key, mut data) = router_account(0, 0);
        let mut lamports = 1u64;
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut data,
            &VAL_CONSUMER_ROUTER_ID,
            false,
        );
        assert_eq!(read(&info), Err(ReadError::NoValue));
    }

    /// `read_via_cpi` checks the program account before it makes the CPI.
    #[test]
    fn read_via_cpi_rejects_a_program_that_is_not_the_router() {
        let not_router = Pubkey::new_unique();
        let key = Pubkey::new_unique();
        let (mut l1, mut l2) = (1u64, 1u64);
        let (mut d1, mut d2) = (vec![], vec![]);
        let program = AccountInfo::new(
            &not_router,
            false,
            false,
            &mut l1,
            &mut d1,
            &not_router,
            true,
        );
        let router = AccountInfo::new(
            &key,
            false,
            false,
            &mut l2,
            &mut d2,
            &VAL_CONSUMER_ROUTER_ID,
            false,
        );
        assert_eq!(
            read_via_cpi(&program, &router),
            Err(ReadError::WrongProgram)
        );
    }

    #[test]
    fn router_discriminator_matches() {
        assert_eq!(
            uscribe_single_val_router::Router::DISCRIMINATOR,
            ROUTER_DISCRIMINATOR
        );
    }

    #[test]
    fn router_id_matches() {
        assert_eq!(uscribe_single_val_router::ID, VAL_CONSUMER_ROUTER_ID);
    }

    /// The consumer builds the `pull` CPI by hand. Thus its discriminator
    /// must stay equal to the router's.
    #[test]
    fn pull_discriminator_matches() {
        assert_eq!(
            uscribe_single_val_router::instruction::Pull::DISCRIMINATOR,
            uscribe_single_val_consumer::PULL_DISCRIMINATOR
        );
    }

    #[test]
    fn decimals_match_the_router() {
        assert_eq!(uscribe_single_val_router::Router::DECIMALS, VAL_DECIMALS);
    }

    #[test]
    fn read_with_age_discriminator_matches() {
        assert_eq!(
            uscribe_single_val_router::instruction::ReadWithAge::DISCRIMINATOR,
            READ_WITH_AGE_DISCRIMINATOR
        );
    }

    #[test]
    fn value_age_return_encoding_matches() {
        let expected = uscribe_single_val_router::ValueAge {
            val: 42u128 << 90,
            age: 1_784_620_000,
        };
        let data = borsh::to_vec(&expected).unwrap();
        let parsed = parse::value_age(&data).unwrap();
        assert_eq!(parsed.val, expected.val);
        assert_eq!(parsed.age, expected.age);
    }

    #[test]
    fn router_layout_matches() {
        let router = a_router();
        let data = account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router);
        // The name comes last, thus the account is longer by its bytes.
        assert_eq!(data.len(), ROUTER_FIXED_END + router.name.len());
        let parsed = parse::router(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
        assert_eq!(parsed.wat, router.wat);
        assert_eq!(parsed.val, router.val);
        assert_eq!(parsed.age, router.age);
        assert_eq!(parsed.consumer_program, router.consumer_program);
        assert_eq!(parsed.consumer, router.consumer);
        assert_eq!(parsed.creator, router.creator);
        assert_eq!(parsed.nonce, router.nonce);
        assert_eq!(parsed.bump, router.bump);
        assert_eq!(parsed.decimals, router.decimals);
        assert_eq!(parsed.name, router.name);
    }

    /// A reader that holds the router account alone can still say which pair
    /// it is, and at what scale. `wat` is a hash, thus it cannot give this.
    #[test]
    fn a_router_names_its_pair() {
        let mut router = a_router();
        router.name = "BTC/USD".into();
        let data = account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router);
        let parsed = parse::router(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
        assert_eq!(parsed.name, "BTC/USD");
        assert_eq!(parsed.decimals, VAL_DECIMALS);
    }

    /// A router and a consumer store expose the same `wat ++ val ++ age`
    /// prefix, so one parser reads either.
    #[test]
    fn router_and_store_share_the_val_age_abi() {
        let router = a_router();
        let router_data = account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router);

        let store = uscribe_single_val_consumer::Consumer {
            wat: router.wat,
            val: router.val,
            age: router.age,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: uscribe_single_val_router::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 3,
            bump: 255,
            decimals: 18,
            offboarded: false,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://demo".into(),
        };
        let store_data =
            account_bytes(uscribe_single_val_consumer::Consumer::DISCRIMINATOR, &store);

        let owner = Pubkey::new_unique();
        let from_store = parse::store(&store_data, &owner, &owner).unwrap();
        let from_router = parse::store(&router_data, &owner, &owner).unwrap();
        assert_eq!(from_store, from_router);
        assert_eq!(
            from_store,
            ValueAge {
                val: router.val,
                age: router.age
            }
        );
        assert_eq!(
            parse::wat(&router_data).unwrap(),
            parse::wat(&store_data).unwrap()
        );
    }

    #[test]
    fn no_value_and_bad_owner_rejected() {
        let mut data = vec![0u8; PREFIX_END];
        let owner = Pubkey::new_unique();
        assert_eq!(parse::store(&data, &owner, &owner), Err(ReadError::NoValue));
        data[AGE_OFFSET] = 1;
        let other = Pubkey::new_unique();
        assert_eq!(
            parse::store(&data, &owner, &other),
            Err(ReadError::InvalidOwner)
        );
    }
}

// The parsers read account data that nobody can trust. Thus they must never
// panic, and they must read back anything the programs write.
#[cfg(test)]
mod proptests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};
    use proptest::prelude::*;

    fn store_bytes(wat: [u8; 32], val: u128, age: u64) -> Vec<u8> {
        let store = uscribe_single_val_consumer::Consumer {
            wat,
            val,
            age,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: uscribe_single_val_router::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
            decimals: 18,
            offboarded: false,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://p".into(),
        };
        let mut data = uscribe_single_val_consumer::Consumer::DISCRIMINATOR.to_vec();
        store.serialize(&mut data).unwrap();
        data
    }

    fn router_bytes(wat: [u8; 32], val: u128, age: u64) -> Vec<u8> {
        let router = uscribe_single_val_router::Router {
            wat,
            val,
            age,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
            decimals: 18,
            name: "ETH/USD".into(),
        };
        let mut data = uscribe_single_val_router::Router::DISCRIMINATOR.to_vec();
        router.serialize(&mut data).unwrap();
        data
    }

    proptest! {
        /// Arbitrary bytes from an arbitrary account must never panic the
        /// parsers. They give a value or a `ReadError`.
        #[test]
        fn parsers_never_panic(data in prop::collection::vec(any::<u8>(), 0..200), which in 0..4u8) {
            let owner = Pubkey::new_unique();
            match which {
                0 => { let _ = parse::router(&data, &owner); }
                1 => { let _ = parse::store(&data, &owner, &owner); }
                2 => { let _ = parse::value_age(&data); }
                _ => { let _ = parse::wat(&data); }
            }
        }

        /// A conforming store round-trips through the val/age prefix for any
        /// value, including the extremes.
        #[test]
        fn val_age_round_trips(wat: [u8; 32], val: u128, age in 1u64..=u64::MAX) {
            let data = store_bytes(wat, val, age);
            let owner = Pubkey::new_unique();
            prop_assert_eq!(parse::store(&data, &owner, &owner).unwrap(), ValueAge { val, age });
            prop_assert_eq!(parse::wat(&data).unwrap(), wat);
        }

        /// `age == 0` means "never poked" at every value, and a store owned by
        /// anyone but the linked program is refused however valid its bytes.
        #[test]
        fn unpoked_and_misowned_stores_are_refused(wat: [u8; 32], val: u128) {
            let owner = Pubkey::new_unique();
            let unpoked = store_bytes(wat, val, 0);
            prop_assert_eq!(parse::store(&unpoked, &owner, &owner), Err(ReadError::NoValue));

            let poked = store_bytes(wat, val, 1);
            let other = Pubkey::new_unique();
            prop_assert_eq!(parse::store(&poked, &owner, &other), Err(ReadError::InvalidOwner));
        }

        /// Any router the router can write parses back field-for-field, mirror
        /// included, and its PDA derivation is a pure function of `index`.
        #[test]
        fn router_round_trips(wat: [u8; 32], val: u128, age: u64, nonce: u64, bump: u8) {
            let router = uscribe_single_val_router::Router {
                wat, val, age,
                consumer_program: Pubkey::new_unique(),
                consumer: Pubkey::new_unique(),
                creator: Pubkey::new_unique(),
                nonce,
                bump,
                decimals: 18,
                name: "ETH/USD".into(),
            };
            let mut data = uscribe_single_val_router::Router::DISCRIMINATOR.to_vec();
            router.serialize(&mut data).unwrap();

            let parsed = parse::router(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
            prop_assert_eq!(parsed.wat, router.wat);
            prop_assert_eq!(parsed.val, router.val);
            prop_assert_eq!(parsed.age, router.age);
            prop_assert_eq!(parsed.consumer_program, router.consumer_program);
            prop_assert_eq!(parsed.consumer, router.consumer);
            prop_assert_eq!(parsed.creator, router.creator);
            prop_assert_eq!(parsed.nonce, router.nonce);
            prop_assert_eq!(parsed.bump, router.bump);
        }

        /// The val/age prefix reads the same from a router and a consumer.
        /// Thus one parser reads both.
        #[test]
        fn router_and_store_prefixes_agree(wat: [u8; 32], val: u128, age in 1u64..=u64::MAX) {
            let owner = Pubkey::new_unique();
            let from_router = parse::store(&router_bytes(wat, val, age), &owner, &owner);
            let from_store = parse::store(&store_bytes(wat, val, age), &owner, &owner);
            prop_assert_eq!(from_router, from_store);
            prop_assert_eq!(parse::wat(&router_bytes(wat, val, age)).unwrap(), wat);
        }

        /// An account is a router only when the router program owns it and
        /// the discriminator agrees. No other bytes can imitate one.
        #[test]
        fn router_rejects_wrong_owner_or_discriminator(
            data in prop::collection::vec(any::<u8>(), ROUTER_FIXED_END..200),
            disc: [u8; 8],
        ) {
            let mut good = data.clone();
            good[..8].copy_from_slice(&ROUTER_DISCRIMINATOR);
            prop_assert_eq!(parse::router(&good, &Pubkey::new_unique()), Err(ReadError::InvalidOwner));

            prop_assume!(disc != ROUTER_DISCRIMINATOR);
            let mut bad = data;
            bad[..8].copy_from_slice(&disc);
            prop_assert_eq!(parse::router(&bad, &VAL_CONSUMER_ROUTER_ID), Err(ReadError::InvalidRoute));
        }

        /// `ValueAge` return data survives the CPI encoding at any value.
        #[test]
        fn value_age_return_data_round_trips(val: u128, age: u64) {
            let encoded = borsh::to_vec(&uscribe_single_val_router::ValueAge { val, age }).unwrap();
            prop_assert_eq!(parse::value_age(&encoded).unwrap(), ValueAge { val, age });
        }

        /// Truncated return data errors instead of reading past the end.
        #[test]
        fn short_return_data_is_refused(len in 0usize..24) {
            prop_assert_eq!(parse::value_age(&vec![0u8; len]), Err(ReadError::BadReturnData));
        }
    }
}
