//! `verifier.poke_open`, `verifier.poke_accumulate`, `verifier.poke_verify`,
//! `verifier.poke_finalize` and `verifier.poke_close`
//!
//! A poke takes more signatures than one may transaction hold, so the work goes
//! into steps and a scratch PDA keeps the progress. The happy path of
//! `poke_finalize` ends in a CPI to a consumer, so it lives in `system/`.
//! Every check this file drives runs before that CPI.

use anchor_lang::prelude::Pubkey;
use consumer_interface::PokeArgs;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::Signer;
use uscribe_tests::{ix, setup, *};
use uscribe_verifier as verifier;
use uscribe_verifier::crypto::{chronicle_signed_message, Signature, SCHEME_ECDSA};
use uscribe_verifier::{PokeScratch, VerifierConfig};

/// The validators the fixture lifts.
const LIFTED: [u8; 2] = [0x01, 0x02];

/// A validator the fixture does not lift.
const UNLIFTED: u8 = 0x04;

/// The oracle to poke.
const WAT: [u8; 32] = [0xab; 32];
const PAYLOAD: &[u8] = b"payload";
const PROOF_URI: &str = "ipfs://proof";

/// A chain with only the verifier running.
fn env() -> Env {
    setup::verifier(&LIFTED)
}

/// The arguments of the poke the fixture signs.
fn args() -> PokeArgs {
    PokeArgs {
        wat: WAT,
        payload: PAYLOAD.to_vec(),
        proof_uri: PROOF_URI.to_string(),
    }
}

/// The digest of a poke of `payload`.
fn digest(payload: &[u8]) -> [u8; 32] {
    chronicle_signed_message(&SCHEME_ECDSA, &WAT, payload, PROOF_URI)
}

/// The signatures of the first `n` lifted validators over `digest`.
fn sigs(n: u8, digest: &[u8; 32]) -> Vec<Signature> {
    LIFTED[..n as usize]
        .iter()
        .map(|&id| validator(id).sign(digest))
        .collect()
}

/// The payer's scratch for [`WAT`].
fn scratch(env: &Env) -> PokeScratch {
    env.fetch(&PokeScratch::find_pda(&env.payer.pubkey(), &WAT).0)
}

/// An env with the payer's scratch open and `n` signatures in it.
fn opened(n: u8) -> Env {
    let mut env = env();
    send_open(&mut env, digest(PAYLOAD)).unwrap();
    if n > 0 {
        send_accumulate(&mut env, sigs(n, &digest(PAYLOAD))).unwrap();
    }
    env
}

/// Finalizes against a consumer that does not exist, which every check below
/// refuses before the CPI would run.
fn finalize_ix(env: &Env, args: PokeArgs) -> Instruction {
    ix::verifier::poke_finalize(
        env.payer.pubkey(),
        Pubkey::new_unique(),
        Pubkey::new_unique(),
        args,
        vec![],
    )
}

/// Changes the validator set, which stales every open scratch.
fn update_verifier_config(env: &mut Env) {
    let authority = env.verifier_authority.insecure_clone();
    let lift = ix::verifier::lift(authority.pubkey(), vec![validator(0x09).addr]);
    env.send(lift, &[&authority]).unwrap();
}

fn send_open(env: &mut Env, digest: [u8; 32]) -> TxResult {
    let ix = ix::verifier::poke_open(env.payer.pubkey(), WAT, digest);
    env.send(ix, &[])
}

fn send_accumulate(env: &mut Env, sigs: Vec<Signature>) -> TxResult {
    let ix = ix::verifier::poke_accumulate(env.payer.pubkey(), WAT, sigs);
    env.send(ix, &[])
}

fn send_verify(env: &mut Env) -> TxResult {
    let ix = ix::verifier::poke_verify(env.payer.pubkey(), WAT);
    env.send(ix, &[])
}

fn send_finalize(env: &mut Env, args: PokeArgs) -> TxResult {
    let ix = finalize_ix(env, args);
    env.send(ix, &[])
}

fn send_close(env: &mut Env) -> TxResult {
    let ix = ix::verifier::poke_close(env.payer.pubkey(), WAT);
    env.send(ix, &[])
}

//------------------------------------------------------------------------------
// poke_open

#[test]
fn poke_open() {
    let mut env = env();
    send_open(&mut env, digest(PAYLOAD)).unwrap();

    let scratch = scratch(&env);
    assert_eq!(scratch.payer, env.payer.pubkey());
    assert_eq!(scratch.wat, WAT);
    assert_eq!(scratch.digest, digest(PAYLOAD));
    assert_eq!(scratch.signer_count(), 0);
    let cfg: VerifierConfig = env.load(&VerifierConfig::find_pda().0);
    assert_eq!(scratch.validator_set_rev, cfg.validator_set_rev());
    assert_eq!(
        scratch.bump,
        PokeScratch::find_pda(&env.payer.pubkey(), &WAT).1
    );
}

#[test]
fn poke_open_again_clears_signatures() {
    let mut env = opened(2);
    assert_eq!(scratch(&env).signer_count(), 2);

    let next = digest(b"next payload");
    send_open(&mut env, next).unwrap();

    let scratch = scratch(&env);
    assert_eq!(scratch.digest, next);
    assert_eq!(scratch.signer_count(), 0);
}

#[test]
fn poke_open_gives_each_payer_its_own_scratch() {
    let mut env = env();
    send_open(&mut env, digest(PAYLOAD)).unwrap();

    let outsider = env.outsider.insecure_clone();
    let other = digest(b"other payload");
    let ix = ix::verifier::poke_open(outsider.pubkey(), WAT, other);
    env.send(ix, &[&outsider]).unwrap();

    let theirs: PokeScratch = env.fetch(&PokeScratch::find_pda(&outsider.pubkey(), &WAT).0);
    assert_eq!(scratch(&env).digest, digest(PAYLOAD));
    assert_eq!(theirs.digest, other);
}

#[test]
fn poke_open_emits_poke_opened() {
    let mut env = env();
    let meta = send_open(&mut env, digest(PAYLOAD)).unwrap();

    let ev: verifier::PokeOpened = event_of(&meta);
    assert_eq!(ev.wat, WAT);
    assert_eq!(ev.digest, digest(PAYLOAD));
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
    let second = validator(LIFTED[1]).sign(&digest(PAYLOAD));
    send_accumulate(&mut env, vec![second]).unwrap();

    assert_eq!(scratch(&env).signer_count(), 2);
}

#[test]
fn poke_accumulate_fails_if_scratch_is_stale() {
    let mut env = opened(0);
    update_verifier_config(&mut env);

    assert_err(
        send_accumulate(&mut env, sigs(1, &digest(PAYLOAD))),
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
    let sig = validator(UNLIFTED).sign(&digest(PAYLOAD));

    assert_err(send_accumulate(&mut env, vec![sig]), "UnknownValidator");
}

#[test]
fn poke_accumulate_fails_if_signer_repeats() {
    let mut env = opened(1);

    assert_err(
        send_accumulate(&mut env, sigs(1, &digest(PAYLOAD))),
        "DuplicateSigner",
    );
}

#[test]
fn poke_accumulate_fails_if_signature_is_for_another_digest() {
    let mut env = opened(0);
    let other = digest(b"other payload");

    assert_err(
        send_accumulate(&mut env, sigs(1, &other)),
        "UnknownValidator",
    );
}

#[test]
fn poke_accumulate_is_payer_gated() {
    let mut env = opened(0);
    let outsider = env.outsider.insecure_clone();

    let mut ix = ix::verifier::poke_accumulate(env.payer.pubkey(), WAT, sigs(1, &digest(PAYLOAD)));
    swap(&mut ix, env.payer.pubkey(), outsider.pubkey());
    assert_err(env.send(ix, &[&outsider]), "ConstraintSeeds");
}

#[test]
fn poke_accumulate_emits_poke_accumulated() {
    let mut env = opened(0);
    let meta = send_accumulate(&mut env, sigs(2, &digest(PAYLOAD))).unwrap();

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
    let mut env = opened(setup::BAR);
    let meta = send_verify(&mut env).unwrap();

    assert_eq!(
        meta.return_data.data,
        digest(PAYLOAD),
        "the verified digest"
    );
}

#[test]
fn poke_verify_fails_if_bar_is_not_reached() {
    let mut env = opened(setup::BAR - 1);

    assert_err(send_verify(&mut env), "BarNotReached");
}

#[test]
fn poke_verify_fails_if_scratch_is_stale() {
    let mut env = opened(setup::BAR);
    update_verifier_config(&mut env);

    assert_err(send_verify(&mut env), "StaleScratch");
}

#[test]
fn poke_verify_needs_no_signer() {
    let mut env = opened(setup::BAR);

    let ix = ix::verifier::poke_verify(env.payer.pubkey(), WAT);
    assert!(ix.accounts.iter().all(|meta| !meta.is_signer));
    env.send(ix, &[]).unwrap();
}

//------------------------------------------------------------------------------
// poke_finalize

#[test]
fn poke_finalize_fails_if_bar_is_not_reached() {
    let mut env = opened(setup::BAR - 1);

    assert_err(send_finalize(&mut env, args()), "BarNotReached");
}

#[test]
fn poke_finalize_fails_if_scratch_is_stale() {
    let mut env = opened(setup::BAR);
    update_verifier_config(&mut env);

    assert_err(send_finalize(&mut env, args()), "StaleScratch");
}

#[test]
fn poke_finalize_fails_if_wat_is_not_scratch_wat() {
    let mut env = opened(setup::BAR);

    let other = PokeArgs {
        wat: [0xcd; 32],
        ..args()
    };
    let mut ix = finalize_ix(&env, other.clone());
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
    let mut env = opened(setup::BAR);

    let other = PokeArgs {
        payload: b"other payload".to_vec(),
        ..args()
    };
    assert_err(send_finalize(&mut env, other), "ScratchDigestMismatch");
}

#[test]
fn poke_finalize_fails_if_poke_signer_is_wrong() {
    let mut env = opened(setup::BAR);

    let (signer, _bump) = args().find_signer(&verifier::ID);
    let mut ix = finalize_ix(&env, args());
    swap(&mut ix, signer, Pubkey::new_unique());
    assert_err(env.send(ix, &[]), "WrongPokeSigner");
}

#[test]
fn poke_finalize_is_payer_gated() {
    let mut env = opened(setup::BAR);
    let outsider = env.outsider.insecure_clone();

    let mut ix = finalize_ix(&env, args());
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
    send_open(&mut env, digest(PAYLOAD)).unwrap();

    assert_eq!(scratch(&env).signer_count(), 0);
}
