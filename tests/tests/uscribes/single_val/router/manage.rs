//! `router.set_authority`, `router.create`, `router.init_router` and
//! `router.set_consumer`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_router as router;
use uscribe_single_val_router::MAX_LEN_NAME;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};

/// A default wired chain setup.
fn env() -> Env {
    sv::wired()
}

/// The current factory authority.
fn factory_authority(env: &Env) -> Pubkey {
    env.fetch::<router::Factory>(&router::Factory::find_pda().0)
        .authority
}

//------------------------------------------------------------------------------
// set_authority

fn send_set_authority(env: &mut Env, authority: &Keypair, new_authority: Pubkey) -> TxResult {
    let ix = ix::single_val::router::set_authority(authority.pubkey(), new_authority);
    env.send(ix, &[authority])
}

#[test]
fn set_authority() {
    let mut env = env();
    let authority = env.router_authority.insecure_clone();
    let new_authority = env.outsider.pubkey();
    send_set_authority(&mut env, &authority, new_authority).unwrap();

    assert_eq!(factory_authority(&env), new_authority);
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
    let old = env.router_authority.insecure_clone();
    let new = env.outsider.insecure_clone();
    send_set_authority(&mut env, &old, new.pubkey()).unwrap();

    assert_err(
        send_set_authority(&mut env, &old, old.pubkey()),
        "NotAuthority",
    );
    send_set_authority(&mut env, &new, old.pubkey()).unwrap();
    assert_eq!(factory_authority(&env), old.pubkey());
}

#[test]
fn set_authority_emits_authority_updated() {
    let mut env = env();
    let authority = env.router_authority.insecure_clone();
    let new_authority = env.outsider.pubkey();
    let meta = send_set_authority(&mut env, &authority, new_authority).unwrap();

    let ev: router::AuthorityUpdated = event_of(&meta);
    assert_eq!(ev.old_authority, authority.pubkey());
    assert_eq!(ev.new_authority, new_authority);
}

#[test]
fn set_authority_emits_nothing_if_authority_is_unchanged() {
    let mut env = env();
    let authority = env.router_authority.insecure_clone();
    let meta = send_set_authority(&mut env, &authority, authority.pubkey()).unwrap();

    assert!(events_of::<router::AuthorityUpdated>(&meta).is_empty());
    assert_eq!(factory_authority(&env), authority.pubkey());
}

//------------------------------------------------------------------------------
// create

fn send_create(env: &mut Env, name: &str, nonce: u64) -> TxResult {
    let payer = env.payer.pubkey();
    env.send(
        ix::single_val::router::create(payer, payer, name, nonce),
        &[],
    )
}

#[test]
fn create() {
    let mut env = env();
    send_create(&mut env, sv::OTHER_NAME, sv::NEXT_FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let made: router::Router =
        env.fetch(&router::Router::find_pda(&creator, sv::NEXT_FREE_NONCE).0);
    assert_eq!(made.wat, sv::wat(sv::OTHER_NAME));
    assert_eq!(made.name, sv::OTHER_NAME);
    assert_eq!(made.decimals, router::Router::DECIMALS);
    assert_eq!(made.creator, creator);
    assert_eq!(made.nonce, sv::NEXT_FREE_NONCE);
    assert_eq!(
        made.bump,
        router::Router::find_pda(&creator, sv::NEXT_FREE_NONCE).1
    );

    // A fresh router holds nobody and nothing, so `pull` does nothing yet.
    assert_eq!(made.consumer, Pubkey::default());
    assert_eq!(made.consumer_program, Pubkey::default());
    assert_eq!((made.val, made.age), (0, 0));
    assert_eq!((made.poke_age, made.poke_slot), (0, 0));
}

#[test]
fn create_name_at_max_len() {
    let mut env = env();
    let name = "n".repeat(MAX_LEN_NAME);
    send_create(&mut env, &name, sv::NEXT_FREE_NONCE).unwrap();

    let pda = router::Router::find_pda(&env.payer.pubkey(), sv::NEXT_FREE_NONCE).0;
    assert_eq!(env.fetch::<router::Router>(&pda).name, name);
}

#[test]
fn create_many_for_one_name() {
    let mut env = env();
    send_create(&mut env, sv::NAME, sv::NEXT_FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let first: router::Router = env.fetch(&sv::router_pda(&env));
    let second: router::Router =
        env.fetch(&router::Router::find_pda(&creator, sv::NEXT_FREE_NONCE).0);
    assert_eq!(first.wat, second.wat, "one oracle");
    assert_ne!(first.nonce, second.nonce, "two routers");
}

#[test]
fn create_fails_if_creator_does_not_sign() {
    let mut env = env();
    let creator = env.outsider.pubkey();

    let mut ix =
        ix::single_val::router::create(creator, env.payer.pubkey(), sv::NAME, sv::NEXT_FREE_NONCE);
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
fn create_fails_if_nonce_is_taken() {
    let mut env = env();

    assert_err(send_create(&mut env, sv::NAME, sv::NONCE), "already in use");
}

#[test]
fn create_emits_created() {
    let mut env = env();
    let meta = send_create(&mut env, sv::OTHER_NAME, sv::NEXT_FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let ev: router::Created = event_of(&meta);
    assert_eq!(ev.wat, sv::wat(sv::OTHER_NAME));
    assert_eq!(ev.name, sv::OTHER_NAME);
    assert_eq!(
        ev.router,
        router::Router::find_pda(&creator, sv::NEXT_FREE_NONCE).0
    );
    assert_eq!(ev.creator, creator);
    assert_eq!(ev.nonce, sv::NEXT_FREE_NONCE);
}

//------------------------------------------------------------------------------
// init_router

fn send_init_router(env: &mut Env, creator: &Keypair, target: Pubkey) -> TxResult {
    let ix = ix::single_val::router::init_router(
        sv::router_pda(env),
        consumer::ID,
        target,
        creator.pubkey(),
    );
    env.send(ix, &[creator])
}

#[test]
fn init_router() {
    let mut env = env();
    let creator = env.payer.insecure_clone();
    let target = sv::consumer_pda(&env);
    send_init_router(&mut env, &creator, target).unwrap();

    let router = sv::router(&env);
    assert_eq!(router.consumer, target);
    assert_eq!(router.consumer_program, consumer::ID);
}

#[test]
fn init_router_pulls_from_consumer() {
    let mut env = env();
    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();
    assert_eq!(sv::router(&env).val, 0, "nothing pulled yet");

    let creator = env.payer.insecure_clone();
    let target = sv::consumer_pda(&env);
    send_init_router(&mut env, &creator, target).unwrap();

    let router = sv::router(&env);
    assert_eq!(router.val, sv::VAL);
    assert_eq!(router.age, sv::AGE);
}

#[test]
fn init_router_fails_if_consumer_is_set() {
    let mut env = env();
    let creator = env.payer.insecure_clone();
    let target = sv::consumer_pda(&env);
    send_init_router(&mut env, &creator, target).unwrap();

    assert_err(
        send_init_router(&mut env, &creator, target),
        "AlreadyInitialized",
    );
}

#[test]
fn init_router_is_creator_gated() {
    let mut env = env();
    let outsider = env.outsider.insecure_clone();
    let target = sv::consumer_pda(&env);

    assert_err(send_init_router(&mut env, &outsider, target), "NotCreator");
}

#[test]
fn init_router_fails_if_consumer_program_does_not_own_consumer() {
    let mut env = env();
    let creator = env.payer.insecure_clone();

    let mut ix = ix::single_val::router::init_router(
        sv::router_pda(&env),
        consumer::ID,
        sv::consumer_pda(&env),
        creator.pubkey(),
    );
    swap(&mut ix, sv::consumer_pda(&env), env.outsider.pubkey());
    assert_err(env.send(ix, &[&creator]), "ConstraintOwner");
}

#[test]
fn init_router_fails_if_consumer_program_is_not_executable() {
    let mut env = env();
    let creator = env.payer.insecure_clone();

    let mut ix = ix::single_val::router::init_router(
        sv::router_pda(&env),
        consumer::ID,
        sv::consumer_pda(&env),
        creator.pubkey(),
    );
    swap(&mut ix, consumer::ID, env.outsider.pubkey());
    assert_err(env.send(ix, &[&creator]), "ConstraintExecutable");
}

#[test]
fn init_router_emits_router_initialized() {
    let mut env = env();
    let creator = env.payer.insecure_clone();
    let target = sv::consumer_pda(&env);
    let meta = send_init_router(&mut env, &creator, target).unwrap();

    let ev: router::RouterInitialized = event_of(&meta);
    assert_eq!(ev.wat, sv::wat(sv::NAME));
    assert_eq!(ev.router, sv::router_pda(&env));
    assert_eq!(ev.consumer_program, consumer::ID);
    assert_eq!(ev.consumer, target);
}

//------------------------------------------------------------------------------
// set_consumer

/// A default wired chain setup with router linked to consumer.
fn env_set_consumer() -> Env {
    let mut env = env();
    sv::init_router(&mut env);
    env
}

fn send_set_consumer(env: &mut Env, authority: &Keypair, target: Pubkey) -> TxResult {
    let ix = ix::single_val::router::set_consumer(
        sv::router_pda(env),
        consumer::ID,
        target,
        authority.pubkey(),
    );
    env.send(ix, &[authority])
}

/// Makes a second consumer, for the router to migrate to.
fn second_consumer(env: &mut Env) -> Pubkey {
    let payer = env.payer.pubkey();
    let create = ix::single_val::consumer::create(
        payer,
        payer,
        sv::router_pda(env),
        sv::OTHER_NAME,
        sv::NEXT_FREE_NONCE,
    );
    env.send(create, &[]).unwrap();
    consumer::Consumer::find_pda(&payer, sv::NEXT_FREE_NONCE).0
}

#[test]
fn set_consumer() {
    let mut env = env_set_consumer();
    let next = second_consumer(&mut env);

    let authority = env.router_authority.insecure_clone();
    send_set_consumer(&mut env, &authority, next).unwrap();

    assert_eq!(sv::router(&env).consumer, next);
}

#[test]
fn set_consumer_is_authority_gated() {
    let mut env = env_set_consumer();

    let outsider = env.outsider.insecure_clone();
    let target = sv::consumer_pda(&env);
    assert_err(
        send_set_consumer(&mut env, &outsider, target),
        "NotAuthority",
    );
}

#[test]
fn set_consumer_emits_consumer_updated() {
    let mut env = env_set_consumer();
    let next = second_consumer(&mut env);

    let authority = env.router_authority.insecure_clone();
    let meta = send_set_consumer(&mut env, &authority, next).unwrap();

    let ev: router::ConsumerUpdated = event_of(&meta);
    assert_eq!(ev.wat, sv::wat(sv::NAME));
    assert_eq!(ev.router, sv::router_pda(&env));
    assert_eq!(ev.consumer_program, consumer::ID);
    assert_eq!(ev.consumer, next);
}

#[test]
fn set_consumer_emits_nothing_if_consumer_is_unchanged() {
    let mut env = env_set_consumer();

    let authority = env.router_authority.insecure_clone();
    let target = sv::consumer_pda(&env);
    let meta = send_set_consumer(&mut env, &authority, target).unwrap();

    assert!(events_of::<router::ConsumerUpdated>(&meta).is_empty());
    assert_eq!(sv::router(&env).consumer, target);
}
