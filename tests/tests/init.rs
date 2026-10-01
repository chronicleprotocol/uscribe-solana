//! Initialization paths

use solana_sdk::signature::Signer;
use uscribe_tests::*;

//------------------------------------------------------------------------------
// verifier.initialize

#[test]
fn verifier_initialize_rejects_zero_bar() {
    let mut env = Env::new();
    assert_err(
        env.init_verifier(env.verifier_owner.pubkey(), 0),
        "InvalidBar",
    );
}

#[test]
fn verifier_initialize_rejects_non_upgrade_authority_payer() {
    let mut env = Env::new();
    let ix = env.init_verifier_ix(env.verifier_owner.pubkey(), BAR, env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn verifier_initialize_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    let mut ix = env.init_verifier_ix(env.verifier_owner.pubkey(), BAR, env.payer.pubkey());
    // Account 3 is `program_data`. Same upgrade authority, other program.
    ix.accounts[3].pubkey = program_data_address(&uscribe_single_val_router::ID);
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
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
    assert_err(
        env.init_verifier(env.verifier_owner.pubkey(), BAR),
        "already in use",
    );
}

//------------------------------------------------------------------------------
// consumer.init_factory

#[test]
fn consumer_init_factory_rejects_config_not_owned_by_verifier() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(env.payer.pubkey());
    // Account 2 is `verifier_config`. The system program owns the outsider's
    // account.
    ix.accounts[2].pubkey = env.outsider.pubkey();
    assert_err(env.send(ix, &[]), "ConstraintOwner");
}

#[test]
fn consumer_init_factory_rejects_non_executable_verifier_program() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(env.payer.pubkey());
    // Account 1 is `verifier_program`.
    ix.accounts[1].pubkey = env.outsider.pubkey();
    assert_err(env.send(ix, &[]), "ConstraintExecutable");
}

#[test]
fn consumer_init_factory_rejects_non_executable_router_program() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(env.payer.pubkey());
    // Account 3 is `router_program`.
    ix.accounts[3].pubkey = env.outsider.pubkey();
    assert_err(env.send(ix, &[]), "ConstraintExecutable");
}

#[test]
fn consumer_init_factory_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(env.payer.pubkey());
    // Account 6 is `program_data`. Same upgrade authority, other program.
    ix.accounts[6].pubkey = program_data_address(&uscribe_single_val_router::ID);
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

#[test]
fn consumer_init_factory_rejects_a_wrong_verifier_program_data() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let mut ix = env.init_val_factory_ix(env.payer.pubkey());
    // Account 7 is `verifier_program_data`.
    ix.accounts[7].pubkey = program_data_address(&uscribe_single_val_router::ID);
    assert_err(env.send(ix, &[]), "ConstraintSeeds");
}

#[test]
fn consumer_init_factory_rejects_non_upgrade_authority_payer() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let ix = env.init_val_factory_ix(env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn consumer_init_factory_binds_the_verifier() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    env.init_val_factory().unwrap();
    let f: uscribe_single_val_consumer::Factory = env.fetch(&val_factory());
    assert_eq!(f.verifier_program, uscribe_verifier::ID);
    assert_eq!(f.verifier_config, verifier_config());
    assert_eq!(f.router_program, uscribe_single_val_router::ID);
}

#[test]
fn consumer_init_factory_cannot_run_twice() {
    let mut env = Env::new();
    env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    env.init_val_factory().unwrap();
    assert_err(env.init_val_factory(), "already in use");
}

//------------------------------------------------------------------------------
// router.init_factory

#[test]
fn router_init_factory_rejects_non_upgrade_authority_payer() {
    let mut env = Env::new();
    let ix = env.init_router_factory_ix(env.factory_owner.pubkey(), env.outsider.pubkey());
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotUpgradeAuthority");
}

#[test]
fn router_init_factory_fails_if_program_data_is_another_programs() {
    let mut env = Env::new();
    let mut ix = env.init_router_factory_ix(env.factory_owner.pubkey(), env.payer.pubkey());
    // Account 3 is `program_data`. Same upgrade authority, other program.
    ix.accounts[3].pubkey = program_data_address(&uscribe_verifier::ID);
    assert_err(env.send(ix, &[]), "NotUpgradeAuthority");
}

#[test]
fn router_init_factory_records_roles() {
    let mut env = Env::new();
    env.init_router_factory(env.factory_owner.pubkey()).unwrap();
    let f: uscribe_single_val_router::Factory = env.fetch(&router_factory());
    assert_eq!(f.owner, env.factory_owner.pubkey());
}

#[test]
fn router_init_factory_cannot_run_twice() {
    let mut env = Env::new();
    env.init_router_factory(env.factory_owner.pubkey()).unwrap();
    assert_err(
        env.init_router_factory(env.factory_owner.pubkey()),
        "already in use",
    );
}

//------------------------------------------------------------------------------
// Events at init, and the shared upgrade authority

#[test]
fn verifier_initialize_emits_owner_and_bar() {
    let mut env = Env::new();
    let meta = env.init_verifier(env.verifier_owner.pubkey(), BAR).unwrap();
    let owner: uscribe_verifier::OwnerUpdated = event_of(&meta);
    assert_eq!(owner.new_owner, env.verifier_owner.pubkey());
    let bar: uscribe_verifier::BarUpdated = event_of(&meta);
    assert_eq!((bar.old_bar, bar.new_bar), (0, BAR));
}

#[test]
fn router_init_factory_emits_owner_updated() {
    let mut env = Env::new();
    let meta = env.init_router_factory(env.factory_owner.pubkey()).unwrap();
    let ev: uscribe_single_val_router::OwnerUpdated = event_of(&meta);
    assert_eq!(
        (ev.old_owner, ev.new_owner),
        (
            solana_sdk::pubkey::Pubkey::default(),
            env.factory_owner.pubkey()
        )
    );
}

#[test]
fn consumer_init_factory_rejects_a_verifier_under_another_upgrade_authority() {
    let mut env = Env::new();
    let other = env.outsider.insecure_clone();
    env.reinstall_program(uscribe_verifier::ID, "uscribe_verifier", other.pubkey());
    // The verifier's own init needs its authority as the payer.
    let ix = env.init_verifier_ix(env.verifier_owner.pubkey(), BAR, other.pubkey());
    env.send(ix, &[&other]).unwrap();

    assert_err(env.init_val_factory(), "UpgradeAuthorityMismatch");
}
