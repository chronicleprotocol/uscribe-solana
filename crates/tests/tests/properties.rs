//! Property tests against the deployed programs, on LiteSVM.
//!
//! An SVM per case is slow. Thus each test runs few cases. They cover shapes
//! of input that an example test fixes by hand: any value, any set of
//! signers, any split of the batches, and any bad payload.

use proptest::prelude::*;
use solana_sdk::signature::Signer;
use uscribe_tests::*;

/// A LiteSVM case takes about 100 ms. Keep the count small.
fn cases(n: u32) -> ProptestConfig {
    ProptestConfig { cases: n, ..ProptestConfig::default() }
}

proptest! {
    #![proptest_config(cases(24))]

    /// Each `(age, val)` of the poke ABI goes through the full path and
    /// reads back byte for byte. The path is: abi-encode, sign, accumulate,
    /// finalize, CPI, write. `age` is a uint48 and `val` is a uint128.
    #[test]
    fn any_poke_value_round_trips(age in 1u64..=0xffff_ffff_ffffu64, val: u128) {
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        env.poke_with(&consumer, PokeArgs::new(age, val)).unwrap();

        let store: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
        prop_assert_eq!(store.val, val);
        prop_assert_eq!(store.age, age);
    }

    /// The age must move forward. A second poke at or below the age fails.
    /// A poke above it lands.
    #[test]
    fn age_is_strictly_monotonic(first in 2u64..1_000_000, delta in 0u64..1000) {
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        env.poke_with(&consumer, PokeArgs::new(first, E18)).unwrap();

        let older = first.saturating_sub(delta);
        assert_err(env.poke_with(&consumer, PokeArgs::new(older, 2 * E18)), "StaleMessage");

        env.poke_with(&consumer, PokeArgs::new(first + 1 + delta, 3 * E18)).unwrap();
        prop_assert_eq!(env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address).age, first + 1 + delta);
    }

    /// The payload must use either the 64-byte ABI encoding or snooper's
    /// 20-byte tight encoding. Any other length fails.
    #[test]
    fn malformed_payloads_are_rejected(
        len in 0usize..80,
        bytes in prop::collection::vec(any::<u8>(), 80),
    ) {
        prop_assume!(len != 64 && len != 20);
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        let age = env.next_age();
        let args = PokeArgs {
            payload: Some(bytes[..len].to_vec()),
            ..PokeArgs::new(age, E18)
        };
        assert_err(env.poke_with(&consumer, args), "BadPayload");
    }

    /// A non-zero padding byte in either word fails, as Solidity's
    /// `abi.decode` does. Thus no poke can cut the value the validators
    /// signed into a different one.
    #[test]
    fn dirty_payload_padding_is_rejected(index in 0usize..48, byte in 1u8..=u8::MAX) {
        // Bytes 0..26 pad the uint48 age; 32..48 pad the uint128 val.
        prop_assume!(index < 26 || (32..48).contains(&index));
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        let age = env.next_age();
        let mut payload = encode_poke_data(age, E18);
        payload[index] = byte;
        let args = PokeArgs { payload: Some(payload), ..PokeArgs::new(age, E18) };
        assert_err(env.poke_with(&consumer, args), "BadPayload");
    }
}

proptest! {
    #![proptest_config(cases(12))]

    /// The scratch records each different signer, whatever way the relayer
    /// splits the accumulate calls. Finalize passes when the count reaches
    /// `bar`.
    #[test]
    fn accumulation_counts_distinct_signers_however_batched(
        signer_count in 1usize..=8,
        bar in 1u8..=8,
        batch in 1usize..=4,
    ) {
        let mut env = Env::new();
        env.validators = gen_validators(8);
        env.init_verifier(env.verifier_owner.pubkey(), bar).unwrap();
        env.init_val_factory(env.factory_owner.pubkey()).unwrap();
        env.init_router_factory(env.factory_owner.pubkey()).unwrap();
        let addrs: Vec<[u8; 20]> = env.validators.iter().map(|v| v.addr).collect();
        env.lift(&addrs).unwrap();

        let consumer = env.create_consumer("ETH/USD");
        let (age, val) = (1_000_000u64, 3000 * E18);
        let payload = encode_poke_data(age, val);
        let proof_uri = "ipfs://proof".to_string();
        let digest = digest_of(&consumer.wat, &payload, &proof_uri);

        env.poke_open(consumer.wat, digest).unwrap();
        let sigs: Vec<_> =
            env.validators[..signer_count].iter().map(|v| v.sign(&digest)).collect();
        for chunk in sigs.chunks(batch) {
            env.poke_accumulate(consumer.wat, chunk.to_vec()).unwrap();
        }

        let scratch: verifier::PokeScratch =
            env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &consumer.wat));
        prop_assert_eq!(scratch.signer_count() as usize, signer_count);

        let finalize = env.poke_finalize(consumer.address, consumer.wat, payload, proof_uri);
        if signer_count >= bar as usize {
            prop_assert!(finalize.is_ok(), "{signer_count} signers should satisfy bar {bar}");
            prop_assert_eq!(env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address).age, age);
        } else {
            assert_err(finalize, "BarNotReached");
        }
    }

    /// A signature from a key that is not in the registry always fails.
    #[test]
    fn unlifted_signers_are_always_refused(intruders in 1usize..=3) {
        let mut env = Env::bootstrapped();
        let wat = wat_of("ETH/USD");
        let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
        env.poke_open(wat, digest).unwrap();
        let sigs: Vec<_> = gen_validators(intruders).iter().map(|v| v.sign(&digest)).collect();
        // The signatures are good, thus they recover. They fail because of
        // who signed them, not how.
        assert_err(env.poke_accumulate(wat, sigs), "UnknownValidator");
    }

    /// A consumer keeps only what the validators signed. A poke with a
    /// payload that does not match the digest cannot land.
    #[test]
    fn substituted_payloads_never_land(signed_val: u128, swapped_val: u128) {
        prop_assume!(signed_val != swapped_val);
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        let age = env.next_age();

        // Sign one value and send another. The digest does not match the
        // signatures. Thus accumulate refuses them.
        let signed_payload = encode_poke_data(age, signed_val);
        let signed_digest = digest_of(&consumer.wat, &signed_payload, "ipfs://proof");
        let sigs = vec![env.validators[0].sign(&signed_digest)];
        let args = PokeArgs {
            payload: Some(encode_poke_data(age, swapped_val)),
            sigs: Some(sigs),
            ..PokeArgs::new(age, swapped_val)
        };
        // Recovery passes. Over the digest that was sent, it gives a
        // different address, which is not in the registry.
        assert_err(env.poke_with(&consumer, args), "UnknownValidator");
        prop_assert_eq!(env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address).age, 0);
    }
}
