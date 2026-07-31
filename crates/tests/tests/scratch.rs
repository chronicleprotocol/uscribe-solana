//! Scratch accumulation tests: pokes whose signature count exceeds what one
//! transaction can carry (~12 of the 1232-byte packet), up to the maximum —
//! all 256 registry slots signing with `bar = 255` (`bar` is a `u8`).

use solana_sdk::signature::Signer;
use uscribe_tests::*;

/// Real transactions fit ~12 ECDSA signatures (65 bytes each); tests batch at
/// the same size so the flow mirrors mainnet exactly.
const SIGS_PER_TX: usize = 12;

fn accumulate_all(env: &mut Env, digest: [u8; 32], sigs: &[verifier::verify::EcdsaData]) {
    for batch in sigs.chunks(SIGS_PER_TX) {
        env.accumulate_poke_scratch(digest, batch.to_vec()).unwrap();
    }
}

/// The headline test: every one of the 256 registry slots holds a validator,
/// `bar = 255` (max for a `u8`), and all 256 sign — accumulated across 22
/// realistic transactions, then finalized as a single poke.
#[test]
fn poke_scratch_with_256_signatures_at_max_bar() {
    let mut env = Env::new();
    env.validators = gen_validators(256);

    env.init_verifier(env.verifier_owner.pubkey(), 255).unwrap();
    env.init_val_factory(env.factory_owner.pubkey(), env.offboarder.pubkey()).unwrap();
    env.init_router_factory(env.factory_owner.pubkey(), env.retargeter.pubkey()).unwrap();

    // Lift all 256 validators in transaction-sized batches.
    let addrs: Vec<[u8; 20]> = env.validators.iter().map(|v| v.addr).collect();
    for batch in addrs.chunks(32) {
        env.lift(batch).unwrap();
    }

    let feed = env.create_feed("ETH/USD");
    let (age, val) = (1_000_000u64, 3000 * E18);
    let payload = encode_poke_data(age, val);
    let proof_uri = "ipfs://max-bar-proof".to_string();
    let digest = digest_of(&feed.wat, &payload, &proof_uri);

    env.open_poke_scratch(digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    assert_eq!(sigs.len(), 256);
    accumulate_all(&mut env, digest, &sigs);

    let scratch: verifier::PokeScratch = env.fetch(&poke_scratch_pda(&digest, &env.payer.pubkey()));
    assert_eq!(scratch.count, 256);
    assert_eq!(scratch.signed, [u64::MAX; 4]); // every registry bit set

    let payer_before = env.svm.get_balance(&env.payer.pubkey()).unwrap();
    env.finalize_poke_scratch(feed.store, feed.wat, payload, proof_uri).unwrap();

    // The poke landed and the scratch closed with its rent refunded.
    let store: uscribe_val_consumer::ValStore = env.fetch(&feed.store);
    assert_eq!(store.val, val);
    assert_eq!(store.age, age);
    let closed = env.svm.get_account(&poke_scratch_pda(&digest, &env.payer.pubkey())).map_or(true, |a| a.lamports == 0);
    assert!(closed, "scratch should be closed");
    assert!(env.svm.get_balance(&env.payer.pubkey()).unwrap() > payer_before);
}

#[test]
fn finalize_below_bar_rejected_then_succeeds_at_bar() {
    let mut env = Env::bootstrapped(); // 2 validators, bar = 1
    env.set_bar(2).unwrap();
    let feed = env.create_feed("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&feed.wat, &payload, &proof_uri);

    env.open_poke_scratch(digest).unwrap();
    let sig0 = env.validators[0].sign(&digest);
    env.accumulate_poke_scratch(digest, vec![sig0]).unwrap();
    assert_err(
        env.finalize_poke_scratch(feed.store, feed.wat, payload.clone(), proof_uri.clone()),
        "BarNotReached",
    );

    let sig1 = env.validators[1].sign(&digest);
    env.accumulate_poke_scratch(digest, vec![sig1]).unwrap();
    env.finalize_poke_scratch(feed.store, feed.wat, payload, proof_uri).unwrap();
    assert_eq!(env.fetch::<uscribe_val_consumer::ValStore>(&feed.store).age, 1_000_000);
}

#[test]
fn accumulate_rejects_duplicate_signer() {
    let mut env = Env::bootstrapped();
    let digest = digest_of(&wat_of("ETH/USD"), &encode_poke_data(1, 1), "ipfs://p");
    env.open_poke_scratch(digest).unwrap();
    let sig = env.validators[0].sign(&digest);
    env.accumulate_poke_scratch(digest, vec![sig.clone()]).unwrap();
    assert_err(env.accumulate_poke_scratch(digest, vec![sig]), "DoubleSigningAttempted");
}

#[test]
fn accumulate_rejects_non_validator_signature() {
    let mut env = Env::bootstrapped();
    let digest = digest_of(&wat_of("ETH/USD"), &encode_poke_data(1, 1), "ipfs://p");
    env.open_poke_scratch(digest).unwrap();
    let intruder = gen_validators(1).remove(0); // never lifted
    assert_err(env.accumulate_poke_scratch(digest, vec![intruder.sign(&digest)]), "SignatureInvalid");
}

#[test]
fn registry_change_strands_scratch() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let feed = env.create_feed("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&feed.wat, &payload, &proof_uri);

    env.open_poke_scratch(digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.accumulate_poke_scratch(digest, sigs.clone()).unwrap();

    // Dropping a validator bumps the registry epoch: the accumulated
    // signatures (which may include the dropped validator's) no longer count.
    let dropped = env.validators[0].addr[0];
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![dropped]).unwrap();

    assert_err(env.accumulate_poke_scratch(digest, vec![sigs[1].clone()]), "StaleScratch");
    assert_err(
        env.finalize_poke_scratch(feed.store, feed.wat, payload, proof_uri),
        "StaleScratch",
    );
}

#[test]
fn finalize_requires_matching_message() {
    let mut env = Env::bootstrapped(); // bar = 1
    let feed = env.create_feed("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&feed.wat, &payload, &proof_uri);

    env.open_poke_scratch(digest).unwrap();
    env.accumulate_poke_scratch(digest, vec![env.validators[0].sign(&digest)]).unwrap();

    // Finalizing a different message against this scratch must fail: the
    // harness derives the scratch from the message, so aim it manually.
    let other_payload = encode_poke_data(2_000_000, 42 * E18);
    let ix = solana_sdk::instruction::Instruction {
        program_id: verifier::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &verifier::accounts::FinalizePokeScratch {
                config: verifier_config(),
                scratch: poke_scratch_pda(&digest, &env.payer.pubkey()),
                payer: env.payer.pubkey(),
                consumer_program: uscribe_val_consumer::ID,
                consumer_store: feed.store,
            },
            None,
        ),
        data: anchor_lang::InstructionData::data(&verifier::instruction::FinalizePokeScratch {
            wat: feed.wat,
            payload: other_payload,
            proof_uri,
        }),
    };
    assert_err(env.send(ix, &[]), "ScratchDigestMismatch");
}

#[test]
fn close_poke_scratch_refunds_only_the_opener() {
    let mut env = Env::bootstrapped();
    let digest = digest_of(&wat_of("ETH/USD"), &encode_poke_data(1, 1), "ipfs://p");
    env.open_poke_scratch(digest).unwrap();

    // Another key's scratch simply doesn't exist: the PDA is seeded by the
    // opener, so a squatter can neither close nor cancel this accumulation.
    let outsider = env.outsider.insecure_clone();
    assert_err(env.close_poke_scratch_as(digest, &outsider), "AccountNotInitialized");

    let payer = env.payer.insecure_clone();
    let before = env.svm.get_balance(&payer.pubkey()).unwrap();
    env.close_poke_scratch_as(digest, &payer).unwrap();
    let closed = env.svm.get_account(&poke_scratch_pda(&digest, &env.payer.pubkey())).map_or(true, |a| a.lamports == 0);
    assert!(closed, "scratch should be closed");
    assert!(env.svm.get_balance(&payer.pubkey()).unwrap() > before);
}

#[test]
fn scratches_are_isolated_per_opener() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let feed = env.create_feed("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&feed.wat, &payload, &proof_uri);

    // Two relayers accumulate the same digest side by side: distinct PDAs, so
    // neither can squat, cancel, or finish the other's work.
    let squatter = env.outsider.insecure_clone();
    env.open_poke_scratch_as(digest, &squatter).unwrap();
    let relayer = env.payer.insecure_clone();
    env.open_poke_scratch_as(digest, &relayer).unwrap();
    assert_ne!(
        poke_scratch_pda(&digest, &squatter.pubkey()),
        poke_scratch_pda(&digest, &relayer.pubkey())
    );

    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.accumulate_poke_scratch_as(digest, sigs, &relayer).unwrap();

    // The squatter's own scratch is empty and useless to them.
    assert_err(env.verify_poke_scratch(digest, &squatter.pubkey()), "BarNotReached");
    // Closing it cannot touch the relayer's accumulation.
    env.close_poke_scratch_as(digest, &squatter).unwrap();

    env.verify_poke_scratch(digest, &relayer.pubkey()).unwrap();
    env.finalize_poke_scratch_as(feed.store, feed.wat, payload, proof_uri, &relayer).unwrap();
    assert_eq!(env.fetch::<uscribe_val_consumer::ValStore>(&feed.store).age, 1_000_000);
}

#[test]
fn no_op_registry_writes_do_not_strand_scratches() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let feed = env.create_feed("ETH/USD");
    let payload = encode_poke_data(1_000_000, 3000 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&feed.wat, &payload, &proof_uri);

    env.open_poke_scratch(digest).unwrap();
    let sigs: Vec<_> = env.validators.iter().map(|v| v.sign(&digest)).collect();
    env.accumulate_poke_scratch(digest, sigs).unwrap();

    // Re-lifting an already-registered validator and dropping an empty slot
    // both change nothing, so neither may bump the epoch and strand a poke
    // that is mid-flight.
    let addr = env.validators[0].addr;
    env.lift(&[addr]).unwrap();
    let owner = env.verifier_owner.insecure_clone();
    let empty_slot = (0..=255u8)
        .find(|id| env.verifier_cfg().validators[*id as usize] == [0u8; 20])
        .unwrap();
    env.drop_as(&owner, vec![empty_slot]).unwrap();

    env.finalize_poke_scratch(feed.store, feed.wat, payload, proof_uri).unwrap();
    assert_eq!(env.fetch::<uscribe_val_consumer::ValStore>(&feed.store).age, 1_000_000);
}

#[test]
fn verify_poke_scratch_goes_stale_on_registry_change() {
    let mut env = Env::bootstrapped();
    let digest = digest_of(&wat_of("ETH/USD"), &encode_poke_data(1, 1), "ipfs://p");
    let payer = env.payer.pubkey();
    env.open_poke_scratch(digest).unwrap();
    env.accumulate_poke_scratch(digest, vec![env.validators[0].sign(&digest)]).unwrap();
    env.verify_poke_scratch(digest, &payer).unwrap();

    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![env.validators[1].addr[0]]).unwrap();
    assert_err(env.verify_poke_scratch(digest, &payer), "StaleScratch");
}
