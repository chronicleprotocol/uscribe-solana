//! `verifier.init`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_tests::*;

#[test]
fn init() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();

    let cfg = env.verifier_config();
    assert_eq!(cfg.owner, env.verifier_owner.pubkey());
    assert_eq!(cfg.bar, BAR);
    assert_eq!(cfg.registry_rev, [0u8; 8]);
    assert!(cfg.validators.iter().all(|v| *v == [0u8; 20]));
}

#[test]
fn init_fails_if_bar_is_zero() {
    let mut env = Env::new();
    assert_err(
        env.init_verifier(env.verifier_owner.pubkey(), 0),
        "InvalidBar",
    );
}

#[test]
fn init_fails_if_payer_is_not_upgrade_authority() {
    let mut env = Env::new();
    let ix = env.init_verifier_ix(env.verifier_owner.pubkey(), BAR, env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

/// The router's program data carries the same upgrade authority, so only the
/// program it belongs to tells the two apart.
#[test]
fn init_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    let mut ix = env.init_verifier_ix(env.verifier_owner.pubkey(), BAR, env.payer.pubkey());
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
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    assert_err(
        env.init_verifier(env.verifier_owner.pubkey(), BAR),
        "already in use",
    );
}

#[test]
fn init_emits_owner_updated_and_bar_updated() {
    let mut env = Env::new();
    let meta = env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();

    let owner: uscribe_verifier::OwnerUpdated = event_of(&meta);
    assert_eq!(owner.old_owner, Pubkey::default());
    assert_eq!(owner.new_owner, env.verifier_owner.pubkey());

    let bar: uscribe_verifier::BarUpdated = event_of(&meta);
    assert_eq!((bar.old_bar, bar.new_bar), (0, BAR));
}
