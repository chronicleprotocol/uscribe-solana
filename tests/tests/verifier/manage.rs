//! `verifier.set_authority`, `verifier.set_bar` ,`verifier.lift` and
//! `verifier.drop`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::{ix, setup, *};
use uscribe_verifier as verifier;
use uscribe_verifier::VerifierConfig;

/// A chain with only the verifier running.
fn env() -> Env {
    setup::verifier(&[])
}

/// The current config.
fn config(env: &Env) -> VerifierConfig {
    env.load(&VerifierConfig::find_pda().0)
}

//------------------------------------------------------------------------------
// set_authority

fn send_set_authority(env: &mut Env, authority: &Keypair, new_authority: Pubkey) -> TxResult {
    let ix = ix::verifier::set_authority(authority.pubkey(), new_authority);
    env.send(ix, &[authority])
}

#[test]
fn set_authority() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let new_authority = env.outsider.pubkey();
    send_set_authority(&mut env, &authority, new_authority).unwrap();

    assert_eq!(config(&env).authority, new_authority);
}

#[test]
fn set_authority_is_authority_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        send_set_authority(&mut env, &outsider, outsider.pubkey()),
        "NotAuthority",
    );
}

#[test]
fn set_authority_revokes_old_authority() {
    let mut env = env();
    let old = env.verifier_authority.insecure_clone();
    let new = env.outsider.insecure_clone();
    send_set_authority(&mut env, &old, new.pubkey()).unwrap();

    assert_err(
        send_set_authority(&mut env, &old, old.pubkey()),
        "NotAuthority",
    );
    send_set_authority(&mut env, &new, old.pubkey()).unwrap();
    assert_eq!(config(&env).authority, old.pubkey());
}

#[test]
fn set_authority_emits_authority_updated() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let new_authority = env.outsider.pubkey();
    let meta = send_set_authority(&mut env, &authority, new_authority).unwrap();

    let ev: verifier::VerifierAuthorityUpdated = event_of(&meta);
    assert_eq!(ev.old_authority, authority.pubkey());
    assert_eq!(ev.new_authority, new_authority);
}

#[test]
fn set_authority_emits_nothing_if_authority_is_unchanged() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let meta = send_set_authority(&mut env, &authority, authority.pubkey()).unwrap();

    assert!(events_of::<verifier::VerifierAuthorityUpdated>(&meta).is_empty());
    assert_eq!(config(&env).authority, authority.pubkey());
}

//------------------------------------------------------------------------------
// set_bar

fn send_set_bar(env: &mut Env, authority: &Keypair, bar: u8) -> TxResult {
    let ix = ix::verifier::set_bar(authority.pubkey(), bar);
    env.send(ix, &[authority])
}

#[test]
fn set_bar() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    send_set_bar(&mut env, &authority, setup::BAR + 1).unwrap();

    assert_eq!(config(&env).bar, setup::BAR + 1);
}

#[test]
fn set_bar_is_authority_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        send_set_bar(&mut env, &outsider, setup::BAR + 1),
        "NotAuthority",
    );
}

#[test]
fn set_bar_fails_if_bar_is_zero() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    assert_err(send_set_bar(&mut env, &authority, 0), "InvalidBar");
    assert_eq!(config(&env).bar, setup::BAR);
}

#[test]
fn set_bar_emits_bar_updated() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let meta = send_set_bar(&mut env, &authority, setup::BAR + 1).unwrap();

    let ev: verifier::BarUpdated = event_of(&meta);
    assert_eq!((ev.old_bar, ev.new_bar), (setup::BAR, setup::BAR + 1));
}

#[test]
fn set_bar_emits_nothing_if_bar_is_unchanged() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let meta = send_set_bar(&mut env, &authority, setup::BAR).unwrap();

    assert!(events_of::<verifier::BarUpdated>(&meta).is_empty());
    assert_eq!(config(&env).bar, setup::BAR);
}

//------------------------------------------------------------------------------
// lift

fn send_lift(env: &mut Env, authority: &Keypair, validators: &[[u8; 20]]) -> TxResult {
    let ix = ix::verifier::lift(authority.pubkey(), validators.to_vec());
    env.send(ix, &[authority])
}

#[test]
fn lift() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    send_lift(&mut env, &authority, &[addr]).unwrap();

    let cfg = config(&env);
    assert_eq!(
        cfg.validators[0x07], addr,
        "an address sits in slot addr[0]"
    );
    assert_eq!(cfg.validator_set_rev(), 1);
}

#[test]
fn lift_many() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addrs = [
        validator(0x01).addr,
        validator(0x02).addr,
        validator(0x03).addr,
    ];
    send_lift(&mut env, &authority, &addrs).unwrap();

    let cfg = config(&env);
    for addr in addrs {
        assert_eq!(cfg.validators[addr[0] as usize], addr);
    }
    assert_eq!(cfg.validator_set_rev(), 1);
}

#[test]
fn lift_is_authority_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    assert_err(
        send_lift(&mut env, &outsider, &[validator(0x07).addr]),
        "NotAuthority",
    );
}

#[test]
fn lift_fails_if_validator_is_zero() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    assert_err(
        send_lift(&mut env, &authority, &[[0u8; 20]]),
        "ZeroValidator",
    );
}

#[test]
fn lift_fails_if_slot_is_taken() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let first = validator(0x07).addr;
    send_lift(&mut env, &authority, &[first]).unwrap();

    assert_err(
        send_lift(&mut env, &authority, &[colliding_validator(0x07).addr]),
        "ValidatorSlotTaken",
    );
    assert_eq!(config(&env).validators[0x07], first);
}

#[test]
fn lift_emits_validator_lifted_and_validator_set_rev_bumped() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    let meta = send_lift(&mut env, &authority, &[addr]).unwrap();

    let lifted: verifier::ValidatorLifted = event_of(&meta);
    assert_eq!(lifted.validator, addr);
    let bumped: verifier::ValidatorSetRevBumped = event_of(&meta);
    assert_eq!(bumped.new_rev, 1);
}

#[test]
fn lift_emits_nothing_if_validator_is_already_lifted() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    send_lift(&mut env, &authority, &[addr]).unwrap();
    let meta = send_lift(&mut env, &authority, &[addr]).unwrap();

    assert!(events_of::<verifier::ValidatorLifted>(&meta).is_empty());
    assert!(events_of::<verifier::ValidatorSetRevBumped>(&meta).is_empty());
    assert_eq!(config(&env).validator_set_rev(), 1);
}

//------------------------------------------------------------------------------
// drop

fn send_drop(env: &mut Env, authority: &Keypair, validators: &[[u8; 20]]) -> TxResult {
    let ix = ix::verifier::drop(authority.pubkey(), validators.to_vec());
    env.send(ix, &[authority])
}

#[test]
fn drop() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    send_lift(&mut env, &authority, &[addr]).unwrap();
    send_drop(&mut env, &authority, &[addr]).unwrap();

    let cfg = config(&env);
    assert_eq!(cfg.validators[0x07], [0u8; 20]);
    assert_eq!(cfg.validator_set_rev(), 2);
}

#[test]
fn drop_is_authority_gated() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    send_lift(&mut env, &authority, &[addr]).unwrap();

    let outsider = env.outsider.insecure_clone();
    assert_err(send_drop(&mut env, &outsider, &[addr]), "NotAuthority");
}

#[test]
fn drop_fails_if_validator_is_zero() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    assert_err(
        send_drop(&mut env, &authority, &[[0u8; 20]]),
        "ZeroValidator",
    );
}

#[test]
fn drop_frees_slot() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    send_lift(&mut env, &authority, &[addr]).unwrap();
    send_drop(&mut env, &authority, &[addr]).unwrap();

    let other = colliding_validator(0x07).addr;
    send_lift(&mut env, &authority, &[other]).unwrap();
    assert_eq!(config(&env).validators[0x07], other);
}

#[test]
fn drop_emits_validator_dropped_and_validator_set_rev_bumped() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let addr = validator(0x07).addr;
    send_lift(&mut env, &authority, &[addr]).unwrap();
    let meta = send_drop(&mut env, &authority, &[addr]).unwrap();

    let dropped: verifier::ValidatorDropped = event_of(&meta);
    assert_eq!(dropped.validator, addr, "the event names who left");
    let bumped: verifier::ValidatorSetRevBumped = event_of(&meta);
    assert_eq!(bumped.new_rev, 2);
}

#[test]
fn drop_emits_nothing_if_slot_is_empty() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let meta = send_drop(&mut env, &authority, &[validator(0x07).addr]).unwrap();

    assert!(events_of::<verifier::ValidatorDropped>(&meta).is_empty());
    assert!(events_of::<verifier::ValidatorSetRevBumped>(&meta).is_empty());
    assert_eq!(config(&env).validator_set_rev(), 0);
}

#[test]
fn drop_emits_nothing_if_slot_holds_another_validator() {
    let mut env = env();
    let authority = env.verifier_authority.insecure_clone();
    let lifted = validator(0x07).addr;
    send_lift(&mut env, &authority, &[lifted]).unwrap();

    let other = colliding_validator(0x07).addr;
    let meta = send_drop(&mut env, &authority, &[other]).unwrap();

    assert!(events_of::<verifier::ValidatorDropped>(&meta).is_empty());
    assert!(events_of::<verifier::ValidatorSetRevBumped>(&meta).is_empty());
    let cfg = config(&env);
    assert_eq!(cfg.validators[0x07], lifted, "the slot still holds its own");
    assert_eq!(cfg.validator_set_rev(), 1);
}
