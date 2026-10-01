//! Property tests.

use proptest::prelude::*;
use solana_sdk::signature::Signer;
use uscribe_tests::*;

/// A LiteSVM case takes about 100 ms. Keep the count small.
fn cases(n: u32) -> ProptestConfig {
    ProptestConfig {
        cases: n,
        ..ProptestConfig::default()
    }
}

fn age_of(env: &Env, consumer: &Consumer) -> u64 {
    env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
        .age
}

proptest! {
    #![proptest_config(cases(24))]

    #[test]
    fn prop_poke_round_trips_any_value(age in 1u64..=0xffff_ffff_ffffu64, val: u128) {
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        // The age may be no more than `MAX_AGE_AHEAD` past the clock, so put
        // the clock where the validators signed.
        env.set_now(age);
        env.poke_with(&consumer, PokeArgs::new(age, val)).unwrap();

        let store: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
        prop_assert_eq!(store.val, val);
        prop_assert_eq!(store.age, age);
    }

    #[test]
    fn prop_poke_age_is_strictly_monotonic(
        first in 2u64..=0xffff_ffff_fffeu64,
        delta in 0u64..1000,
    ) {
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        env.set_now(first);
        env.poke_with(&consumer, PokeArgs::new(first, E18)).unwrap();

        // Monotonicity is checked before the clock bound, so an older age is
        // refused as stale whatever the clock says.
        let older = first.saturating_sub(delta);
        assert_err(env.poke_with(&consumer, PokeArgs::new(older, 2 * E18)), "StaleMessage");
        prop_assert_eq!(age_of(&env, &consumer), first);

        // Stay inside the uint48 the ABI encodes.
        let newer = first.saturating_add(1 + delta).min(0xffff_ffff_ffff);
        env.set_now(newer);
        env.poke_with(&consumer, PokeArgs::new(newer, 3 * E18)).unwrap();
        prop_assert_eq!(age_of(&env, &consumer), newer);
    }

    #[test]
    fn prop_poke_fails_if_the_payload_is_not_64_bytes(
        len in prop_oneof![0usize..64, 65usize..80],
        bytes in prop::collection::vec(any::<u8>(), 80),
    ) {
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        let age = env.next_age();
        let args = PokeArgs {
            payload: Some(bytes[..len].to_vec()),
            ..PokeArgs::new(age, E18)
        };
        assert_err(env.poke_with(&consumer, args), "BadPayload");
    }

    /// Bytes 0..26 pad the uint48 age; 32..48 pad the uint128 val.
    #[test]
    fn prop_poke_fails_if_the_payload_padding_is_dirty(
        index in prop_oneof![0usize..26, 32usize..48],
        byte in 1u8..=u8::MAX,
    ) {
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

    #[test]
    fn prop_poke_accumulate_counts_signers_however_batched(
        signer_count in 1usize..=8,
        bar in 1u8..=8,
        batch in 1usize..=4,
    ) {
        let mut env = Env::bootstrapped_with(bar, 8);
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

        let scratch: uscribe_verifier::PokeScratch =
            env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &consumer.wat));
        prop_assert_eq!(scratch.signer_count() as usize, signer_count);

        let finalize = env.poke_finalize(&consumer, consumer.wat, payload, proof_uri);
        if signer_count >= bar as usize {
            prop_assert!(finalize.is_ok(), "{signer_count} signers should satisfy bar {bar}");
            prop_assert_eq!(age_of(&env, &consumer), age);
        } else {
            assert_err(finalize, "BarNotReached");
        }
    }

    #[test]
    fn prop_poke_accumulate_fails_if_a_signer_repeats(
        signer_count in 1usize..=6,
        repeat in 0usize..6,
        same_call in any::<bool>(),
    ) {
        let repeat = repeat % signer_count;
        let mut env = Env::bootstrapped_with(1, 8);
        let wat = wat_of("ETH/USD");
        let digest = digest_of(&wat, &encode_poke_data(1, E18), "ipfs://p");
        env.poke_open(wat, digest).unwrap();

        let sigs: Vec<_> =
            env.validators[..signer_count].iter().map(|v| v.sign(&digest)).collect();
        let again = sigs[repeat];

        if same_call {
            let mut batch = sigs.clone();
            batch.push(again);
            assert_err(env.poke_accumulate(wat, batch), "DuplicateSigner");
        } else {
            env.poke_accumulate(wat, sigs).unwrap();
            assert_err(env.poke_accumulate(wat, vec![again]), "DuplicateSigner");
        }

        // The failed call wrote nothing.
        let scratch: uscribe_verifier::PokeScratch =
            env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &wat));
        let expected = if same_call { 0 } else { signer_count };
        prop_assert_eq!(scratch.signer_count() as usize, expected);
    }

    #[test]
    fn prop_poke_accumulate_fails_if_a_signer_is_not_lifted(
        lifted in 0usize..=3,
        intruders in 1usize..=3,
        seed in 0usize..64,
    ) {
        let mut env = Env::bootstrapped_with(1, 4);
        let wat = wat_of("ETH/USD");
        let digest = digest_of(&wat, &encode_poke_data(1, E18), "ipfs://p");
        env.poke_open(wat, digest).unwrap();

        let mut sigs: Vec<_> =
            env.validators[..lifted].iter().map(|v| v.sign(&digest)).collect();
        // Interleave the intruders through the good signatures.
        for (i, v) in gen_validators(intruders).iter().enumerate() {
            let at = (seed + i) % (sigs.len() + 1);
            sigs.insert(at, v.sign(&digest));
        }

        assert_err(env.poke_accumulate(wat, sigs), "UnknownValidator");

        // The batch is all or nothing: the lifted signers in it did not land.
        let scratch: uscribe_verifier::PokeScratch =
            env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &wat));
        prop_assert_eq!(scratch.signer_count(), 0);
    }

    #[test]
    fn prop_poke_fails_if_the_payload_is_substituted(signed_val: u128, swapped_val: u128) {
        prop_assume!(signed_val != swapped_val);
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        let age = env.next_age();

        // Sign one value and send another.
        let signed_payload = encode_poke_data(age, signed_val);
        let signed_digest = digest_of(&consumer.wat, &signed_payload, "ipfs://proof");
        let sigs = vec![env.validators[0].sign(&signed_digest)];
        let args = PokeArgs {
            payload: Some(encode_poke_data(age, swapped_val)),
            sigs: Some(sigs),
            ..PokeArgs::new(age, swapped_val)
        };
        // Recovery gives a different address, which is not in the registry.
        assert_err(env.poke_with(&consumer, args), "UnknownValidator");
        prop_assert_eq!(age_of(&env, &consumer), 0);
    }
}

proptest! {
    #![proptest_config(cases(24))]

    #[test]
    fn prop_proof_uri_is_bounded_by_bytes(len in 0usize..=300, wide: bool) {
        let mut env = Env::bootstrapped();
        let consumer = env.create_consumer("ETH/USD");
        let age = env.next_age();
        let unit = if wide { "é" } else { "i" };
        let mut uri = String::new();
        while uri.len() + unit.len() <= len {
            uri.push_str(unit);
        }
        let res = env.poke_with(&consumer, PokeArgs {
            proof_uri: Some(uri.clone()),
            ..PokeArgs::new(age, E18)
        });
        if uri.len() <= uscribe_single_val_consumer::MAX_LEN_PROOF_URI {
            res.unwrap();
            prop_assert_eq!(env.consumer_state(&consumer).proof_uri, uri);
        } else {
            assert_err(res, "ProofUriTooLong");
        }
    }

    #[test]
    fn prop_consumer_name_is_bounded_by_bytes(len in 0usize..=160) {
        let mut env = Env::bootstrapped();
        let payer = env.payer.insecure_clone();
        let router = env.create_router("aux");
        let name = "n".repeat(len);
        let res = env.create_consumer_as(&payer, &name, 7_000 + len as u64, router);
        if (1..=uscribe_single_val_consumer::MAX_LEN_NAME).contains(&len) {
            res.unwrap();
        } else {
            assert_err(res, "BadName");
        }
    }
}
