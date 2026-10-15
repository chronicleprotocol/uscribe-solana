//! `router.init_factory`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use uscribe_single_val_router as router;
use uscribe_tests::{ix, *};

/// An empty chain.
fn env() -> Env {
    Env::new()
}

fn send_init_factory(env: &mut Env) -> TxResult {
    env.send(
        ix::single_val::router::init_factory(env.router_authority.pubkey(), env.payer.pubkey()),
        &[],
    )
}

#[test]
fn init_factory() {
    let mut env = env();
    send_init_factory(&mut env).unwrap();

    let factory: router::RouterFactory = env.fetch(&router::RouterFactory::find_pda().0);
    assert_eq!(factory.authority, env.router_authority.pubkey());
    assert_eq!(factory.bump, router::RouterFactory::find_pda().1);
}

#[test]
fn init_factory_fails_if_payer_is_not_upgrade_authority() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        env.send(
            ix::single_val::router::init_factory(
                env.router_authority.pubkey(),
                env.outsider.pubkey(),
            ),
            &[&outsider],
        ),
        "NotUpgradeAuthority",
    );
}

#[test]
fn init_factory_fails_if_program_data_is_another_programs() {
    let mut env = env();
    let mut ix =
        ix::single_val::router::init_factory(env.router_authority.pubkey(), env.payer.pubkey());
    swap(
        &mut ix,
        program_data_address(&router::ID),
        program_data_address(&uscribe_verifier::ID),
    );
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

#[test]
fn init_factory_fails_if_already_initialized() {
    let mut env = env();
    send_init_factory(&mut env).unwrap();
    assert_err(send_init_factory(&mut env), "already in use");
}

#[test]
fn init_factory_emits_authority_updated() {
    let mut env = env();
    let meta = send_init_factory(&mut env).unwrap();

    let ev: router::RouterAuthorityUpdated = event_of(&meta);
    assert_eq!(ev.old_authority, Pubkey::default());
    assert_eq!(ev.new_authority, env.router_authority.pubkey());
}
