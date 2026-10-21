//! `verifier.init`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_tests::{ix, *};
use uscribe_verifier::VerifierConfig;

/// An empty chain.
fn env() -> Env {
    Env::new()
}

fn send_init(env: &mut Env) -> TxResult {
    let ix = ix::verifier::init(env.verifier_authority.pubkey(), env.payer.pubkey());
    env.send(ix, &[])
}

#[test]
fn init() {
    let mut env = env();
    send_init(&mut env).unwrap();

    let cfg: VerifierConfig = env.load(&VerifierConfig::find_pda().0);
    assert_eq!(cfg.authority, env.verifier_authority.pubkey());
    assert_eq!(cfg.validator_set_rev, [0u8; 8]);
    assert!(cfg.validators.iter().all(|v| *v == [0u8; 20]));
}

#[test]
fn init_sets_bar_to_max() {
    let mut env = env();
    send_init(&mut env).unwrap();

    let cfg: VerifierConfig = env.load(&VerifierConfig::find_pda().0);
    assert_eq!(cfg.bar, u8::MAX);
}

#[test]
fn init_fails_if_payer_is_not_upgrade_authority() {
    let mut env = env();
    let ix = ix::verifier::init(env.verifier_authority.pubkey(), env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn init_fails_if_program_data_is_another_programs() {
    let mut env = env();
    let mut ix = ix::verifier::init(env.verifier_authority.pubkey(), env.payer.pubkey());
    swap(
        &mut ix,
        program_data_address(&uscribe_verifier::ID),
        program_data_address(&uscribe_single_val_router::ID),
    );
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

#[test]
fn init_fails_if_already_initialized() {
    let mut env = env();
    send_init(&mut env).unwrap();
    assert_err(send_init(&mut env), "already in use");
}

#[test]
fn init_emits_authority_updated_and_bar_updated() {
    let mut env = env();
    let meta = send_init(&mut env).unwrap();

    let authority: uscribe_verifier::VerifierAuthorityUpdated = event_of(&meta);
    assert_eq!(authority.old_authority, Pubkey::default());
    assert_eq!(authority.new_authority, env.verifier_authority.pubkey());

    let bar: uscribe_verifier::BarUpdated = event_of(&meta);
    assert_eq!((bar.old_bar, bar.new_bar), (0, u8::MAX));
}
