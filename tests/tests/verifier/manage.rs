//! `verifier.set_owner`, `verifier.set_bar` ,`verifier.lift` and
//! `verifier.drop`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::{ix, *};
use uscribe_verifier as verifier;
use uscribe_verifier::VerifierConfig;

/// A chain with the verifier running under [`Env::verifier_owner`].
fn env() -> Env {
    let mut env = Env::new();
    let init = ix::verifier::init(env.verifier_owner.pubkey(), BAR, env.payer.pubkey());
    env.send(init, &[]).unwrap();
    env
}

/// The config of the moment.
fn config(env: &Env) -> VerifierConfig {
    env.load(&VerifierConfig::find_pda().0)
}

/// A validator address in slot `id`. Two addresses with one `id` and
/// different `seed`s contend for the same slot.
fn validator(id: u8, seed: u8) -> [u8; 20] {
    let mut addr = [seed; 20];
    addr[0] = id;
    addr
}

//------------------------------------------------------------------------------
// set_owner

/// Sends `set_owner` as `authority`, who must sign.
fn send_set_owner(env: &mut Env, authority: &Keypair, new_owner: Pubkey) -> TxResult {
    let ix = ix::verifier::set_owner(authority.pubkey(), new_owner);
    env.send(ix, &[authority])
}

#[test]
fn set_owner() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let new_owner = env.outsider.pubkey();
    send_set_owner(&mut env, &authority, new_owner).unwrap();

    assert_eq!(config(&env).owner, new_owner);
}

#[test]
fn set_owner_is_owner_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        send_set_owner(&mut env, &outsider, outsider.pubkey()),
        "NotOwner",
    );
}

#[test]
fn set_owner_revokes_old_owner() {
    let mut env = env();
    let old = env.verifier_owner.insecure_clone();
    let new = env.outsider.insecure_clone();
    send_set_owner(&mut env, &old, new.pubkey()).unwrap();

    assert_err(send_set_owner(&mut env, &old, old.pubkey()), "NotOwner");
    send_set_owner(&mut env, &new, old.pubkey()).unwrap();
    assert_eq!(config(&env).owner, old.pubkey());
}

#[test]
fn set_owner_emits_owner_updated() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let new_owner = env.outsider.pubkey();
    let meta = send_set_owner(&mut env, &authority, new_owner).unwrap();

    let ev: verifier::OwnerUpdated = event_of(&meta);
    assert_eq!(ev.old_owner, authority.pubkey());
    assert_eq!(ev.new_owner, new_owner);
}

#[test]
fn set_owner_emits_nothing_if_owner_is_unchanged() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let meta = send_set_owner(&mut env, &authority, authority.pubkey()).unwrap();

    assert!(events_of::<verifier::OwnerUpdated>(&meta).is_empty());
    assert_eq!(config(&env).owner, authority.pubkey());
}

//------------------------------------------------------------------------------
// set_bar

/// Sends `set_bar` as `authority`, who must sign.
fn send_set_bar(env: &mut Env, authority: &Keypair, bar: u8) -> TxResult {
    let ix = ix::verifier::set_bar(authority.pubkey(), bar);
    env.send(ix, &[authority])
}

#[test]
fn set_bar() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    send_set_bar(&mut env, &authority, BAR + 1).unwrap();

    assert_eq!(config(&env).bar, BAR + 1);
}

#[test]
fn set_bar_is_owner_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(send_set_bar(&mut env, &outsider, BAR + 1), "NotOwner");
}

#[test]
fn set_bar_fails_if_bar_is_zero() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    assert_err(send_set_bar(&mut env, &authority, 0), "InvalidBar");
    assert_eq!(config(&env).bar, BAR);
}

#[test]
fn set_bar_emits_bar_updated() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let meta = send_set_bar(&mut env, &authority, BAR + 1).unwrap();

    let ev: verifier::BarUpdated = event_of(&meta);
    assert_eq!((ev.old_bar, ev.new_bar), (BAR, BAR + 1));
}

#[test]
fn set_bar_emits_nothing_if_bar_is_unchanged() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let meta = send_set_bar(&mut env, &authority, BAR).unwrap();

    assert!(events_of::<verifier::BarUpdated>(&meta).is_empty());
    assert_eq!(config(&env).bar, BAR);
}

//------------------------------------------------------------------------------
// lift

/// Sends `lift` as `authority`, who must sign.
fn send_lift(env: &mut Env, authority: &Keypair, validators: &[[u8; 20]]) -> TxResult {
    let ix = ix::verifier::lift(authority.pubkey(), validators.to_vec());
    env.send(ix, &[authority])
}

#[test]
fn lift() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let addr = validator(7, 1);
    send_lift(&mut env, &authority, &[addr]).unwrap();

    let cfg = config(&env);
    assert_eq!(cfg.validators[7], addr, "an address sits in slot addr[0]");
    assert_eq!(cfg.registry_rev(), 1);
}

#[test]
fn lift_many() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let addrs = [validator(1, 9), validator(2, 9), validator(3, 9)];
    send_lift(&mut env, &authority, &addrs).unwrap();

    let cfg = config(&env);
    for addr in addrs {
        assert_eq!(cfg.validators[addr[0] as usize], addr);
    }
    assert_eq!(cfg.registry_rev(), 1);
}

#[test]
fn lift_is_owner_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        send_lift(&mut env, &outsider, &[validator(7, 1)]),
        "NotOwner",
    );
}

#[test]
fn lift_fails_if_validator_is_zero() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    assert_err(
        send_lift(&mut env, &authority, &[[0u8; 20]]),
        "ZeroValidator",
    );
}

#[test]
fn lift_fails_if_slot_is_taken() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let first = validator(7, 1);
    send_lift(&mut env, &authority, &[first]).unwrap();

    assert_err(
        send_lift(&mut env, &authority, &[validator(7, 2)]),
        "ValidatorSlotTaken",
    );
    assert_eq!(config(&env).validators[7], first);
}

#[test]
fn lift_emits_validator_lifted_and_registry_rev_bumped() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let addr = validator(7, 1);
    let meta = send_lift(&mut env, &authority, &[addr]).unwrap();

    let lifted: verifier::ValidatorLifted = event_of(&meta);
    assert_eq!(lifted.validator, addr);
    let bumped: verifier::RegistryRevBumped = event_of(&meta);
    assert_eq!(bumped.new_rev, 1);
}

#[test]
fn lift_emits_nothing_if_validator_is_already_lifted() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let addr = validator(7, 1);
    send_lift(&mut env, &authority, &[addr]).unwrap();
    let meta = send_lift(&mut env, &authority, &[addr]).unwrap();

    assert!(events_of::<verifier::ValidatorLifted>(&meta).is_empty());
    assert!(events_of::<verifier::RegistryRevBumped>(&meta).is_empty());
    assert_eq!(config(&env).registry_rev(), 1);
}

//------------------------------------------------------------------------------
// drop

/// Sends `drop` as `authority`, who must sign.
fn send_drop(env: &mut Env, authority: &Keypair, ids: &[u8]) -> TxResult {
    let ix = ix::verifier::drop(authority.pubkey(), ids.to_vec());
    env.send(ix, &[authority])
}

#[test]
fn drop() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    send_lift(&mut env, &authority, &[validator(7, 1)]).unwrap();
    send_drop(&mut env, &authority, &[7]).unwrap();

    let cfg = config(&env);
    assert_eq!(cfg.validators[7], [0u8; 20]);
    assert_eq!(cfg.registry_rev(), 2);
}

#[test]
fn drop_is_owner_gated() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    send_lift(&mut env, &authority, &[validator(7, 1)]).unwrap();

    let outsider = env.outsider.insecure_clone();
    assert_err(send_drop(&mut env, &outsider, &[7]), "NotOwner");
}

#[test]
fn drop_frees_slot() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    send_lift(&mut env, &authority, &[validator(7, 1)]).unwrap();
    send_drop(&mut env, &authority, &[7]).unwrap();

    let other = validator(7, 2);
    send_lift(&mut env, &authority, &[other]).unwrap();
    assert_eq!(config(&env).validators[7], other);
}

#[test]
fn drop_emits_validator_dropped_and_registry_rev_bumped() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let addr = validator(7, 1);
    send_lift(&mut env, &authority, &[addr]).unwrap();
    let meta = send_drop(&mut env, &authority, &[7]).unwrap();

    let dropped: verifier::ValidatorDropped = event_of(&meta);
    assert_eq!(dropped.validator, addr, "the event names who left");
    let bumped: verifier::RegistryRevBumped = event_of(&meta);
    assert_eq!(bumped.new_rev, 2);
}

#[test]
fn drop_emits_nothing_if_slot_is_empty() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let meta = send_drop(&mut env, &authority, &[7]).unwrap();

    assert!(events_of::<verifier::ValidatorDropped>(&meta).is_empty());
    assert!(events_of::<verifier::RegistryRevBumped>(&meta).is_empty());
    assert_eq!(config(&env).registry_rev(), 0);
}
