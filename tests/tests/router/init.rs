//! `router.init_factory`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_single_val_router as router;
use uscribe_tests::{ix, *};

/// Sends `init_factory` under [`Env::router_owner`], paid for by the payer.
fn send_init_factory(env: &mut Env) -> TxResult {
    let ix = ix::router::init_factory(env.router_owner.pubkey(), env.payer.pubkey());
    env.send(ix, &[])
}

#[test]
fn init_factory() {
    let mut env = Env::new();
    send_init_factory(&mut env).unwrap();

    let factory: router::Factory = env.fetch(&router::Factory::find_pda().0);
    assert_eq!(factory.owner, env.router_owner.pubkey());
    assert_eq!(factory.bump, router::Factory::find_pda().1);
}

#[test]
fn init_factory_fails_if_payer_is_not_upgrade_authority() {
    let mut env = Env::new();
    let ix = ix::router::init_factory(env.router_owner.pubkey(), env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

/// The verifier's program data carries the same upgrade authority, so only the
/// program it belongs to tells the two apart.
#[test]
fn init_factory_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    let mut ix = ix::router::init_factory(env.router_owner.pubkey(), env.payer.pubkey());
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
    send_init_factory(&mut env).unwrap();
    assert_err(send_init_factory(&mut env), "already in use");
}

#[test]
fn init_factory_emits_owner_updated() {
    let mut env = Env::new();
    let meta = send_init_factory(&mut env).unwrap();

    let ev: router::OwnerUpdated = event_of(&meta);
    assert_eq!(ev.old_owner, Pubkey::default());
    assert_eq!(ev.new_owner, env.router_owner.pubkey());
}
