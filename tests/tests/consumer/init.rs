//! `consumer.init_factory`

use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_router as router;
use uscribe_tests::{ix, *};
use uscribe_verifier::VerifierConfig;

/// A chain with the verifier running, which the factory binds to.
fn env() -> Env {
    let mut env = Env::new();
    let init = ix::verifier::init(env.verifier_owner.pubkey(), BAR, env.payer.pubkey());
    env.send(init, &[]).unwrap();
    env
}

/// Sends `init_factory`, paid for by the payer.
fn send_init_factory(env: &mut Env) -> TxResult {
    let ix = ix::consumer::init_factory(env.payer.pubkey());
    env.send(ix, &[])
}

#[test]
fn init_factory() {
    let mut env = env();
    send_init_factory(&mut env).unwrap();

    let factory: consumer::Factory = env.fetch(&consumer::Factory::find_pda().0);
    assert_eq!(factory.verifier_program, uscribe_verifier::ID);
    assert_eq!(factory.verifier_config, VerifierConfig::find_pda().0);
    assert_eq!(factory.router_program, router::ID);
    assert_eq!(factory.bump, consumer::Factory::find_pda().1);
}

#[test]
fn init_factory_fails_if_verifier_program_is_not_executable() {
    let mut env = env();
    let mut ix = ix::consumer::init_factory(env.payer.pubkey());
    swap(&mut ix, uscribe_verifier::ID, env.outsider.pubkey());
    assert_err(env.send(ix, &[]), "ConstraintExecutable");
}

#[test]
fn init_factory_fails_if_router_program_is_not_executable() {
    let mut env = env();
    let mut ix = ix::consumer::init_factory(env.payer.pubkey());
    swap(&mut ix, router::ID, env.outsider.pubkey());
    assert_err(env.send(ix, &[]), "ConstraintExecutable");
}

/// The system program owns the outsider's account, not the verifier.
#[test]
fn init_factory_fails_if_verifier_does_not_own_config() {
    let mut env = env();
    let mut ix = ix::consumer::init_factory(env.payer.pubkey());
    swap(&mut ix, VerifierConfig::find_pda().0, env.outsider.pubkey());
    assert_err(env.send(ix, &[]), "ConstraintOwner");
}

#[test]
fn init_factory_fails_if_payer_is_not_upgrade_authority() {
    let mut env = env();
    let ix = ix::consumer::init_factory(env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

/// The router's program data carries the same upgrade authority, so only the
/// program it belongs to tells the two apart.
#[test]
fn init_factory_fails_if_program_data_is_another_programs() {
    let mut env = env();
    let mut ix = ix::consumer::init_factory(env.payer.pubkey());
    swap(
        &mut ix,
        program_data_address(&consumer::ID),
        program_data_address(&router::ID),
    );
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

/// The seeds bind `verifier_program_data` to `verifier_program`, so a program
/// data of another program cannot stand in for it.
#[test]
fn init_factory_fails_if_verifier_program_data_is_another_programs() {
    let mut env = env();
    let mut ix = ix::consumer::init_factory(env.payer.pubkey());
    swap(
        &mut ix,
        program_data_address(&uscribe_verifier::ID),
        program_data_address(&router::ID),
    );
    assert_err(env.send(ix, &[]), "ConstraintSeeds");
}

#[test]
fn init_factory_fails_if_already_initialized() {
    let mut env = env();
    send_init_factory(&mut env).unwrap();
    assert_err(send_init_factory(&mut env), "already in use");
}
