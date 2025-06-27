//! Initialization paths

use solana_sdk::signature::Signer;
use uscribe_tests::*;

//------------------------------------------------------------------------------
// verifier.initialize

#[test]
fn verifier_initialize_rejects_zero_bar() {
    let mut env = Env::new();
    assert_err(env.init_verifier(env.verifier_owner.pubkey(), 0), "InvalidBar");
}

#[test]
fn verifier_initialize_rejects_non_upgrade_authority_payer() {
    let mut env = Env::new();
    let ix = env.init_verifier_ix(env.verifier_owner.pubkey(), BAR, env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn verifier_initialize_sets_owner_and_bar() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let cfg = env.verifier_cfg();
    assert_eq!(cfg.owner, env.verifier_owner.pubkey());
    assert_eq!(cfg.bar, BAR);
    assert!(cfg.validators.iter().all(|v| *v == [0u8; 20]));
}

#[test]
fn verifier_initialize_cannot_run_twice() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    assert_err(env.init_verifier(env.verifier_owner.pubkey(), BAR), "already in use");
}

//------------------------------------------------------------------------------
// val.init_factory

#[test]
fn val_init_factory_rejects_config_not_owned_by_verifier() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(
        env.factory_owner.pubkey(),
        env.payer.pubkey(),
    );
    // Account 2 is `verifier_config`. The system program owns the outsider's
    // account.
    ix.accounts[2].pubkey = env.outsider.pubkey();
    assert_err(env.send(ix, &[]), "ConstraintOwner");
}

#[test]
fn val_init_factory_rejects_non_executable_verifier_program() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(
        env.factory_owner.pubkey(),
        env.payer.pubkey(),
    );
    // Account 1 is `verifier_program`.
    ix.accounts[1].pubkey = env.outsider.pubkey();
    assert_err(env.send(ix, &[]), "ConstraintExecutable");
}

#[test]
fn val_init_factory_rejects_non_upgrade_authority_payer() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let ix = env.init_val_factory_ix(
        env.factory_owner.pubkey(),
        env.outsider.pubkey(),
    );
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn val_init_factory_binds_verifier_and_roles() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    env.init_val_factory(env.factory_owner.pubkey())
        .unwrap();
    let f: uscribe_single_val_consumer::Factory = env.fetch(&val_factory());
    assert_eq!(f.owner, env.factory_owner.pubkey());
    assert_eq!(f.verifier_program, verifier::ID);
    assert_eq!(f.verifier_config, verifier_config());
}

#[test]
fn val_init_factory_cannot_run_twice() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    env.init_val_factory(env.factory_owner.pubkey())
        .unwrap();
    assert_err(
        env.init_val_factory(env.factory_owner.pubkey()),
        "already in use",
    );
}

//------------------------------------------------------------------------------
// router.init_factory

#[test]
fn router_init_factory_rejects_non_upgrade_authority_payer() {
    let mut env = Env::new();
    let ix = env.init_router_factory_ix(
        env.factory_owner.pubkey(),
        env.outsider.pubkey(),
    );
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn router_init_factory_records_roles() {
    let mut env = Env::new();
    env.init_router_factory(env.factory_owner.pubkey())
        .unwrap();
    let f: uscribe_single_val_router::Factory = env.fetch(&router_factory());
    assert_eq!(f.owner, env.factory_owner.pubkey());
}

#[test]
fn router_init_factory_cannot_run_twice() {
    let mut env = Env::new();
    env.init_router_factory(env.factory_owner.pubkey())
        .unwrap();
    assert_err(
        env.init_router_factory(env.factory_owner.pubkey()),
        "already in use",
    );
}
