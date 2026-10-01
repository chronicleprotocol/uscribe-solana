//! Verifier Tests

use solana_program::keccak;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;

fn digest(msg: &str) -> [u8; 32] {
    keccak::hash(msg.as_bytes()).to_bytes()
}

//------------------------------------------------------------------------------
// lift

#[test]
fn lift() {
    let mut env = Env::bootstrapped();
    let addr = gen_validators(1)[0].addr;
    let id = addr[0] as usize;
    assert_eq!(env.verifier_cfg().validators[id], [0u8; 20]);

    env.lift(&[addr]).unwrap();

    assert_eq!(env.verifier_cfg().validators[id], addr);
}

#[test]
fn lift_emits_validator_lifted_and_registry_rev_bumped() {
    let mut env = Env::bootstrapped();
    let fresh = gen_validators(2);
    let (a, b) = (fresh[0].addr, fresh[1].addr);

    let first = env.lift(&[a]).unwrap();
    assert_eq!(
        event_of::<uscribe_verifier::ValidatorLifted>(&first).validator,
        a
    );

    let second = env.lift(&[b]).unwrap();
    assert_eq!(
        event_of::<uscribe_verifier::ValidatorLifted>(&second).validator,
        b
    );
    assert_eq!(
        event_of::<uscribe_verifier::RegistryRevBumped>(&second).new_rev,
        event_of::<uscribe_verifier::RegistryRevBumped>(&first).new_rev + 1
    );
}

#[test]
fn lift_emits_nothing_when_the_registry_does_not_change() {
    let mut env = Env::bootstrapped();
    let addr = env.validators[0].addr;

    let meta = env.lift(&[addr]).unwrap();

    assert!(events_of::<uscribe_verifier::ValidatorLifted>(&meta).is_empty());
    assert!(events_of::<uscribe_verifier::RegistryRevBumped>(&meta).is_empty());
}

#[test]
fn lift_emits_nothing_for_an_empty_batch() {
    let mut env = Env::bootstrapped();
    let meta = env.lift(&[]).unwrap();
    assert!(events_of::<uscribe_verifier::ValidatorLifted>(&meta).is_empty());
    assert!(events_of::<uscribe_verifier::RegistryRevBumped>(&meta).is_empty());
}

#[test]
fn lift_fails_if_the_address_is_zero() {
    let mut env = Env::bootstrapped();
    assert_err(env.lift(&[[0u8; 20]]), "ZeroValidator");
}

#[test]
fn lift_fails_if_the_slot_is_taken() {
    let mut env = Env::bootstrapped();
    let clash = colliding_validator(&env.validators[0]);
    assert_err(env.lift(&[clash.addr]), "ValidatorSlotTaken");
}

#[test]
fn lift_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let addr = gen_validators(1)[0].addr;
    let outsider = env.outsider.insecure_clone();
    assert_err(env.lift_as(&outsider, &[addr]), "NotOwner");
}

//------------------------------------------------------------------------------
// drop

#[test]
fn drop() {
    let mut env = Env::bootstrapped();
    let id = env.validators[0].addr[0];
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![id]).unwrap();
    assert_eq!(env.verifier_cfg().validators[id as usize], [0u8; 20]);
}

#[test]
fn drop_emits_validator_dropped_and_registry_rev_bumped() {
    let mut env = Env::bootstrapped();
    let addr = env.validators[0].addr;
    let owner = env.verifier_owner.insecure_clone();

    let meta = env.drop_as(&owner, vec![addr[0]]).unwrap();

    assert_eq!(
        event_of::<uscribe_verifier::ValidatorDropped>(&meta).validator,
        addr
    );
    assert_eq!(
        events_of::<uscribe_verifier::RegistryRevBumped>(&meta).len(),
        1
    );
}

#[test]
fn drop_emits_one_registry_rev_bumped_for_several_ids() {
    let mut env = Env::bootstrapped();
    let ids: Vec<u8> = env.validators.iter().map(|v| v.addr[0]).collect();
    let owner = env.verifier_owner.insecure_clone();

    let meta = env.drop_as(&owner, ids.clone()).unwrap();

    assert_eq!(
        events_of::<uscribe_verifier::ValidatorDropped>(&meta).len(),
        ids.len()
    );
    assert_eq!(
        events_of::<uscribe_verifier::RegistryRevBumped>(&meta).len(),
        1
    );
}

#[test]
fn drop_emits_nothing_on_an_empty_slot() {
    let mut env = Env::bootstrapped();
    let id = env.validators[0].addr[0];
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![id]).unwrap();

    let meta = env.drop_as(&owner, vec![id]).unwrap();

    assert!(events_of::<uscribe_verifier::ValidatorDropped>(&meta).is_empty());
    assert!(events_of::<uscribe_verifier::RegistryRevBumped>(&meta).is_empty());
}

#[test]
fn drop_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let id = env.validators[0].addr[0];
    let outsider = env.outsider.insecure_clone();
    assert_err(env.drop_as(&outsider, vec![id]), "NotOwner");
}

//------------------------------------------------------------------------------
// set_bar

#[test]
fn set_bar() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    assert_eq!(env.verifier_cfg().bar, 2);
}

#[test]
fn set_bar_emits_bar_updated() {
    let mut env = Env::bootstrapped();
    let old = env.verifier_cfg().bar;

    let meta = env.set_bar(old + 1).unwrap();

    let ev = event_of::<uscribe_verifier::BarUpdated>(&meta);
    assert_eq!((ev.old_bar, ev.new_bar), (old, old + 1));
}

#[test]
fn set_bar_emits_nothing_for_the_same_bar() {
    let mut env = Env::bootstrapped();
    let bar = env.verifier_cfg().bar;

    let meta = env.set_bar(bar).unwrap();

    assert!(events_of::<uscribe_verifier::BarUpdated>(&meta).is_empty());
    assert_eq!(env.verifier_cfg().bar, bar);
}

#[test]
fn set_bar_fails_if_bar_is_zero() {
    let mut env = Env::bootstrapped();
    assert_err(env.set_bar(0), "InvalidBar");
}

#[test]
fn set_bar_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let outsider = env.outsider.insecure_clone();
    assert_err(env.set_bar_as(&outsider, 2), "NotOwner");
}

//------------------------------------------------------------------------------
// set_owner

#[test]
fn set_owner() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    env.svm.airdrop(&next.pubkey(), 1_000_000_000).unwrap();

    let old = env.verifier_owner.insecure_clone();
    env.set_verifier_owner_as(&old, next.pubkey()).unwrap();
    assert_eq!(env.verifier_cfg().owner, next.pubkey());

    assert_err(env.set_bar_as(&old, 2), "NotOwner");

    env.set_verifier_owner_as(&next, old.pubkey()).unwrap();
    assert_eq!(env.verifier_cfg().owner, old.pubkey());
}

#[test]
fn set_owner_emits_owner_updated() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    let old = env.verifier_owner.insecure_clone();

    let meta = env.set_verifier_owner_as(&old, next.pubkey()).unwrap();

    let ev = event_of::<uscribe_verifier::OwnerUpdated>(&meta);
    assert_eq!((ev.old_owner, ev.new_owner), (old.pubkey(), next.pubkey()));
}

#[test]
fn set_owner_emits_nothing_for_the_same_owner() {
    let mut env = Env::bootstrapped();
    let old = env.verifier_owner.insecure_clone();

    let meta = env.set_verifier_owner_as(&old, old.pubkey()).unwrap();

    assert!(events_of::<uscribe_verifier::OwnerUpdated>(&meta).is_empty());
    assert_eq!(env.verifier_cfg().owner, old.pubkey());
}

#[test]
fn set_owner_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        env.set_verifier_owner_as(&outsider, Keypair::new().pubkey()),
        "NotOwner",
    );
}

//------------------------------------------------------------------------------
// Signature Verification

fn test_wat() -> [u8; 32] {
    wat_of("ETH/USD")
}

fn open_and_accumulate(
    env: &mut Env,
    d: [u8; 32],
    sigs: Vec<uscribe_verifier::crypto::Signature>,
) -> TxResult {
    env.poke_open(test_wat(), d).unwrap();
    env.poke_accumulate(test_wat(), sigs)
}

#[test]
fn poke_accumulate_accepts_validator_signatures() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let d = digest("some chronicle message");
    let sigs = vec![env.validators[0].sign(&d), env.validators[1].sign(&d)];
    open_and_accumulate(&mut env, d, sigs).unwrap();
    env.poke_verify(test_wat(), &env.payer.pubkey()).unwrap();
}

#[test]
fn poke_verify_rejects_below_bar() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let d = digest("some chronicle message");
    let payer = env.payer.pubkey();
    env.poke_open(test_wat(), d).unwrap();
    assert_err(env.poke_verify(test_wat(), &payer), "BarNotReached");
    env.poke_accumulate(test_wat(), vec![env.validators[0].sign(&d)])
        .unwrap();
    assert_err(env.poke_verify(test_wat(), &payer), "BarNotReached");
}

#[test]
fn poke_accumulate_fails_if_a_signature_is_damaged() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    let mut sig = env.validators[0].sign(&d);
    sig.r[0] ^= 0xff;
    // A damaged `r` recovers a wrong key or none, depending on the key.
    assert_err_any(
        open_and_accumulate(&mut env, d, vec![sig]),
        &["SignatureInvalid", "UnknownValidator"],
    );

    let scratch: uscribe_verifier::PokeScratch =
        env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &test_wat()));
    assert_eq!(scratch.signer_count(), 0, "nothing was recorded");
}

#[test]
fn poke_accumulate_fails_if_r_or_s_is_out_of_range() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    env.poke_open(test_wat(), d).unwrap();
    let good = env.validators[0].sign(&d);
    let zero_r = uscribe_verifier::crypto::Signature { r: [0; 32], ..good };
    let big_s = uscribe_verifier::crypto::Signature {
        s: [0xff; 32],
        ..good
    };
    for sig in [zero_r, big_s] {
        assert_err(
            env.poke_accumulate(test_wat(), vec![sig]),
            "SignatureInvalid",
        );
    }

    let scratch: uscribe_verifier::PokeScratch =
        env.fetch(&poke_scratch_pda(&env.payer.pubkey(), &test_wat()));
    assert_eq!(scratch.signer_count(), 0);
}

#[test]
fn poke_accumulate_fails_if_a_signer_is_not_a_validator() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    let stranger = gen_validators(1).pop().unwrap();
    assert_err(
        open_and_accumulate(&mut env, d, vec![stranger.sign(&d)]),
        "UnknownValidator",
    );
}

#[test]
fn poke_accumulate_fails_if_a_validator_signs_twice() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let d = digest("some chronicle message");
    let sig = env.validators[0].sign(&d);
    assert_err(
        open_and_accumulate(&mut env, d, vec![sig, sig]),
        "DuplicateSigner",
    );
}

#[test]
fn poke_accumulate_fails_if_a_signature_is_for_another_message() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    let other = digest("a different message");
    let sig = env.validators[0].sign(&other);
    assert_err(
        open_and_accumulate(&mut env, d, vec![sig]),
        "UnknownValidator",
    );
}

#[test]
fn poke_accumulate_fails_if_the_recovery_id_is_invalid() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    env.poke_open(test_wat(), d).unwrap();
    for v in [0u8, 1, 26, 29, 255] {
        let mut sig = env.validators[0].sign(&d);
        sig.v = v;
        assert_err(
            env.poke_accumulate(test_wat(), vec![sig]),
            "SignatureInvalid",
        );
    }
}

#[test]
fn poke_finalize_fails_if_the_count_is_below_bar() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    assert_err(
        env.poke_with(
            &consumer,
            PokeArgs {
                sigs: Some(vec![]),
                ..PokeArgs::new(age, E18)
            },
        ),
        "BarNotReached",
    );
}

#[test]
fn poke_accepts_more_signatures_than_bar() {
    let mut env = Env::bootstrapped(); // bar = 1
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let payload = encode_poke_data(age, E18);
    let d = digest_of(&consumer.wat, &payload, "ipfs://proof");
    let sigs = vec![env.validators[0].sign(&d), env.validators[1].sign(&d)];
    env.poke_with(
        &consumer,
        PokeArgs {
            sigs: Some(sigs),
            ..PokeArgs::new(age, E18)
        },
    )
    .unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
            .age,
        age
    );
}
