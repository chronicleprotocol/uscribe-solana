//! `verifier.init`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_tests::{ix, *};
use uscribe_verifier::VerifierConfig;

/// Sends `init` under [`Env::verifier_owner`], paid for by the payer.
fn send_init(env: &mut Env, bar: u8) -> TxResult {
    let ix = ix::verifier::init(env.verifier_owner.pubkey(), bar, env.payer.pubkey());
    env.send(ix, &[])
}

#[test]
fn init() {
    let mut env = Env::new();
    send_init(&mut env, BAR).unwrap();

    let cfg: VerifierConfig = env.load(&VerifierConfig::find_pda().0);
    assert_eq!(cfg.owner, env.verifier_owner.pubkey());
    assert_eq!(cfg.bar, BAR);
    assert_eq!(cfg.registry_rev, [0u8; 8]);
    assert!(cfg.validators.iter().all(|v| *v == [0u8; 20]));
}

#[test]
fn init_fails_if_bar_is_zero() {
    let mut env = Env::new();
    assert_err(send_init(&mut env, 0), "InvalidBar");
}

#[test]
fn init_fails_if_payer_is_not_upgrade_authority() {
    let mut env = Env::new();
    let ix = ix::verifier::init(env.verifier_owner.pubkey(), BAR, env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

/// The router's program data carries the same upgrade authority, so only the
/// program it belongs to tells the two apart.
#[test]
fn init_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    let mut ix = ix::verifier::init(env.verifier_owner.pubkey(), BAR, env.payer.pubkey());
    swap(
        &mut ix,
        program_data_address(&uscribe_verifier::ID),
        program_data_address(&uscribe_single_val_router::ID),
    );
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

#[test]
fn init_fails_if_already_initialized() {
    let mut env = Env::new();
    send_init(&mut env, BAR).unwrap();
    assert_err(send_init(&mut env, BAR), "already in use");
}

#[test]
fn init_emits_owner_updated_and_bar_updated() {
    let mut env = Env::new();
    let meta = send_init(&mut env, BAR).unwrap();

    let owner: uscribe_verifier::OwnerUpdated = event_of(&meta);
    assert_eq!(owner.old_owner, Pubkey::default());
    assert_eq!(owner.new_owner, env.verifier_owner.pubkey());

    let bar: uscribe_verifier::BarUpdated = event_of(&meta);
    assert_eq!((bar.old_bar, bar.new_bar), (0, BAR));
}
