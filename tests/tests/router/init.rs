//! `router.init_factory`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_single_val_router as router;
use uscribe_tests::*;

#[test]
fn init_factory() {
    let mut env = Env::new();
    env.init_router_factory(env.router_owner.pubkey()).unwrap();

    let factory = env.router_factory();
    assert_eq!(factory.owner, env.router_owner.pubkey());
    assert_eq!(factory.bump, router::Factory::find_pda().1);
}

#[test]
fn init_factory_fails_if_payer_is_not_upgrade_authority() {
    let mut env = Env::new();
    let ix = env.init_router_factory_ix(env.router_owner.pubkey(), env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

/// The verifier's program data carries the same upgrade authority, so only the
/// program it belongs to tells the two apart.
#[test]
fn init_factory_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    let mut ix = env.init_router_factory_ix(env.router_owner.pubkey(), env.payer.pubkey());
    swap(
        &mut ix,
        program_data_address(&router::ID),
        program_data_address(&uscribe_verifier::ID),
    );
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

#[test]
fn init_factory_fails_if_already_initialized() {
    let mut env = Env::new();
    env.init_router_factory(env.router_owner.pubkey()).unwrap();
    assert_err(
        env.init_router_factory(env.router_owner.pubkey()),
        "already in use",
    );
}

#[test]
fn init_factory_emits_owner_updated() {
    let mut env = Env::new();
    let meta = env.init_router_factory(env.router_owner.pubkey()).unwrap();

    let ev: router::OwnerUpdated = event_of(&meta);
    assert_eq!(ev.old_owner, Pubkey::default());
    assert_eq!(ev.new_owner, env.router_owner.pubkey());
}
