//! `verifier.init`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_tests::{ix, setup, *};
use uscribe_verifier::VerifierConfig;

/// An empty chain.
fn env() -> Env {
    Env::new()
}

fn send_init(env: &mut Env, bar: u8) -> TxResult {
    let ix = ix::verifier::init(env.verifier_owner.pubkey(), bar, env.payer.pubkey());
    env.send(ix, &[])
}

#[test]
fn init() {
    let mut env = env();
    send_init(&mut env, setup::BAR).unwrap();

    let cfg: VerifierConfig = env.load(&VerifierConfig::find_pda().0);
    assert_eq!(cfg.owner, env.verifier_owner.pubkey());
    assert_eq!(cfg.bar, setup::BAR);
    assert_eq!(cfg.validator_set_rev, [0u8; 8]);
    assert!(cfg.validators.iter().all(|v| *v == [0u8; 20]));
}

#[test]
fn init_fails_if_bar_is_zero() {
    let mut env = env();
    assert_err(send_init(&mut env, 0), "InvalidBar");
}

#[test]
fn init_fails_if_payer_is_not_upgrade_authority() {
    let mut env = env();
    let ix = ix::verifier::init(
        env.verifier_owner.pubkey(),
        setup::BAR,
        env.outsider.pubkey(),
    );
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn init_fails_if_program_data_is_another_programs() {
    let mut env = env();
    let mut ix = ix::verifier::init(env.verifier_owner.pubkey(), setup::BAR, env.payer.pubkey());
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
    send_init(&mut env, setup::BAR).unwrap();
    assert_err(send_init(&mut env, setup::BAR), "already in use");
}

#[test]
fn init_emits_owner_updated_and_bar_updated() {
    let mut env = env();
    let meta = send_init(&mut env, setup::BAR).unwrap();

    let owner: uscribe_verifier::OwnerUpdated = event_of(&meta);
    assert_eq!(owner.old_owner, Pubkey::default());
    assert_eq!(owner.new_owner, env.verifier_owner.pubkey());

    let bar: uscribe_verifier::BarUpdated = event_of(&meta);
    assert_eq!((bar.old_bar, bar.new_bar), (0, setup::BAR));
}
