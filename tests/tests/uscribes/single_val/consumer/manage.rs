//! `consumer.create`

use anchor_lang::prelude::Pubkey;
use solana_program::keccak;
use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::MAX_LEN_NAME;
use uscribe_single_val_router as router;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};
use uscribe_verifier::VerifierConfig;

/// A default wired chain setup.
fn env() -> Env {
    sv::wired()
}

/// The router every consumer below links to.
fn router(env: &Env) -> Pubkey {
    sv::router_pda(env)
}

/// The consumer of `(creator, nonce)`.
fn consumer(env: &Env, creator: &Pubkey, nonce: u64) -> consumer::Consumer {
    env.fetch(&consumer::Consumer::find_pda(creator, nonce).0)
}

fn send_create(env: &mut Env, name: &str, nonce: u64) -> TxResult {
    let payer = env.payer.pubkey();
    let ix = ix::single_val::consumer::create(payer, payer, router(env), name, nonce);
    env.send(ix, &[])
}

#[test]
fn create() {
    let mut env = env();
    send_create(&mut env, sv::OTHER_NAME, sv::NEXT_FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let child = consumer(&env, &creator, sv::NEXT_FREE_NONCE);
    assert_eq!(
        child.wat,
        keccak::hash(sv::OTHER_NAME.as_bytes()).to_bytes()
    );
    assert_eq!(child.name, sv::OTHER_NAME);
    assert_eq!(child.decimals, consumer::Consumer::DECIMALS);
    assert_eq!(child.creator, creator);
    assert_eq!(child.nonce, sv::NEXT_FREE_NONCE);
    assert_eq!(child.router, router(&env));
    assert_eq!(
        child.bump,
        consumer::Consumer::find_pda(&creator, sv::NEXT_FREE_NONCE).1
    );

    // Copied from the factory, so a consumer never reads it again.
    assert_eq!(child.verifier_program, uscribe_verifier::ID);
    assert_eq!(child.verifier_config, VerifierConfig::find_pda().0);
    assert_eq!(child.router_program, router::ID);

    // Nothing is poked yet.
    assert_eq!((child.val, child.age), (0, 0));
    assert_eq!((child.poke_age, child.poke_slot), (0, 0));
    assert_eq!(child.proof_uri, "");
}

#[test]
fn create_name_at_max_len() {
    let mut env = env();
    let name = "n".repeat(MAX_LEN_NAME);
    send_create(&mut env, &name, sv::NEXT_FREE_NONCE).unwrap();

    assert_eq!(
        consumer(&env, &env.payer.pubkey(), sv::NEXT_FREE_NONCE).name,
        name
    );
}

#[test]
fn create_pays_from_another_key() {
    let mut env = env();
    let creator = env.outsider.insecure_clone();

    let ix = ix::single_val::consumer::create(
        creator.pubkey(),
        env.payer.pubkey(),
        router(&env),
        sv::OTHER_NAME,
        sv::NEXT_FREE_NONCE,
    );
    env.send(ix, &[&creator]).unwrap();

    assert_eq!(
        consumer(&env, &creator.pubkey(), sv::NEXT_FREE_NONCE).creator,
        creator.pubkey()
    );
}

#[test]
fn create_gives_each_creator_its_own_address_space() {
    let mut env = env();
    send_create(&mut env, sv::OTHER_NAME, sv::NEXT_FREE_NONCE).unwrap();

    let outsider = env.outsider.insecure_clone();
    let ix = ix::single_val::consumer::create(
        outsider.pubkey(),
        outsider.pubkey(),
        router(&env),
        sv::OTHER_NAME,
        sv::NEXT_FREE_NONCE,
    );
    env.send(ix, &[&outsider]).unwrap();

    assert_eq!(
        consumer(&env, &env.payer.pubkey(), sv::NEXT_FREE_NONCE).creator,
        env.payer.pubkey()
    );
    assert_eq!(
        consumer(&env, &outsider.pubkey(), sv::NEXT_FREE_NONCE).creator,
        outsider.pubkey()
    );
}

#[test]
fn create_fails_if_creator_does_not_sign() {
    let mut env = env();
    let creator = env.outsider.pubkey();

    let mut ix = ix::single_val::consumer::create(
        creator,
        env.payer.pubkey(),
        router(&env),
        sv::OTHER_NAME,
        sv::NEXT_FREE_NONCE,
    );
    unsign(&mut ix, creator);
    assert_err(env.send(ix, &[]), "AccountNotSigner");
}

#[test]
fn create_fails_if_name_is_empty() {
    let mut env = env();

    assert_err(send_create(&mut env, "", sv::NEXT_FREE_NONCE), "BadName");
}

#[test]
fn create_fails_if_name_is_too_long() {
    let mut env = env();
    let name = "n".repeat(MAX_LEN_NAME + 1);

    assert_err(send_create(&mut env, &name, sv::NEXT_FREE_NONCE), "BadName");
}

#[test]
fn create_fails_if_router_is_not_owned_by_router_program() {
    let mut env = env();
    let payer = env.payer.pubkey();

    let mut ix = ix::single_val::consumer::create(
        payer,
        payer,
        router(&env),
        sv::OTHER_NAME,
        sv::NEXT_FREE_NONCE,
    );
    swap(&mut ix, router(&env), env.outsider.pubkey());
    assert_err(env.send(ix, &[]), "ConstraintOwner");
}

#[test]
fn create_fails_if_nonce_is_taken() {
    let mut env = env();

    assert_err(
        send_create(&mut env, sv::OTHER_NAME, sv::NONCE),
        "already in use",
    );
}

#[test]
fn create_emits_created() {
    let mut env = env();
    let meta = send_create(&mut env, sv::OTHER_NAME, sv::NEXT_FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let ev: consumer::Created = event_of(&meta);
    assert_eq!(ev.wat, keccak::hash(sv::OTHER_NAME.as_bytes()).to_bytes());
    assert_eq!(ev.name, sv::OTHER_NAME);
    assert_eq!(ev.decimals, consumer::Consumer::DECIMALS);
    assert_eq!(ev.verifier_program, uscribe_verifier::ID);
    assert_eq!(ev.verifier_config, VerifierConfig::find_pda().0);
    assert_eq!(ev.router, router(&env));
    assert_eq!(
        ev.consumer,
        consumer::Consumer::find_pda(&creator, sv::NEXT_FREE_NONCE).0
    );
    assert_eq!(ev.creator, creator);
    assert_eq!(ev.nonce, sv::NEXT_FREE_NONCE);
}
