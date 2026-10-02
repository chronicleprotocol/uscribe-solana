//! `verifier.poke_open`, `verifier.poke_accumulate`, `verifier.poke_verify`,
//! `verifier.poke_finalize` and `verifier.poke_close`
//!
//! A poke takes more signatures than one transaction holds, so the work goes
//! into steps and a scratch PDA keeps the progress. The happy path of
//! `poke_finalize` ends in a CPI to a consumer, so it lives in `system/`.
//! Every check this file drives runs before that CPI.

use anchor_lang::prelude::Pubkey;
use consumer_interface::PokeArgs;
use solana_sdk::signature::Signer;
use uscribe_tests::{ix, *};
use uscribe_verifier as verifier;
use uscribe_verifier::crypto::{chronicle_signed_message, Signature, SCHEME_ECDSA};
use uscribe_verifier::PokeScratch;

/// The validators the fixture lifts. `BAR` of them must sign.
const LIFTED: [u8; 3] = [0x01, 0x02, 0x03];

/// A validator the fixture leaves out of the registry.
const UNLIFTED: u8 = 0x04;

/// The consumer the poke is for.
const WAT: [u8; 32] = [0xab; 32];
const PAYLOAD: &[u8] = b"payload";
const PROOF_URI: &str = "ipfs://proof";

/// A chain with the verifier running and [`LIFTED`] in the registry.
fn env() -> Env {
    let mut env = Env::new();
    let owner = env.verifier_owner.insecure_clone();

    let init = ix::verifier::init(owner.pubkey(), BAR, env.payer.pubkey());
    env.send(init, &[]).unwrap();

    let addrs = LIFTED.iter().map(|&id| validator(id).addr).collect();
    let lift = ix::verifier::lift(owner.pubkey(), addrs);
    env.send(lift, &[&owner]).unwrap();
    env
}

/// The arguments of the poke the fixture signs.
fn args() -> PokeArgs {
    PokeArgs {
        wat: WAT,
        payload: PAYLOAD.to_vec(),
        proof_uri: PROOF_URI.to_string(),
    }
}

/// The digest of `args`.
fn digest() -> [u8; 32] {
    chronicle_signed_message(&SCHEME_ECDSA, &WAT, PAYLOAD, PROOF_URI)
}

/// The signatures of the first `n` lifted validators over `digest`.
fn sigs(n: usize, digest: &[u8; 32]) -> Vec<Signature> {
    LIFTED[..n]
        .iter()
        .map(|&id| validator(id).sign(digest))
        .collect()
}

/// The payer's scratch for [`WAT`].
fn scratch(env: &Env) -> PokeScratch {
    env.fetch(&PokeScratch::find_pda(&env.payer.pubkey(), &WAT).0)
}

/// Lifts [`UNLIFTED`], which bumps the registry and stales every open scratch.
fn move_registry(env: &mut Env) {
    let owner = env.verifier_owner.insecure_clone();
    let lift = ix::verifier::lift(owner.pubkey(), vec![validator(UNLIFTED).addr]);
    env.send(lift, &[&owner]).unwrap();
}

/// Opens the payer's scratch for [`WAT`].
fn send_open(env: &mut Env, digest: [u8; 32]) -> TxResult {
    let ix = ix::verifier::poke_open(env.payer.pubkey(), WAT, digest);
    env.send(ix, &[])
}

/// Adds `sigs` to the payer's scratch.
fn send_accumulate(env: &mut Env, sigs: Vec<Signature>) -> TxResult {
    let ix = ix::verifier::poke_accumulate(env.payer.pubkey(), WAT, sigs);
    env.send(ix, &[])
}

/// Reads the payer's scratch.
fn send_verify(env: &mut Env) -> TxResult {
    let ix = ix::verifier::poke_verify(env.payer.pubkey(), WAT);
    env.send(ix, &[])
}

/// Finalizes against a consumer that does not exist.
fn send_finalize(env: &mut Env, args: PokeArgs) -> TxResult {
    let ix = ix::verifier::poke_finalize(
        env.payer.pubkey(),
        uscribe_single_val_consumer::ID,
        Pubkey::new_unique(),
        args,
        vec![],
    );
    env.send(ix, &[])
}

/// Closes the payer's scratch.
fn send_close(env: &mut Env) -> TxResult {
    let ix = ix::verifier::poke_close(env.payer.pubkey(), WAT);
    env.send(ix, &[])
}

/// An env with the payer's scratch open and `n` signatures in it.
fn opened(n: usize) -> Env {
    let mut env = env();
    send_open(&mut env, digest()).unwrap();
    if n > 0 {
        send_accumulate(&mut env, sigs(n, &digest())).unwrap();
    }
    env
}

//------------------------------------------------------------------------------
// poke_open

#[test]
fn poke_open() {
    let mut env = env();
    send_open(&mut env, digest()).unwrap();

    let scratch = scratch(&env);
    assert_eq!(scratch.payer, env.payer.pubkey());
    assert_eq!(scratch.wat, WAT);
    assert_eq!(scratch.digest, digest());
    assert_eq!(scratch.signer_count(), 0);
    assert_eq!(scratch.registry_rev, 1, "the one lift of the fixture");
    assert_eq!(
        scratch.bump,
        PokeScratch::find_pda(&env.payer.pubkey(), &WAT).1
    );
}

#[test]
fn poke_open_again_clears_signatures() {
    let mut env = opened(2);
    assert_eq!(scratch(&env).signer_count(), 2);

    let next = chronicle_signed_message(&SCHEME_ECDSA, &WAT, b"next payload", PROOF_URI);
    send_open(&mut env, next).unwrap();

    let scratch = scratch(&env);
    assert_eq!(scratch.digest, next);
    assert_eq!(scratch.signer_count(), 0);
}

#[test]
fn poke_open_gives_each_payer_its_own_scratch() {
    let mut env = env();
    send_open(&mut env, digest()).unwrap();

    let outsider = env.outsider.insecure_clone();
    let other = chronicle_signed_message(&SCHEME_ECDSA, &WAT, b"other payload", PROOF_URI);
    let ix = ix::verifier::poke_open(outsider.pubkey(), WAT, other);
    env.send(ix, &[&outsider]).unwrap();

    let theirs: PokeScratch = env.fetch(&PokeScratch::find_pda(&outsider.pubkey(), &WAT).0);
    assert_eq!(scratch(&env).digest, digest());
    assert_eq!(theirs.digest, other);
}

#[test]
fn poke_open_emits_poke_opened() {
    let mut env = env();
    let meta = send_open(&mut env, digest()).unwrap();

    let ev: verifier::PokeOpened = event_of(&meta);
    assert_eq!(ev.wat, WAT);
    assert_eq!(ev.digest, digest());
    assert_eq!(ev.payer, env.payer.pubkey());
}

//------------------------------------------------------------------------------
// poke_accumulate

#[test]
fn poke_accumulate() {
    let env = opened(1);
    assert_eq!(scratch(&env).signer_count(), 1);
}

#[test]
fn poke_accumulate_many() {
    let env = opened(2);
    assert_eq!(scratch(&env).signer_count(), 2);
}

#[test]
fn poke_accumulate_across_calls() {
    let mut env = opened(1);
    let second = validator(LIFTED[1]).sign(&digest());
    send_accumulate(&mut env, vec![second]).unwrap();

    assert_eq!(scratch(&env).signer_count(), 2);
}

#[test]
fn poke_accumulate_fails_if_scratch_is_stale() {
    let mut env = opened(0);
    move_registry(&mut env);

    assert_err(
        send_accumulate(&mut env, sigs(1, &digest())),
        "StaleScratch",
    );
}

#[test]
fn poke_accumulate_fails_if_signature_is_bad() {
    let mut env = opened(0);
    let bad = Signature {
        v: 27,
        r: [0u8; 32],
        s: [0u8; 32],
    };

    assert_err(send_accumulate(&mut env, vec![bad]), "SignatureInvalid");
}

#[test]
fn poke_accumulate_fails_if_signer_is_not_validator() {
    let mut env = opened(0);
    let sig = validator(UNLIFTED).sign(&digest());

    assert_err(send_accumulate(&mut env, vec![sig]), "UnknownValidator");
}

#[test]
fn poke_accumulate_fails_if_signer_repeats() {
    let mut env = opened(1);

    assert_err(
        send_accumulate(&mut env, sigs(1, &digest())),
        "DuplicateSigner",
    );
}

#[test]
fn poke_accumulate_fails_if_signature_is_for_another_digest() {
    let mut env = opened(0);
    let other = chronicle_signed_message(&SCHEME_ECDSA, &WAT, b"other payload", PROOF_URI);

    assert_err(
        send_accumulate(&mut env, sigs(1, &other)),
        "UnknownValidator",
    );
}

#[test]
fn poke_accumulate_is_payer_gated() {
    let mut env = opened(0);
    let outsider = env.outsider.insecure_clone();

    let mut ix = ix::verifier::poke_accumulate(env.payer.pubkey(), WAT, sigs(1, &digest()));
    swap(&mut ix, env.payer.pubkey(), outsider.pubkey());
    assert_err(env.send(ix, &[&outsider]), "ConstraintSeeds");
}

#[test]
fn poke_accumulate_emits_poke_accumulated() {
    let mut env = opened(0);
    let meta = send_accumulate(&mut env, sigs(2, &digest())).unwrap();

    let ev: verifier::PokeAccumulated = event_of(&meta);
    assert_eq!(ev.wat, WAT);
    assert_eq!(ev.payer, env.payer.pubkey());
    assert_eq!(ev.added, LIFTED[..2].to_vec());
    assert_eq!(ev.total_signatures, 2);
}

//------------------------------------------------------------------------------
// poke_verify

#[test]
fn poke_verify() {
    let mut env = opened(BAR as usize);
    let meta = send_verify(&mut env).unwrap();

    assert_eq!(meta.return_data.data, digest(), "the verified digest");
}

#[test]
fn poke_verify_fails_if_bar_is_not_reached() {
    let mut env = opened(BAR as usize - 1);

    assert_err(send_verify(&mut env), "BarNotReached");
}

#[test]
fn poke_verify_fails_if_scratch_is_stale() {
    let mut env = opened(BAR as usize);
    move_registry(&mut env);

    assert_err(send_verify(&mut env), "StaleScratch");
}

#[test]
fn poke_verify_needs_no_signer() {
    let mut env = opened(BAR as usize);

    let ix = ix::verifier::poke_verify(env.payer.pubkey(), WAT);
    assert!(ix.accounts.iter().all(|meta| !meta.is_signer));
    env.send(ix, &[]).unwrap();
}

//------------------------------------------------------------------------------
// poke_finalize

#[test]
fn poke_finalize_fails_if_bar_is_not_reached() {
    let mut env = opened(BAR as usize - 1);

    assert_err(send_finalize(&mut env, args()), "BarNotReached");
}

#[test]
fn poke_finalize_fails_if_scratch_is_stale() {
    let mut env = opened(BAR as usize);
    move_registry(&mut env);

    assert_err(send_finalize(&mut env, args()), "StaleScratch");
}

#[test]
fn poke_finalize_fails_if_wat_is_not_scratch_wat() {
    let mut env = opened(BAR as usize);

    let other = PokeArgs {
        wat: [0xcd; 32],
        ..args()
    };
    let mut ix = ix::verifier::poke_finalize(
        env.payer.pubkey(),
        uscribe_single_val_consumer::ID,
        Pubkey::new_unique(),
        other.clone(),
        vec![],
    );
    // The builder derived the scratch of the other `wat`, which does not
    // exist. Point it at the open one, so the check inside runs.
    swap(
        &mut ix,
        PokeScratch::find_pda(&env.payer.pubkey(), &other.wat).0,
        PokeScratch::find_pda(&env.payer.pubkey(), &WAT).0,
    );
    assert_err(env.send(ix, &[]), "ScratchWatMismatch");
}

#[test]
fn poke_finalize_fails_if_payload_does_not_match_digest() {
    let mut env = opened(BAR as usize);

    let other = PokeArgs {
        payload: b"other payload".to_vec(),
        ..args()
    };
    assert_err(send_finalize(&mut env, other), "ScratchDigestMismatch");
}

#[test]
fn poke_finalize_fails_if_poke_signer_is_wrong() {
    let mut env = opened(BAR as usize);

    let (signer, _bump) = args().find_signer(&verifier::ID);
    let mut ix = ix::verifier::poke_finalize(
        env.payer.pubkey(),
        uscribe_single_val_consumer::ID,
        Pubkey::new_unique(),
        args(),
        vec![],
    );
    swap(&mut ix, signer, Pubkey::new_unique());
    assert_err(env.send(ix, &[]), "WrongPokeSigner");
}

#[test]
fn poke_finalize_is_payer_gated() {
    let mut env = opened(BAR as usize);
    let outsider = env.outsider.insecure_clone();

    let mut ix = ix::verifier::poke_finalize(
        env.payer.pubkey(),
        uscribe_single_val_consumer::ID,
        Pubkey::new_unique(),
        args(),
        vec![],
    );
    swap(&mut ix, env.payer.pubkey(), outsider.pubkey());
    assert_err(env.send(ix, &[&outsider]), "ConstraintSeeds");
}

//------------------------------------------------------------------------------
// poke_close

#[test]
fn poke_close() {
    let mut env = opened(1);
    let pda = PokeScratch::find_pda(&env.payer.pubkey(), &WAT).0;
    let before = env.svm.get_balance(&env.payer.pubkey()).unwrap();

    send_close(&mut env).unwrap();

    assert!(env.svm.get_account(&pda).is_none_or(|a| a.lamports == 0));
    assert!(
        env.svm.get_balance(&env.payer.pubkey()).unwrap() > before,
        "the rent comes back"
    );
}

#[test]
fn poke_close_is_payer_gated() {
    let mut env = opened(1);
    let outsider = env.outsider.insecure_clone();

    let mut ix = ix::verifier::poke_close(env.payer.pubkey(), WAT);
    swap(&mut ix, env.payer.pubkey(), outsider.pubkey());
    assert_err(env.send(ix, &[&outsider]), "ConstraintSeeds");
}

#[test]
fn poke_close_emits_poke_closed() {
    let mut env = opened(1);
    let meta = send_close(&mut env).unwrap();

    let ev: verifier::PokeClosed = event_of(&meta);
    assert_eq!(ev.wat, WAT);
    assert_eq!(ev.payer, env.payer.pubkey());
}

#[test]
fn poke_open_after_close() {
    let mut env = opened(1);
    send_close(&mut env).unwrap();
    send_open(&mut env, digest()).unwrap();

    assert_eq!(scratch(&env).signer_count(), 0);
}
