//! Verifier Tests

use solana_program::keccak;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;

fn digest(msg: &str) -> [u8; 32] {
    keccak::hash(msg.as_bytes()).to_bytes()
}

// ── lift ─────────────────────────────────────────────────────────────────────

#[test]
fn lift() {
    let env = Env::bootstrapped();
    let v = &env.validators[0];
    let (id, addr) = (v.addr[0] as usize, v.addr);
    assert_eq!(env.verifier_cfg().validators[id], addr);
}

#[test]
fn lift_is_idempotent() {
    let mut env = Env::bootstrapped();
    let addr = env.validators[0].addr;
    env.lift(&[addr]).unwrap();
    assert_eq!(env.verifier_cfg().validators[addr[0] as usize], addr);
}

#[test]
fn lift_rejects_zero_address() {
    let mut env = Env::bootstrapped();
    assert_err(env.lift(&[[0u8; 20]]), "ZeroValidator");
}

#[test]
fn lift_rejects_taken_slot() {
    let mut env = Env::bootstrapped();
    let clash = colliding_validator(&env.validators[0]);
    assert_err(env.lift(&[clash.addr]), "ValidatorSlotTaken");
}

#[test]
fn lift_is_owner_gates() {
    let mut env = Env::bootstrapped();
    let addr = gen_validators(1)[0].addr;
    let outsider = env.outsider.insecure_clone();
    assert_err(env.lift_as(&outsider, &[addr]), "NotOwner");
}

// ── drop ─────────────────────────────────────────────────────────────────────

#[test]
fn drop() {
    let mut env = Env::bootstrapped();
    let id = env.validators[0].addr[0];
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![id]).unwrap();
    assert_eq!(env.verifier_cfg().validators[id as usize], [0u8; 20]);
}

#[test]
fn drop_is_a_noop_on_empty_slot() {
    let mut env = Env::bootstrapped();
    let id = env.validators[0].addr[0];
    let owner = env.verifier_owner.insecure_clone();
    env.drop_as(&owner, vec![id]).unwrap();
    env.drop_as(&owner, vec![id]).unwrap();
}

#[test]
fn drop_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let id = env.validators[0].addr[0];
    let outsider = env.outsider.insecure_clone();
    assert_err(env.drop_as(&outsider, vec![id]), "NotOwner");
}

// ── set_bar ──────────────────────────────────────────────────────────────────

#[test]
fn set_bar() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    assert_eq!(env.verifier_cfg().bar, 2);
}

#[test]
fn set_bar_rejects_zero() {
    let mut env = Env::bootstrapped();
    assert_err(env.set_bar(0), "InvalidBar");
}

#[test]
fn set_bar_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let outsider = env.outsider.insecure_clone();
    assert_err(env.set_bar_as(&outsider, 2), "NotOwner");
}

// ── set_owner ────────────────────────────────────────────────────────────────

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
fn set_owner_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let outsider = env.outsider.insecure_clone();
    assert_err(env.set_verifier_owner_as(&outsider, Keypair::new().pubkey()), "NotOwner");
}

// ── signature verification ───────────────────────────────────────────────────
//
// The signature rules live in one place (`recover_validator_id`), reached both
// by `poke` (one-shot) and by `poke_accumulate`; these drive the
// scratch path, which works at any bar.

/// The scratch is keyed on `(payer, wat)`; these tests only exercise signature
/// verification, so they all share one arbitrary feed.
fn test_wat() -> [u8; 32] {
    wat_of("ETH/USD")
}

fn open_and_accumulate(env: &mut Env, d: [u8; 32], sigs: Vec<verifier::crypto::Signature>) -> TxResult {
    env.poke_open(test_wat(), d).unwrap();
    env.poke_accumulate(test_wat(), sigs)
}

#[test]
fn verify_accepts_validator_signatures() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let d = digest("some chronicle message");
    let sigs = vec![env.validators[0].sign(&d), env.validators[1].sign(&d)];
    open_and_accumulate(&mut env, d, sigs).unwrap();
    // Two of two signers recorded, so the accumulated proof verifies.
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
    env.poke_accumulate(test_wat(), vec![env.validators[0].sign(&d)]).unwrap();
    assert_err(env.poke_verify(test_wat(), &payer), "BarNotReached");
}

#[test]
fn verify_rejects_signature_is_corrupted() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    let mut sig = env.validators[0].sign(&d);
    sig.r[0] ^= 0xff;
    // Flipping a bit of `r` doesn't deterministically produce the same
    // failure: the corrupted `r` is sometimes not a valid curve x-coordinate
    // (recovery itself fails -> "SignatureInvalid"), and sometimes it *is*
    // a valid curve point (recovery succeeds but yields a different,
    // unregistered address -> "UnknownValidator"). Either outcome proves the
    // corrupted signature is rejected, so accept both.
    let res = open_and_accumulate(&mut env, d, vec![sig]);
    match res {
        Ok(meta) => panic!(
            "expected \"SignatureInvalid\" or \"UnknownValidator\", but the call succeeded:\n{:#?}",
            meta.logs
        ),
        Err(fail) => {
            let text = format!("{:?}\n{}", fail.err, fail.meta.logs.join("\n"));
            assert!(
                text.contains("SignatureInvalid") || text.contains("UnknownValidator"),
                "expected \"SignatureInvalid\" or \"UnknownValidator\", got:\n{text}"
            );
        }
    }
}

#[test]
fn verify_rejects_signature_is_from_non_validator() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    let stranger = gen_validators(1).pop().unwrap();
    assert_err(open_and_accumulate(&mut env, d, vec![stranger.sign(&d)]), "UnknownValidator");
}

#[test]
fn verify_rejects_signature_over_different_message() {
    let mut env = Env::bootstrapped();
    let d = digest("some chronicle message");
    let other = digest("a different message");
    let sig = env.validators[0].sign(&other);
    assert_err(open_and_accumulate(&mut env, d, vec![sig]), "UnknownValidator");
}

#[test]
fn verify_rejects_signature_has_invalid_recovery_id() {
    let env = Env::bootstrapped();
    let d = digest("some chronicle message");
    for v in [26u8, 29] {
        let mut sig = env.validators[0].sign(&d);
        sig.v = v;
        let mut fresh = Env::bootstrapped();
        assert_err(open_and_accumulate(&mut fresh, d, vec![sig]), "SignatureInvalid");
    }
}

#[test]
fn verify_rejects_double_signing() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let d = digest("some chronicle message");
    let sig = env.validators[0].sign(&d);
    assert_err(open_and_accumulate(&mut env, d, vec![sig.clone(), sig]), "DuplicateSigner");
}

#[test]
fn poke_rejects_signature_count_lt_bar() {
    let mut env = Env::bootstrapped();
    env.set_bar(2).unwrap();
    let feed = env.create_feed("ETH/USD");
    let age = env.next_age();
    assert_err(env.poke_with(&feed, PokeArgs { sigs: Some(vec![]), ..PokeArgs::new(age, E18) }), "BarNotReached");
}

#[test]
fn poke_accepts_more_signatures_than_bar() {
    let mut env = Env::bootstrapped(); // bar = 1
    let feed = env.create_feed("ETH/USD");
    let age = env.next_age();
    let payload = encode_poke_data(age, E18);
    let d = digest_of(&feed.wat, &payload, "ipfs://proof");
    // Accumulation proves *at least* bar signed, so extra signatures are fine.
    let sigs = vec![env.validators[0].sign(&d), env.validators[1].sign(&d)];
    env.poke_with(&feed, PokeArgs { sigs: Some(sigs), ..PokeArgs::new(age, E18) }).unwrap();
    assert_eq!(env.fetch::<uscribe_val_consumer::ValStore>(&feed.store).age, age);
}
