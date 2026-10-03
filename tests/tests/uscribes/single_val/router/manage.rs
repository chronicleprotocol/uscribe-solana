//! `router.set_owner`, `router.create`, `router.init_router` and
//! `router.set_consumer`

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_router as router;
use uscribe_single_val_router::MAX_LEN_NAME;
use uscribe_tests::{ix, setup, *};

/// The factory owner of the moment.
fn owner(env: &Env) -> Pubkey {
    env.fetch::<router::Factory>(&router::Factory::find_pda().0)
        .owner
}

//------------------------------------------------------------------------------
// set_owner

/// Sends `set_owner` as `authority`, who must sign.
fn send_set_owner(env: &mut Env, authority: &Keypair, new_owner: Pubkey) -> TxResult {
    let ix = ix::single_val::router::set_owner(authority.pubkey(), new_owner);
    env.send(ix, &[authority])
}

#[test]
fn set_owner() {
    let mut env = setup::single_val::wired();
    let authority = env.router_owner.insecure_clone();
    let new_owner = env.outsider.pubkey();
    send_set_owner(&mut env, &authority, new_owner).unwrap();

    assert_eq!(owner(&env), new_owner);
}

#[test]
fn set_owner_is_owner_gated() {
    let mut env = setup::single_val::wired();
    let outsider = env.outsider.insecure_clone();

    assert_err(
        send_set_owner(&mut env, &outsider, outsider.pubkey()),
        "NotOwner",
    );
}

#[test]
fn set_owner_revokes_old_owner() {
    let mut env = setup::single_val::wired();
    let old = env.router_owner.insecure_clone();
    let new = env.outsider.insecure_clone();
    send_set_owner(&mut env, &old, new.pubkey()).unwrap();

    assert_err(send_set_owner(&mut env, &old, old.pubkey()), "NotOwner");
    send_set_owner(&mut env, &new, old.pubkey()).unwrap();
    assert_eq!(owner(&env), old.pubkey());
}

#[test]
fn set_owner_emits_owner_updated() {
    let mut env = setup::single_val::wired();
    let authority = env.router_owner.insecure_clone();
    let new_owner = env.outsider.pubkey();
    let meta = send_set_owner(&mut env, &authority, new_owner).unwrap();

    let ev: router::OwnerUpdated = event_of(&meta);
    assert_eq!(ev.old_owner, authority.pubkey());
    assert_eq!(ev.new_owner, new_owner);
}

#[test]
fn set_owner_emits_nothing_if_owner_is_unchanged() {
    let mut env = setup::single_val::wired();
    let authority = env.router_owner.insecure_clone();
    let meta = send_set_owner(&mut env, &authority, authority.pubkey()).unwrap();

    assert!(events_of::<router::OwnerUpdated>(&meta).is_empty());
    assert_eq!(owner(&env), authority.pubkey());
}

//------------------------------------------------------------------------------
// create

/// A nonce no fixture has taken.
const FREE_NONCE: u64 = setup::single_val::NONCE + 1;

/// Sends `create` with the payer as creator.
fn send_create(env: &mut Env, name: &str, nonce: u64) -> TxResult {
    let payer = env.payer.pubkey();
    env.send(
        ix::single_val::router::create(payer, payer, name, nonce),
        &[],
    )
}

#[test]
fn create() {
    let mut env = setup::single_val::wired();
    send_create(&mut env, setup::single_val::OTHER_NAME, FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let made: router::Router = env.fetch(&router::Router::find_pda(&creator, FREE_NONCE).0);
    assert_eq!(
        made.wat,
        setup::single_val::wat(setup::single_val::OTHER_NAME)
    );
    assert_eq!(made.name, setup::single_val::OTHER_NAME);
    assert_eq!(made.decimals, router::Router::DECIMALS);
    assert_eq!(made.creator, creator);
    assert_eq!(made.nonce, FREE_NONCE);
    assert_eq!(made.bump, router::Router::find_pda(&creator, FREE_NONCE).1);

    // A fresh router holds nobody and nothing, so `pull` does nothing yet.
    assert_eq!(made.consumer, Pubkey::default());
    assert_eq!(made.consumer_program, Pubkey::default());
    assert_eq!((made.val, made.age), (0, 0));
    assert_eq!((made.poke_age, made.poke_slot), (0, 0));
}

#[test]
fn create_name_at_max_len() {
    let mut env = setup::single_val::wired();
    let name = "n".repeat(MAX_LEN_NAME);
    send_create(&mut env, &name, FREE_NONCE).unwrap();

    let pda = router::Router::find_pda(&env.payer.pubkey(), FREE_NONCE).0;
    assert_eq!(env.fetch::<router::Router>(&pda).name, name);
}

#[test]
fn create_many_for_one_name() {
    let mut env = setup::single_val::wired();
    send_create(&mut env, setup::single_val::NAME, FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let first: router::Router = env.fetch(&setup::single_val::router_pda(&env));
    let second: router::Router = env.fetch(&router::Router::find_pda(&creator, FREE_NONCE).0);
    assert_eq!(first.wat, second.wat, "one oracle");
    assert_ne!(first.nonce, second.nonce, "two routers");
}

#[test]
fn create_fails_if_creator_does_not_sign() {
    let mut env = setup::single_val::wired();
    let creator = env.outsider.pubkey();

    let mut ix = ix::single_val::router::create(
        creator,
        env.payer.pubkey(),
        setup::single_val::NAME,
        FREE_NONCE,
    );
    unsign(&mut ix, creator);
    assert_err(env.send(ix, &[]), "AccountNotSigner");
}

#[test]
fn create_fails_if_name_is_empty() {
    let mut env = setup::single_val::wired();

    assert_err(send_create(&mut env, "", FREE_NONCE), "BadName");
}

#[test]
fn create_fails_if_name_is_too_long() {
    let mut env = setup::single_val::wired();
    let name = "n".repeat(MAX_LEN_NAME + 1);

    assert_err(send_create(&mut env, &name, FREE_NONCE), "BadName");
}

#[test]
fn create_fails_if_nonce_is_taken() {
    let mut env = setup::single_val::wired();

    assert_err(
        send_create(&mut env, setup::single_val::NAME, setup::single_val::NONCE),
        "already in use",
    );
}

#[test]
fn create_emits_created() {
    let mut env = setup::single_val::wired();
    let meta = send_create(&mut env, setup::single_val::OTHER_NAME, FREE_NONCE).unwrap();

    let creator = env.payer.pubkey();
    let ev: router::Created = event_of(&meta);
    assert_eq!(
        ev.wat,
        setup::single_val::wat(setup::single_val::OTHER_NAME)
    );
    assert_eq!(ev.name, setup::single_val::OTHER_NAME);
    assert_eq!(ev.router, router::Router::find_pda(&creator, FREE_NONCE).0);
    assert_eq!(ev.creator, creator);
    assert_eq!(ev.nonce, FREE_NONCE);
}

//------------------------------------------------------------------------------
// init_router

/// Sends `init_router` as `creator`, who must sign.
fn send_init_router(env: &mut Env, creator: &Keypair, target: Pubkey) -> TxResult {
    let ix = ix::single_val::router::init_router(
        setup::single_val::router_pda(env),
        consumer::ID,
        target,
        creator.pubkey(),
    );
    env.send(ix, &[creator])
}

#[test]
fn init_router() {
    let mut env = setup::single_val::wired();
    let creator = env.payer.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    send_init_router(&mut env, &creator, target).unwrap();

    let router = setup::single_val::router(&env);
    assert_eq!(router.consumer, target);
    assert_eq!(router.consumer_program, consumer::ID);
}

#[test]
fn init_router_pulls_from_consumer() {
    let mut env = setup::single_val::wired();
    setup::single_val::send_poke(&mut env, setup::single_val::VAL, setup::single_val::AGE).unwrap();
    assert_eq!(setup::single_val::router(&env).val, 0, "nothing pulled yet");

    let creator = env.payer.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    send_init_router(&mut env, &creator, target).unwrap();

    let router = setup::single_val::router(&env);
    assert_eq!(router.val, setup::single_val::VAL);
    assert_eq!(router.age, setup::single_val::AGE);
}

#[test]
fn init_router_fails_if_consumer_is_set() {
    let mut env = setup::single_val::wired();
    let creator = env.payer.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    send_init_router(&mut env, &creator, target).unwrap();

    assert_err(
        send_init_router(&mut env, &creator, target),
        "AlreadyInitialized",
    );
}

#[test]
fn init_router_is_creator_gated() {
    let mut env = setup::single_val::wired();
    let outsider = env.outsider.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);

    assert_err(send_init_router(&mut env, &outsider, target), "NotCreator");
}

#[test]
fn init_router_fails_if_consumer_program_does_not_own_consumer() {
    let mut env = setup::single_val::wired();
    let creator = env.payer.insecure_clone();

    let mut ix = ix::single_val::router::init_router(
        setup::single_val::router_pda(&env),
        consumer::ID,
        setup::single_val::consumer_pda(&env),
        creator.pubkey(),
    );
    swap(
        &mut ix,
        setup::single_val::consumer_pda(&env),
        env.outsider.pubkey(),
    );
    assert_err(env.send(ix, &[&creator]), "ConstraintOwner");
}

#[test]
fn init_router_fails_if_consumer_program_is_not_executable() {
    let mut env = setup::single_val::wired();
    let creator = env.payer.insecure_clone();

    let mut ix = ix::single_val::router::init_router(
        setup::single_val::router_pda(&env),
        consumer::ID,
        setup::single_val::consumer_pda(&env),
        creator.pubkey(),
    );
    swap(&mut ix, consumer::ID, env.outsider.pubkey());
    assert_err(env.send(ix, &[&creator]), "ConstraintExecutable");
}

#[test]
fn init_router_emits_router_initialized() {
    let mut env = setup::single_val::wired();
    let creator = env.payer.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    let meta = send_init_router(&mut env, &creator, target).unwrap();

    let ev: router::RouterInitialized = event_of(&meta);
    assert_eq!(ev.wat, setup::single_val::wat(setup::single_val::NAME));
    assert_eq!(ev.router, setup::single_val::router_pda(&env));
    assert_eq!(ev.consumer_program, consumer::ID);
    assert_eq!(ev.consumer, target);
}

//------------------------------------------------------------------------------
// set_consumer

/// Sends `set_consumer` as `authority`, who must sign.
fn send_set_consumer(env: &mut Env, authority: &Keypair, target: Pubkey) -> TxResult {
    let ix = ix::single_val::router::set_consumer(
        setup::single_val::router_pda(env),
        consumer::ID,
        target,
        authority.pubkey(),
    );
    env.send(ix, &[authority])
}

/// Makes a second consumer, for the router to move onto.
fn second_consumer(env: &mut Env) -> Pubkey {
    let payer = env.payer.pubkey();
    let create = ix::single_val::consumer::create(
        payer,
        payer,
        setup::single_val::router_pda(env),
        setup::single_val::OTHER_NAME,
        FREE_NONCE,
    );
    env.send(create, &[]).unwrap();
    consumer::Consumer::find_pda(&payer, FREE_NONCE).0
}

#[test]
fn set_consumer() {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);
    let next = second_consumer(&mut env);

    let authority = env.router_owner.insecure_clone();
    send_set_consumer(&mut env, &authority, next).unwrap();

    assert_eq!(setup::single_val::router(&env).consumer, next);
}

#[test]
fn set_consumer_is_owner_gated() {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);

    let outsider = env.outsider.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    assert_err(send_set_consumer(&mut env, &outsider, target), "NotOwner");
}

#[test]
fn set_consumer_emits_consumer_updated() {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);
    let next = second_consumer(&mut env);

    let authority = env.router_owner.insecure_clone();
    let meta = send_set_consumer(&mut env, &authority, next).unwrap();

    let ev: router::ConsumerUpdated = event_of(&meta);
    assert_eq!(ev.wat, setup::single_val::wat(setup::single_val::NAME));
    assert_eq!(ev.router, setup::single_val::router_pda(&env));
    assert_eq!(ev.consumer_program, consumer::ID);
    assert_eq!(ev.consumer, next);
}

#[test]
fn set_consumer_emits_nothing_if_consumer_is_unchanged() {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);

    let authority = env.router_owner.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    let meta = send_set_consumer(&mut env, &authority, target).unwrap();

    assert!(events_of::<router::ConsumerUpdated>(&meta).is_empty());
    assert_eq!(setup::single_val::router(&env).consumer, target);
}
