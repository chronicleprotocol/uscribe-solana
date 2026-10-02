//! `verifier.set_owner`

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

//------------------------------------------------------------------------------
// set_owner

/// Sends `set_owner` as `authority`, who must sign.
fn send_set_owner(env: &mut Env, authority: &Keypair, new_owner: Pubkey) -> TxResult {
    let ix = ix::verifier::set_owner(authority.pubkey(), new_owner);
    env.send(ix, &[authority])
}

/// The owner of the moment.
fn owner(env: &Env) -> Pubkey {
    env.load::<VerifierConfig>(&VerifierConfig::find_pda().0)
        .owner
}

#[test]
fn set_owner() {
    let mut env = env();
    let authority = env.verifier_owner.insecure_clone();
    let new_owner = env.outsider.pubkey();
    send_set_owner(&mut env, &authority, new_owner).unwrap();

    assert_eq!(owner(&env), new_owner);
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
    assert_eq!(owner(&env), old.pubkey());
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
    assert_eq!(owner(&env), authority.pubkey());
}
