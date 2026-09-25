//! Scratch accumulation tests: pokes whose signature count exceeds what one
//! transaction can carry, about 12 in a 1232-byte packet, up to the
//! all 256 registry slots signing with `bar = 255` (`bar` is a `u8`).

use solana_sdk::signature::Signer;
use uscribe_tests::*;

/// Real transactions fit ~12 ECDSA signatures (65 bytes each); tests batch at
/// the same size so the flow mirrors mainnet exactly.
const SIGS_PER_TX: usize = 12;

fn accumulate_all(env: &mut Env, wat: [u8; 32], sigs: &[verifier::crypto::Signature]) {
    for batch in sigs.chunks(SIGS_PER_TX) {
        env.poke_accumulate(wat, batch.to_vec()).unwrap();
    }
}

/// The headline test: every one of the 256 registry slots holds a validator,
/// `bar = 255`, the largest a `u8` holds, and all 256 sign. It takes 22
/// realistic transactions, then finalized as a single poke.
#[test]
fn poke_accumulate_holds_256_signatures_at_max_bar() {
    let mut env = Env::new();
    env.validators = gen_validators(256);

    env.init_verifier(env.verifier_owner.pubkey(), 255).unwrap();
    env.init_val_factory().unwrap();
    env.init_router_factory(env.factory_owner.pubkey()).unwrap();

    // Lift all 256 validators in transaction-sized batches.
    let addrs: Vec<[u8; 20]> = env.validators.iter().map(|v| v.addr).collect();
    for batch in addrs.chunks(32) {
        env.lift(batch).unwrap();
    }

    let consumer = env.create_consumer("ETH/USD");
    let (age, val) = (1_000_000u64, 3000 * E18);
    let payload = encode_poke_data(age, val);
    let proof_uri = "ipfs://max-bar-proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    env.poke_open(consumer.wat, digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    assert_eq!(sigs.len(), 256);
    accumulate_all(&mut env, consumer.wat, &sigs);

    let pda = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);
    let scratch: verifier::PokeScratch = env.fetch(&pda);
    assert_eq!(scratch.signer_count(), 256);
    assert_eq!(scratch.bloom, [u64::MAX; 4]); // every registry bit set

    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();

    let store: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
    assert_eq!(store.val, val);
    assert_eq!(store.age, age);

    // Finalizing leaves the scratch in place: the relayer reuses it for the
    // next poke of this consumer rather than paying rent again.
    assert!(
        env.svm.get_account(&pda).is_some_and(|a| a.lamports > 0),
        "the scratch must survive finalize"
    );
}

#[test]
fn poke_finalize_fails_below_bar_then_passes_at_bar() {
    let mut env = Env::bootstrapped(); // 2 validators, bar = 1
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    env.poke_open(consumer.wat, digest).unwrap();
    let sig0 = env.validators[0].sign(&digest);
    env.poke_accumulate(consumer.wat, vec![sig0]).unwrap();
    assert_err(
        env.poke_finalize(&consumer, consumer.wat, payload.clone(), proof_uri.clone()),
        "BarNotReached",
    );

    let sig1 = env.validators[1].sign(&digest);
    env.poke_accumulate(consumer.wat, vec![sig1]).unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
            .age,
        1_000_000
    );
}

#[test]
fn poke_accumulate_fails_if_a_signer_repeats() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    env.poke_open(wat, digest).unwrap();
    let sig = env.validators[0].sign(&digest);
    env.poke_accumulate(wat, vec![sig]).unwrap();
    assert_err(env.poke_accumulate(wat, vec![sig]), "DuplicateSigner");
}

/// The syscall accepts a high `s`. Thus each signature has a second valid
/// form, `(r, n - s, v')`. Both recover to the same address. The scratch
/// counts that address once, so a malleated pair cannot raise the count to
/// `bar`.
#[test]
fn poke_accumulate_does_not_count_a_malleated_signature_twice() {
    let mut env = Env::bootstrapped_with(2, 2);
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    let low = env.validators[0].sign(&digest);
    let high = malleate(&low);
    assert_ne!(low, high);
    assert_eq!(low.r, high.r);

    // Both forms are real signatures from validator 0. Each lands alone.
    env.poke_open(wat, digest).unwrap();
    env.poke_accumulate(wat, vec![high]).unwrap();
    let scratch = |env: &Env| -> verifier::PokeScratch {
        env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &wat))
    };
    assert_eq!(scratch(&env).signer_count(), 1);

    // The pair in a later call: the second form is the same signer.
    assert_err(env.poke_accumulate(wat, vec![low]), "DuplicateSigner");
    assert_eq!(scratch(&env).signer_count(), 1);

    // The pair in one call: the batch is all or nothing, so nothing lands.
    env.poke_open(wat, digest).unwrap();
    assert_err(env.poke_accumulate(wat, vec![low, high]), "DuplicateSigner");
    assert_eq!(scratch(&env).signer_count(), 0);

    // With `bar = 2`, one key in two forms cannot finalize.
    env.poke_accumulate(wat, vec![low]).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    assert_err(
        env.poke_finalize(&consumer, wat, encode_poke_data(1, 1), "ipfs://p".into()),
        "BarNotReached",
    );
}

#[test]
fn poke_accumulate_fails_if_the_signer_is_not_a_validator() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    env.poke_open(wat, digest).unwrap();
    let intruder = gen_validators(1).remove(0); // never lifted
    assert_err(
        env.poke_accumulate(wat, vec![intruder.sign(&digest)]),
        "UnknownValidator",
    );
}

#[test]
fn poke_accumulate_fails_if_the_registry_changed() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    env.poke_open(consumer.wat, digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.poke_accumulate(consumer.wat, sigs.clone()).unwrap();

    // Dropping a validator bumps the registry revision: the accumulated
    // signatures (which may include the dropped validator's) no longer count.
    let dropped = env.validators[0].addr[0];
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![dropped]).unwrap();

    assert_err(
        env.poke_accumulate(consumer.wat, vec![sigs[1]]),
        "StaleScratch",
    );
    assert_err(
        env.poke_finalize(&consumer, consumer.wat, payload, proof_uri),
        "StaleScratch",
    );
}

#[test]
fn poke_finalize_fails_if_the_message_does_not_match() {
    let mut env = Env::bootstrapped(); // bar = 1
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    // Finalizing a different message against this scratch must fail. The
    // A scratch belongs to one `(payer, wat)` pair. Thus the call reaches
    // the digest check stands between a relayer and poking a message the
    // validators never signed.
    let other_payload = encode_poke_data(2_000_000, 42 * E18);
    let ix = solana_sdk::instruction::Instruction {
        program_id: verifier::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &verifier::accounts::PokeFinalize {
                config: verifier_config(),
                scratch: poke_scratch_pda(&env.payer.pubkey(), &consumer.wat),
                payer: env.payer.pubkey(),
                poke_authority: poke_authority_pda(&consumer.wat, &other_payload, &proof_uri),
                consumer_program: uscribe_single_val_consumer::ID,
                consumer: consumer.address,
            },
            None,
        ),
        data: anchor_lang::InstructionData::data(&verifier::instruction::PokeFinalize {
            wat: consumer.wat,
            payload: other_payload,
            proof_uri,
        }),
    };
    assert_err(env.send(ix, &[]), "ScratchDigestMismatch");
}

#[test]
fn poke_close_refunds_only_the_opener() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    env.poke_open(wat, digest).unwrap();

    // The PDA is seeded by the opener. A squatter who names this scratch
    // with their own key fails the seeds, and their own scratch does not
    // exist. Neither path closes or cancels this accumulation.
    let outsider = env.outsider.insecure_clone();
    let victim = poke_scratch_pda(&env.payer.pubkey(), &wat);
    let squat = solana_sdk::instruction::Instruction {
        program_id: verifier::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &verifier::accounts::PokeClose {
                scratch: victim,
                payer: outsider.pubkey(),
            },
            None,
        ),
        data: anchor_lang::InstructionData::data(&verifier::instruction::PokeClose {}),
    };
    assert_err(env.send(squat, &[&outsider]), "ConstraintSeeds");
    assert_err(env.poke_close_as(wat, &outsider), "AccountNotInitialized");

    let payer = env.payer.insecure_clone();
    let before = env.svm.get_balance(&payer.pubkey()).unwrap();
    env.poke_close_as(wat, &payer).unwrap();
    let closed = env
        .svm
        .get_account(&poke_scratch_pda(&env.payer.pubkey(), &wat))
        .is_none_or(|a| a.lamports == 0);
    assert!(closed, "scratch should be closed");
    assert!(env.svm.get_balance(&payer.pubkey()).unwrap() > before);
}

#[test]
fn poke_open_gives_each_opener_its_own_scratch() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    // Two relayers accumulate the same digest side by side: distinct PDAs, so
    // neither can squat, cancel, or finish the other's work.
    let squatter = env.outsider.insecure_clone();
    env.poke_open_as(consumer.wat, digest, &squatter).unwrap();
    let relayer = env.payer.insecure_clone();
    env.poke_open_as(consumer.wat, digest, &relayer).unwrap();
    assert_ne!(
        poke_scratch_pda(&squatter.pubkey(), &consumer.wat),
        poke_scratch_pda(&relayer.pubkey(), &consumer.wat)
    );

    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.poke_accumulate_as(consumer.wat, sigs, &relayer)
        .unwrap();

    // The squatter's own scratch is empty and useless to them.
    assert_err(
        env.poke_verify(consumer.wat, &squatter.pubkey()),
        "BarNotReached",
    );
    // Closing it cannot touch the relayer's accumulation.
    env.poke_close_as(consumer.wat, &squatter).unwrap();

    env.poke_verify(consumer.wat, &relayer.pubkey()).unwrap();
    env.poke_finalize_as(
        consumer.address,
        consumer.wat,
        payload,
        proof_uri,
        &relayer,
        Some(consumer.router),
    )
    .unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
            .age,
        1_000_000
    );
}

#[test]
fn poke_accumulate_survives_a_no_op_registry_write() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    env.poke_open(consumer.wat, digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.poke_accumulate(consumer.wat, sigs).unwrap();

    // Re-lifting an already-registered validator and dropping an empty slot
    // both change nothing, so neither may bump the revision and strand a poke
    // that is mid-flight.
    let addr = env.validators[0].addr;
    env.lift(&[addr]).unwrap();
    let owner = env.verifier_owner.insecure_clone();
    let empty_slot = (0..=255u8)
        .find(|id| env.verifier_cfg().validators[*id as usize] == [0u8; 20])
        .unwrap();
    env.drop_as(&owner, vec![empty_slot]).unwrap();

    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
            .age,
        1_000_000
    );
}

/// `bar` is not part of the registry. A write of the same bar, and a change
/// of it, both leave an open scratch valid. Finalize reads the bar of the
/// moment.
#[test]
fn poke_accumulate_survives_a_bar_write() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);

    env.poke_open(consumer.wat, digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.poke_accumulate(consumer.wat, sigs).unwrap();

    // The same bar again: a no-op. Then a real change. Neither strands the
    // poke, because neither moves the registry revision.
    env.set_bar(2).unwrap();
    env.set_bar(1).unwrap();
    env.poke_verify(consumer.wat, &env.payer.pubkey()).unwrap();

    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).age, 1_000_000);
}

#[test]
fn poke_verify_goes_stale_on_registry_change() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    let payer = env.payer.pubkey();
    env.poke_open(wat, digest).unwrap();
    env.poke_accumulate(wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    env.poke_verify(wat, &payer).unwrap();

    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![env.validators[1].addr[0]])
        .unwrap();
    assert_err(env.poke_verify(wat, &payer), "StaleScratch");
}

//------------------------------------------------------------------------------
// One scratch per (relayer, consumer)
/// Reopening wipes the previous accumulation.
///
/// This is what makes a persistent scratch safe: because the account is reused
/// across pokes, signatures gathered for an earlier message must not be able to
/// count toward a later one.
#[test]
fn poke_open_discards_the_signatures_from_before() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let pda = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);

    // Accumulate one signature for a first message.
    let first = digest_of(&consumer.wat, &encode_poke_data(1_000_000, E18), "ipfs://a");
    env.poke_open(consumer.wat, first).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&first)])
        .unwrap();
    assert_eq!(env.fetch::<verifier::PokeScratch>(&pda).signer_count(), 1);

    // Reopening for a second message resets the count, the signer set and the
    // digest. The first signature is gone.
    let second = digest_of(
        &consumer.wat,
        &encode_poke_data(2_000_000, 2 * E18),
        "ipfs://b",
    );
    env.poke_open(consumer.wat, second).unwrap();
    let scratch: verifier::PokeScratch = env.fetch(&pda);
    assert_eq!(scratch.signer_count(), 0, "count must reset");
    assert_eq!(scratch.bloom, [0; 4], "signer set must reset");
    assert_eq!(scratch.digest, second, "digest must rebind");
    assert_eq!(scratch.wat, consumer.wat);

    // So bar is only reached once enough signatures for the *new* message land.
    let payload = encode_poke_data(2_000_000, 2 * E18);
    assert_err(
        env.poke_finalize(&consumer, consumer.wat, payload.clone(), "ipfs://b".into()),
        "BarNotReached",
    );
    for v in [0usize, 1] {
        env.poke_accumulate(consumer.wat, vec![env.validators[v].sign(&second)])
            .unwrap();
    }
    env.poke_finalize(&consumer, consumer.wat, payload, "ipfs://b".into())
        .unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
            .age,
        2_000_000
    );
}

/// The same account serves poke after poke, without reallocating.
#[test]
fn poke_open_reuses_one_scratch_for_a_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let pda = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);

    for age in [1_000_000u64, 1_000_001, 1_000_002] {
        let payload = encode_poke_data(age, age as u128 * E18);
        let digest = digest_of(&consumer.wat, &payload, "ipfs://p");
        env.poke_open(consumer.wat, digest).unwrap();
        env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
            .unwrap();
        env.poke_finalize(&consumer, consumer.wat, payload, "ipfs://p".into())
            .unwrap();
        assert_eq!(
            env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
                .age,
            age
        );
    }

    // The same account, and it still holds its rent.
    assert!(env.svm.get_account(&pda).is_some_and(|a| a.lamports > 0));
}

/// A relayer's scratches for different consumers are independent accounts.
#[test]
fn poke_open_gives_one_scratch_for_each_consumer() {
    let mut env = Env::bootstrapped();
    let eth = env.create_consumer("ETH/USD");
    let btc = env.create_consumer("BTC/USD");
    assert_ne!(
        poke_scratch_pda(&env.payer.pubkey(), &eth.wat),
        poke_scratch_pda(&env.payer.pubkey(), &btc.wat)
    );

    // Accumulating for one consumer leaves the other untouched, so a relayer can
    // have pokes for several consumers in flight at once.
    let d_eth = digest_of(&eth.wat, &encode_poke_data(1_000_000, E18), "ipfs://e");
    let d_btc = digest_of(&btc.wat, &encode_poke_data(1_000_000, 2 * E18), "ipfs://b");
    env.poke_open(eth.wat, d_eth).unwrap();
    env.poke_open(btc.wat, d_btc).unwrap();
    env.poke_accumulate(eth.wat, vec![env.validators[0].sign(&d_eth)])
        .unwrap();

    assert_eq!(
        env.fetch::<verifier::PokeScratch>(&poke_scratch_pda(&env.payer.pubkey(), &eth.wat))
            .signer_count(),
        1
    );
    assert_eq!(
        env.fetch::<verifier::PokeScratch>(&poke_scratch_pda(&env.payer.pubkey(), &btc.wat))
            .signer_count(),
        0
    );

    env.poke_accumulate(btc.wat, vec![env.validators[0].sign(&d_btc)])
        .unwrap();
    env.poke_finalize(
        &eth,
        eth.wat,
        encode_poke_data(1_000_000, E18),
        "ipfs://e".into(),
    )
    .unwrap();
    env.poke_finalize(
        &btc,
        btc.wat,
        encode_poke_data(1_000_000, 2 * E18),
        "ipfs://b".into(),
    )
    .unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&eth.address)
            .val,
        E18
    );
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&btc.address)
            .val,
        2 * E18
    );
}

/// Each poke instruction that writes state makes an event. Thus the logs
/// alone show a relayer's full flow. That is the only way to debug a poke
/// that stops in the middle. `poke_verify` makes no event, because it reads
/// only.
#[test]
fn poke_emits_an_event_at_each_step() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &uri);

    let meta = env.poke_open(consumer.wat, digest).unwrap();
    let opened: verifier::PokeOpened = event_of(&meta);
    assert_eq!(opened.wat, consumer.wat);
    assert_eq!(opened.digest, digest);
    assert_eq!(opened.payer, env.payer.pubkey());

    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    let meta = env.poke_accumulate(consumer.wat, sigs).unwrap();
    let acc: verifier::PokeAccumulated = event_of(&meta);
    let expected: Vec<u8> = env.validators.iter().map(|v| v.addr[0]).collect();
    assert_eq!(
        acc.added, expected,
        "the event names which validators signed"
    );
    assert_eq!(acc.total_signatures, 2, "and the running total is two");

    // `poke_verify` reads only, and it makes no event. It gives the digest
    // as return data.
    env.poke_verify(consumer.wat, &env.payer.pubkey()).unwrap();

    let meta = env
        .poke_finalize(&consumer, consumer.wat, payload, uri.clone())
        .unwrap();
    let poked: verifier::PokeFinalized = event_of(&meta);
    assert_eq!(poked.wat, consumer.wat);
    assert_eq!(poked.proof_uri, uri);

    let meta = env.poke_close(consumer.wat).unwrap();
    let closed: verifier::PokeClosed = event_of(&meta);
    assert_eq!(closed.wat, consumer.wat);
    assert_eq!(closed.payer, env.payer.pubkey());
}

/// Batched accumulation names exactly the validators each call contributed,
/// which is what makes a stalled poke diagnosable: the union of the `added`
/// ids across batches tells you who is still missing.
#[test]
fn poke_accumulate_emits_the_signers_of_each_batch() {
    let mut env = Env::new();
    env.validators = gen_validators(5);
    env.init_verifier(env.verifier_owner.pubkey(), 5).unwrap();
    env.init_val_factory().unwrap();
    // `create_consumer` mints a router first, thus its factory must exist.
    env.init_router_factory(env.factory_owner.pubkey()).unwrap();
    let addrs: Vec<[u8; 20]> = env.validators.iter().map(|v| v.addr).collect();
    env.lift(&addrs).unwrap();

    let consumer = env.create_consumer("ETH/USD");
    let digest = digest_of(&consumer.wat, &encode_poke_data(1_000_000, E18), "ipfs://p");
    env.poke_open(consumer.wat, digest).unwrap();

    // Two batches: the ids in each event are the ones that batch added, and
    // `count` is cumulative across both.
    let sign = |env: &Env, i: usize| env.validators[i].sign(&digest);
    let first = env
        .poke_accumulate(consumer.wat, vec![sign(&env, 0), sign(&env, 1)])
        .unwrap();
    let a: verifier::PokeAccumulated = event_of(&first);
    assert_eq!(
        a.added,
        vec![env.validators[0].addr[0], env.validators[1].addr[0]]
    );
    assert_eq!(a.total_signatures, 2);

    let second = env
        .poke_accumulate(
            consumer.wat,
            vec![sign(&env, 2), sign(&env, 3), sign(&env, 4)],
        )
        .unwrap();
    let b: verifier::PokeAccumulated = event_of(&second);
    assert_eq!(
        b.added,
        vec![
            env.validators[2].addr[0],
            env.validators[3].addr[0],
            env.validators[4].addr[0]
        ]
    );
    assert_eq!(b.total_signatures, 5, "count accumulates across batches");

    // The union of both events accounts for every signer the scratch holds.
    let mut seen: Vec<u8> = a.added.into_iter().chain(b.added).collect();
    seen.sort_unstable();
    let mut all: Vec<u8> = env.validators.iter().map(|v| v.addr[0]).collect();
    all.sort_unstable();
    assert_eq!(seen, all);
}

/// The relayer names the poke authority on finalize. It must be the PDA of
/// the digest of the finalize arguments. Any other account fails, and the
/// consumer is never poked.
#[test]
fn poke_finalize_fails_if_the_poke_authority_is_not_for_this_message() {
    let mut env = Env::bootstrapped(); // bar = 1
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    // The authority of a different message, and a random key.
    let other = poke_authority_pda(&consumer.wat, &encode_poke_data(2_000_000, E18), &proof_uri);
    for wrong in [other, solana_sdk::pubkey::Pubkey::new_unique()] {
        let ix = solana_sdk::instruction::Instruction {
            program_id: verifier::ID,
            accounts: anchor_lang::ToAccountMetas::to_account_metas(
                &verifier::accounts::PokeFinalize {
                    config: verifier_config(),
                    scratch: poke_scratch_pda(&env.payer.pubkey(), &consumer.wat),
                    payer: env.payer.pubkey(),
                    poke_authority: wrong,
                    consumer_program: uscribe_single_val_consumer::ID,
                    consumer: consumer.address,
                },
                None,
            ),
            data: anchor_lang::InstructionData::data(&verifier::instruction::PokeFinalize {
                wat: consumer.wat,
                payload: payload.clone(),
                proof_uri: proof_uri.clone(),
            }),
        };
        assert_err(env.send(ix, &[]), "WrongPokeAuthority");
    }
    let s: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
    assert_eq!(s.age, 0, "the consumer was never poked");
}

//------------------------------------------------------------------------------
// The opener gate, and the scratch lifecycle

/// Each scratch instruction seeds the PDA on the signer. A signer who names
/// another relayer's scratch fails the seeds. Thus nobody adds to, finishes
/// or closes a scratch they did not open.
#[test]
fn scratch_instructions_refuse_another_relayers_scratch() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    let sig = env.validators[0].sign(&digest);
    let victim = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);
    let outsider = env.outsider.insecure_clone();
    let ix = |accounts: Vec<solana_sdk::instruction::AccountMeta>, data: Vec<u8>| {
        solana_sdk::instruction::Instruction {
            program_id: verifier::ID,
            accounts,
            data,
        }
    };

    let accumulate = ix(
        anchor_lang::ToAccountMetas::to_account_metas(
            &verifier::accounts::PokeAccumulate {
                config: verifier_config(),
                scratch: victim,
                payer: outsider.pubkey(),
            },
            None,
        ),
        anchor_lang::InstructionData::data(&verifier::instruction::PokeAccumulate {
            sigs: vec![sig],
        }),
    );
    assert_err(env.send(accumulate, &[&outsider]), "ConstraintSeeds");

    let finalize = ix(
        anchor_lang::ToAccountMetas::to_account_metas(
            &verifier::accounts::PokeFinalize {
                config: verifier_config(),
                scratch: victim,
                payer: outsider.pubkey(),
                poke_authority: poke_authority_pda(&consumer.wat, &payload, &proof_uri),
                consumer_program: uscribe_single_val_consumer::ID,
                consumer: consumer.address,
            },
            None,
        ),
        anchor_lang::InstructionData::data(&verifier::instruction::PokeFinalize {
            wat: consumer.wat,
            payload,
            proof_uri,
        }),
    );
    assert_err(env.send(finalize, &[&outsider]), "ConstraintSeeds");

    let scratch: verifier::PokeScratch = env.fetch(&victim);
    assert_eq!(
        scratch.signer_count(),
        0,
        "the victim's scratch is untouched"
    );
}

/// `poke_verify` gives the digest as return data, for a program that wants
/// to show that enough validators signed a message.
#[test]
fn poke_verify_returns_the_digest() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    env.poke_open(wat, digest).unwrap();
    env.poke_accumulate(wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    let meta = env.poke_verify(wat, &env.payer.pubkey()).unwrap();
    assert_eq!(meta.return_data.program_id, verifier::ID);
    assert_eq!(meta.return_data.data, digest.to_vec());
}

/// A scratch is keyed by `wat`. A finalize whose `wat` is not the scratch's
/// must fail, even when the digest agrees because the scratch was opened
/// for another consumer's message.
#[test]
fn poke_finalize_fails_if_the_wat_is_not_the_scratch_wat() {
    let mut env = Env::bootstrapped();
    let eth = env.create_consumer("ETH/USD");
    let btc = env.create_consumer("BTC/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();

    // ETH's scratch, bound to BTC's message.
    let digest = digest_of(&btc.wat, &payload, &proof_uri);
    env.poke_open(eth.wat, digest).unwrap();
    env.poke_accumulate(eth.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    let mut accounts = anchor_lang::ToAccountMetas::to_account_metas(
        &verifier::accounts::PokeFinalize {
            config: verifier_config(),
            scratch: poke_scratch_pda(&env.payer.pubkey(), &eth.wat),
            payer: env.payer.pubkey(),
            poke_authority: poke_authority_pda(&btc.wat, &payload, &proof_uri),
            consumer_program: uscribe_single_val_consumer::ID,
            consumer: btc.address,
        },
        None,
    );
    accounts.push(solana_sdk::instruction::AccountMeta::new_readonly(
        uscribe_single_val_router::ID,
        false,
    ));
    accounts.push(solana_sdk::instruction::AccountMeta::new(btc.router, false));
    let ix = solana_sdk::instruction::Instruction {
        program_id: verifier::ID,
        accounts,
        data: anchor_lang::InstructionData::data(&verifier::instruction::PokeFinalize {
            wat: btc.wat,
            payload,
            proof_uri,
        }),
    };
    assert_err(env.send(ix, &[]), "ScratchWatMismatch");
}

/// A closed scratch is gone. The next open makes it again, empty, and a
/// full poke lands through it.
#[test]
fn poke_close_then_open_makes_a_fresh_scratch() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    env.poke_close(consumer.wat).unwrap();

    assert_err(
        env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)]),
        "AccountNotInitialized",
    );

    env.poke_open(consumer.wat, digest).unwrap();
    let pda = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);
    assert_eq!(
        env.fetch::<verifier::PokeScratch>(&pda).signer_count(),
        0,
        "the new scratch starts empty"
    );
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).age, 1_000_000);
}

/// A stale scratch is not stuck. A new open takes the current registry
/// revision, and the poke goes on from nothing.
#[test]
fn poke_open_recovers_a_stale_scratch() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    // The registry moves: the other validator leaves.
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![env.validators[1].addr[0]])
        .unwrap();
    assert_err(
        env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)]),
        "StaleScratch",
    );

    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).age, 1_000_000);
}

//------------------------------------------------------------------------------
// `bar` against the registry

/// A bar above the registry size stops every poke, and nothing is stranded:
/// a lower bar lets the same scratch finish.
#[test]
fn set_bar_above_the_registry_blocks_finalize_until_lowered() {
    let mut env = Env::bootstrapped(); // 2 validators
    env.set_bar(3).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.poke_accumulate(consumer.wat, sigs).unwrap();

    assert_err(
        env.poke_verify(consumer.wat, &env.payer.pubkey()),
        "BarNotReached",
    );
    assert_err(
        env.poke_finalize(&consumer, consumer.wat, payload.clone(), proof_uri.clone()),
        "BarNotReached",
    );

    env.set_bar(2).unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).age, 1_000_000);
}

/// Finalize reads the bar of the moment. A bar raised after the signatures
/// came in asks for more of them, and the scratch takes them.
#[test]
fn poke_finalize_reads_the_bar_of_the_moment() {
    let mut env = Env::bootstrapped(); // bar 1
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    env.set_bar(2).unwrap();
    assert_err(
        env.poke_finalize(&consumer, consumer.wat, payload.clone(), proof_uri.clone()),
        "BarNotReached",
    );
    env.poke_accumulate(consumer.wat, vec![env.validators[1].sign(&digest)])
        .unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
}

//------------------------------------------------------------------------------
// Registry slots

/// A drop frees the slot. Another address takes it, and the old key no
/// longer counts.
#[test]
fn drop_frees_the_slot_for_another_address() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    let slot = env.validators[0].addr[0];
    let old_sig = env.validators[0].sign(&digest);
    let new = gen_validator_in_slot(slot);

    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![slot]).unwrap();
    env.lift(&[new.addr]).unwrap();
    assert_eq!(env.verifier_cfg().validators[slot as usize], new.addr);

    env.poke_open(wat, digest).unwrap();
    assert_err(env.poke_accumulate(wat, vec![old_sig]), "UnknownValidator");
    env.poke_accumulate(wat, vec![new.sign(&digest)]).unwrap();
}

/// Two new addresses in one slot cannot both be lifted, and a lift is all or
/// nothing: the first of them is not in the registry either.
#[test]
fn lift_fails_if_two_new_addresses_share_a_slot() {
    let mut env = Env::bootstrapped();
    let free = (0..=255u8)
        .find(|id| env.verifier_cfg().validators[*id as usize] == [0u8; 20])
        .unwrap();
    let a = gen_validator_in_slot(free);
    let b = gen_validator_in_slot(free);
    assert_err(env.lift(&[a.addr, b.addr]), "ValidatorSlotTaken");
    assert_eq!(
        env.verifier_cfg().validators[free as usize],
        [0u8; 20],
        "the batch is all or nothing"
    );
}
