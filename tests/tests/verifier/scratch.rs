//! Scratch accumulation tests: pokes with more signatures than one
//! transaction carries.

use solana_sdk::signature::Signer;
use uscribe_tests::*;

/// About what a 1232-byte transaction fits, at 65 bytes a signature.
const SIGS_PER_TX: usize = 12;

fn accumulate_all(env: &mut Env, wat: [u8; 32], sigs: &[uscribe_verifier::crypto::Signature]) {
    for batch in sigs.chunks(SIGS_PER_TX) {
        env.poke_accumulate(wat, batch.to_vec()).unwrap();
    }
}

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
    let scratch: uscribe_verifier::PokeScratch = env.fetch(&pda);
    assert_eq!(scratch.signer_count(), 256);
    assert_eq!(scratch.bloom, [u64::MAX; 4]); // every registry bit set

    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();

    let store: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
    assert_eq!(store.val, val);
    assert_eq!(store.age, age);

    // Finalize leaves the scratch for the next poke.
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

/// The syscall accepts a high `s`, so each signature has a second valid form.
#[test]
fn poke_accumulate_does_not_count_a_malleated_signature_twice() {
    let mut env = Env::bootstrapped_with(2, 2);
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    let low = env.validators[0].sign(&digest);
    let high = malleate(&low);
    assert_ne!(low, high);
    assert_eq!(low.r, high.r);

    // Each form lands alone.
    env.poke_open(wat, digest).unwrap();
    env.poke_accumulate(wat, vec![high]).unwrap();
    let scratch = |env: &Env| -> uscribe_verifier::PokeScratch {
        env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &wat))
    };
    assert_eq!(scratch(&env).signer_count(), 1);

    // The other form in a later call.
    assert_err(env.poke_accumulate(wat, vec![low]), "DuplicateSigner");
    assert_eq!(scratch(&env).signer_count(), 1);

    // Both in one call: all or nothing.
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

    // A drop bumps the registry revision, which stales the scratch.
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

    // A different message against the same scratch.
    let other_payload = encode_poke_data(2_000_000, 42 * E18);
    let ix = solana_sdk::instruction::Instruction {
        program_id: uscribe_verifier::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_verifier::accounts::PokeFinalize {
                config: verifier_config(),
                scratch: poke_scratch_pda(&env.payer.pubkey(), &consumer.wat),
                payer: env.payer.pubkey(),
                poke_signer: poke_signer_pda(&consumer.wat, &other_payload, &proof_uri),
                consumer_program: uscribe_single_val_consumer::ID,
                consumer: consumer.address,
            },
            None,
        ),
        data: anchor_lang::InstructionData::data(&uscribe_verifier::instruction::PokeFinalize {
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

    // A squatter naming this scratch fails the seeds; their own does not exist.
    let outsider = env.outsider.insecure_clone();
    let victim = poke_scratch_pda(&env.payer.pubkey(), &wat);
    let squat = solana_sdk::instruction::Instruction {
        program_id: uscribe_verifier::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_verifier::accounts::PokeClose {
                scratch: victim,
                payer: outsider.pubkey(),
            },
            None,
        ),
        data: anchor_lang::InstructionData::data(&uscribe_verifier::instruction::PokeClose {}),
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

    // Two relayers, two scratches.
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

    // A no-op lift and a no-op drop must not bump the revision.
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

    // Neither a no-op nor a real bar change moves the registry revision.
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

#[test]
fn poke_open_discards_the_signatures_from_before() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let pda = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);

    let first = digest_of(&consumer.wat, &encode_poke_data(1_000_000, E18), "ipfs://a");
    env.poke_open(consumer.wat, first).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&first)])
        .unwrap();
    assert_eq!(
        env.fetch::<uscribe_verifier::PokeScratch>(&pda)
            .signer_count(),
        1
    );

    let second = digest_of(
        &consumer.wat,
        &encode_poke_data(2_000_000, 2 * E18),
        "ipfs://b",
    );
    env.poke_open(consumer.wat, second).unwrap();
    let scratch: uscribe_verifier::PokeScratch = env.fetch(&pda);
    assert_eq!(scratch.signer_count(), 0, "count must reset");
    assert_eq!(scratch.bloom, [0; 4], "signer set must reset");
    assert_eq!(scratch.digest, second, "digest must rebind");
    assert_eq!(scratch.wat, consumer.wat);

    let payload = encode_poke_data(2_000_000, 2 * E18);
    // The consumer refuses an age far ahead of the clock, and this test signs
    // for 2_000_000. Put the clock there.
    env.set_now(2_000_000);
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

#[test]
fn poke_open_gives_one_scratch_for_each_consumer() {
    let mut env = Env::bootstrapped();
    let eth = env.create_consumer("ETH/USD");
    let btc = env.create_consumer("BTC/USD");
    assert_ne!(
        poke_scratch_pda(&env.payer.pubkey(), &eth.wat),
        poke_scratch_pda(&env.payer.pubkey(), &btc.wat)
    );

    let d_eth = digest_of(&eth.wat, &encode_poke_data(1_000_000, E18), "ipfs://e");
    let d_btc = digest_of(&btc.wat, &encode_poke_data(1_000_000, 2 * E18), "ipfs://b");
    env.poke_open(eth.wat, d_eth).unwrap();
    env.poke_open(btc.wat, d_btc).unwrap();
    env.poke_accumulate(eth.wat, vec![env.validators[0].sign(&d_eth)])
        .unwrap();

    assert_eq!(
        env.fetch::<uscribe_verifier::PokeScratch>(&poke_scratch_pda(
            &env.payer.pubkey(),
            &eth.wat
        ))
        .signer_count(),
        1
    );
    assert_eq!(
        env.fetch::<uscribe_verifier::PokeScratch>(&poke_scratch_pda(
            &env.payer.pubkey(),
            &btc.wat
        ))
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

#[test]
fn poke_emits_an_event_at_each_step() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &uri);

    let meta = env.poke_open(consumer.wat, digest).unwrap();
    let opened: uscribe_verifier::PokeOpened = event_of(&meta);
    assert_eq!(opened.wat, consumer.wat);
    assert_eq!(opened.digest, digest);
    assert_eq!(opened.payer, env.payer.pubkey());

    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    let meta = env.poke_accumulate(consumer.wat, sigs).unwrap();
    let acc: uscribe_verifier::PokeAccumulated = event_of(&meta);
    let expected: Vec<u8> = env.validators.iter().map(|v| v.addr[0]).collect();
    assert_eq!(
        acc.added, expected,
        "the event names which validators signed"
    );
    assert_eq!(acc.total_signatures, 2, "and the running total is two");

    // `poke_verify` reads only: no event.
    env.poke_verify(consumer.wat, &env.payer.pubkey()).unwrap();

    let meta = env
        .poke_finalize(&consumer, consumer.wat, payload, uri.clone())
        .unwrap();
    let poked: uscribe_verifier::PokeFinalized = event_of(&meta);
    assert_eq!(poked.wat, consumer.wat);
    assert_eq!(poked.proof_uri, uri);

    let meta = env.poke_close(consumer.wat).unwrap();
    let closed: uscribe_verifier::PokeClosed = event_of(&meta);
    assert_eq!(closed.wat, consumer.wat);
    assert_eq!(closed.payer, env.payer.pubkey());
}

#[test]
fn poke_accumulate_emits_the_signers_of_each_batch() {
    let mut env = Env::new();
    env.validators = gen_validators(5);
    env.init_verifier(env.verifier_owner.pubkey(), 5).unwrap();
    env.init_val_factory().unwrap();
    // `create_consumer` needs the router factory.
    env.init_router_factory(env.factory_owner.pubkey()).unwrap();
    let addrs: Vec<[u8; 20]> = env.validators.iter().map(|v| v.addr).collect();
    env.lift(&addrs).unwrap();

    let consumer = env.create_consumer("ETH/USD");
    let digest = digest_of(&consumer.wat, &encode_poke_data(1_000_000, E18), "ipfs://p");
    env.poke_open(consumer.wat, digest).unwrap();

    let sign = |env: &Env, i: usize| env.validators[i].sign(&digest);
    let first = env
        .poke_accumulate(consumer.wat, vec![sign(&env, 0), sign(&env, 1)])
        .unwrap();
    let a: uscribe_verifier::PokeAccumulated = event_of(&first);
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
    let b: uscribe_verifier::PokeAccumulated = event_of(&second);
    assert_eq!(
        b.added,
        vec![
            env.validators[2].addr[0],
            env.validators[3].addr[0],
            env.validators[4].addr[0]
        ]
    );
    assert_eq!(b.total_signatures, 5, "count accumulates across batches");

    let mut seen: Vec<u8> = a.added.into_iter().chain(b.added).collect();
    seen.sort_unstable();
    let mut all: Vec<u8> = env.validators.iter().map(|v| v.addr[0]).collect();
    all.sort_unstable();
    assert_eq!(seen, all);
}

#[test]
fn poke_finalize_fails_if_the_poke_signer_is_not_for_this_message() {
    let mut env = Env::bootstrapped(); // bar = 1
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    // The authority of a different message, and a random key.
    let other = poke_signer_pda(&consumer.wat, &encode_poke_data(2_000_000, E18), &proof_uri);
    for wrong in [other, solana_sdk::pubkey::Pubkey::new_unique()] {
        let ix = solana_sdk::instruction::Instruction {
            program_id: uscribe_verifier::ID,
            accounts: anchor_lang::ToAccountMetas::to_account_metas(
                &uscribe_verifier::accounts::PokeFinalize {
                    config: verifier_config(),
                    scratch: poke_scratch_pda(&env.payer.pubkey(), &consumer.wat),
                    payer: env.payer.pubkey(),
                    poke_signer: wrong,
                    consumer_program: uscribe_single_val_consumer::ID,
                    consumer: consumer.address,
                },
                None,
            ),
            data: anchor_lang::InstructionData::data(
                &uscribe_verifier::instruction::PokeFinalize {
                    wat: consumer.wat,
                    payload: payload.clone(),
                    proof_uri: proof_uri.clone(),
                },
            ),
        };
        assert_err(env.send(ix, &[]), "WrongPokeSigner");
    }
    let s: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
    assert_eq!(s.age, 0, "the consumer was never poked");
}

//------------------------------------------------------------------------------
// The opener gate, and the scratch lifecycle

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
            program_id: uscribe_verifier::ID,
            accounts,
            data,
        }
    };

    let open = ix(
        anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_verifier::accounts::PokeOpen {
                config: verifier_config(),
                scratch: victim,
                payer: outsider.pubkey(),
                system_program: solana_sdk_ids::system_program::ID,
            },
            None,
        ),
        anchor_lang::InstructionData::data(&uscribe_verifier::instruction::PokeOpen {
            wat: consumer.wat,
            digest,
        }),
    );
    assert_err(env.send(open, &[&outsider]), "ConstraintSeeds");

    let accumulate = ix(
        anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_verifier::accounts::PokeAccumulate {
                config: verifier_config(),
                scratch: victim,
                payer: outsider.pubkey(),
            },
            None,
        ),
        anchor_lang::InstructionData::data(&uscribe_verifier::instruction::PokeAccumulate {
            sigs: vec![sig],
        }),
    );
    assert_err(env.send(accumulate, &[&outsider]), "ConstraintSeeds");

    let finalize = ix(
        anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_verifier::accounts::PokeFinalize {
                config: verifier_config(),
                scratch: victim,
                payer: outsider.pubkey(),
                poke_signer: poke_signer_pda(&consumer.wat, &payload, &proof_uri),
                consumer_program: uscribe_single_val_consumer::ID,
                consumer: consumer.address,
            },
            None,
        ),
        anchor_lang::InstructionData::data(&uscribe_verifier::instruction::PokeFinalize {
            wat: consumer.wat,
            payload,
            proof_uri,
        }),
    );
    assert_err(env.send(finalize, &[&outsider]), "ConstraintSeeds");

    let scratch: uscribe_verifier::PokeScratch = env.fetch(&victim);
    assert_eq!(scratch.signer_count(), 0);
    assert_eq!(scratch.digest, digest);
}

#[test]
fn poke_finalize_twice_fails_at_the_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload.clone(), proof_uri.clone())
        .unwrap();

    let pda = poke_scratch_pda(&env.payer.pubkey(), &consumer.wat);
    let before: uscribe_verifier::PokeScratch = env.fetch(&pda);
    assert_err(
        env.poke_finalize(&consumer, consumer.wat, payload, proof_uri),
        "StaleMessage",
    );
    let after: uscribe_verifier::PokeScratch = env.fetch(&pda);
    assert_eq!(after.bloom, before.bloom);
    assert_eq!(after.digest, before.digest);
    assert_eq!(env.consumer_state(&consumer).age, 1_000_000);
}

#[test]
fn poke_verify_returns_the_digest() {
    let mut env = Env::bootstrapped();
    let wat = wat_of("ETH/USD");
    let digest = digest_of(&wat, &encode_poke_data(1, 1), "ipfs://p");
    env.poke_open(wat, digest).unwrap();
    env.poke_accumulate(wat, vec![env.validators[0].sign(&digest)])
        .unwrap();

    let meta = env.poke_verify(wat, &env.payer.pubkey()).unwrap();
    assert_eq!(meta.return_data.program_id, uscribe_verifier::ID);
    assert_eq!(meta.return_data.data, digest.to_vec());
}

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
        &uscribe_verifier::accounts::PokeFinalize {
            config: verifier_config(),
            scratch: poke_scratch_pda(&env.payer.pubkey(), &eth.wat),
            payer: env.payer.pubkey(),
            poke_signer: poke_signer_pda(&btc.wat, &payload, &proof_uri),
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
        program_id: uscribe_verifier::ID,
        accounts,
        data: anchor_lang::InstructionData::data(&uscribe_verifier::instruction::PokeFinalize {
            wat: btc.wat,
            payload,
            proof_uri,
        }),
    };
    assert_err(env.send(ix, &[]), "ScratchWatMismatch");
}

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
        env.fetch::<uscribe_verifier::PokeScratch>(&pda)
            .signer_count(),
        0,
        "the new scratch starts empty"
    );
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    env.poke_finalize(&consumer, consumer.wat, payload, proof_uri)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).age, 1_000_000);
}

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
