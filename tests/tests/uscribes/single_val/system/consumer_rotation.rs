//! Rotating a live router's consumer.
//!
//! A router is linked to one consumer at a time. Replacing that consumer is how
//! an oracle is upgraded, and readers must not notice. Only the owner must be
//! able to initiate the rotation, behind a timelock in production.

use anchor_lang::prelude::Pubkey;
use consumer_interface::PokeArgs;
use solana_sdk::instruction::AccountMeta;
use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::encode_poke_payload;
use uscribe_single_val_router as router;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};
use uscribe_verifier::crypto::{chronicle_signed_message, SCHEME_ECDSA};

/// A default wired chain setup with router linked to consumer and poked.
fn env() -> Env {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();
    env
}

/// The accounts a consumer linked to `router` wants behind its own.
fn router_metas(router: Pubkey) -> Vec<AccountMeta> {
    vec![
        AccountMeta::new_readonly(uscribe_single_val_router::ID, false),
        AccountMeta::new(router, false),
    ]
}

/// Pokes `consumer`, which carries the oracle `name` and is linked to `router`.
fn poke(
    env: &mut Env,
    consumer: Pubkey,
    router: Pubkey,
    name: &str,
    val: u128,
    age: u64,
) -> TxResult {
    let relay = env.payer.insecure_clone();
    let args = PokeArgs {
        wat: sv::wat(name),
        payload: encode_poke_payload(val, age).unwrap(),
        proof_uri: sv::PROOF_URI.to_string(),
    };
    let digest = chronicle_signed_message(&SCHEME_ECDSA, &args.wat, &args.payload, &args.proof_uri);

    let open = ix::verifier::poke_open(relay.pubkey(), args.wat, digest);
    env.send(open, &[&relay]).unwrap();

    let sigs = sv::LIFTED
        .iter()
        .map(|&id| validator(id).sign(&digest))
        .collect();
    let accumulate = ix::verifier::poke_accumulate(relay.pubkey(), args.wat, sigs);
    env.send(accumulate, &[&relay]).unwrap();

    let finalize = ix::verifier::poke_finalize(
        relay.pubkey(),
        consumer::ID,
        consumer,
        args,
        router_metas(router),
    );
    env.send(finalize, &[&relay])
}

/// Makes a consumer for `name` under `nonce`, linked to `router`.
fn make_consumer(env: &mut Env, router: Pubkey, name: &str, nonce: u64) -> Pubkey {
    let payer = env.payer.pubkey();
    let create = ix::single_val::consumer::create(payer, payer, router, name, nonce);
    env.send(create, &[]).unwrap();
    consumer::Consumer::find_pda(&payer, nonce).0
}

/// Links `router` to `consumer`.
fn rotate(env: &mut Env, router: Pubkey, consumer: Pubkey) -> TxResult {
    let owner = env.router_owner.insecure_clone();
    let ix = ix::single_val::router::set_consumer(
        router,
        uscribe_single_val_consumer::ID,
        consumer,
        owner.pubkey(),
    );
    env.send(ix, &[&owner])
}

//------------------------------------------------------------------------------

#[test]
fn owner_can_rotate_consumer() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let next = make_consumer(&mut env, router, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);
    poke(
        &mut env,
        next,
        router,
        sv::OTHER_NAME,
        sv::VAL * 2,
        sv::AGE + 1,
    )
    .unwrap();

    rotate(&mut env, router, next).unwrap();

    let served: router::Router = env.fetch(&router);
    assert_eq!(served.consumer, next);
    assert_eq!(served.val, sv::VAL * 2);
    assert_eq!(served.age, sv::AGE + 1);
}

#[test]
fn owner_can_rotate_back() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let first = sv::consumer_pda(&env);
    let next = make_consumer(&mut env, router, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);
    poke(
        &mut env,
        next,
        router,
        sv::OTHER_NAME,
        sv::VAL * 2,
        sv::AGE + 1,
    )
    .unwrap();
    rotate(&mut env, router, next).unwrap();

    poke(&mut env, first, router, sv::NAME, sv::VAL * 3, sv::AGE + 2).unwrap();
    rotate(&mut env, router, first).unwrap();

    let served: router::Router = env.fetch(&router);
    assert_eq!(served.consumer, first);
    assert_eq!(served.val, sv::VAL * 3);
}

#[test]
fn new_consumer_can_be_poked_before_rotation() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let next = make_consumer(&mut env, router, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);

    poke(
        &mut env,
        next,
        router,
        sv::OTHER_NAME,
        sv::VAL * 2,
        sv::AGE + 1,
    )
    .unwrap();

    assert_eq!(
        env.fetch::<consumer::Consumer>(&next).val,
        sv::VAL * 2,
        "the replacement is ready"
    );
    let served: router::Router = env.fetch(&router);
    assert_eq!(served.val, sv::VAL, "and the live one is undisturbed");
}

#[test]
fn old_consumer_can_be_poked_after_rotation() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let first = sv::consumer_pda(&env);
    let next = make_consumer(&mut env, router, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);
    poke(
        &mut env,
        next,
        router,
        sv::OTHER_NAME,
        sv::VAL * 2,
        sv::AGE + 1,
    )
    .unwrap();
    rotate(&mut env, router, next).unwrap();

    poke(&mut env, first, router, sv::NAME, sv::VAL * 3, sv::AGE + 2).unwrap();

    assert_eq!(env.fetch::<consumer::Consumer>(&first).val, sv::VAL * 3);
    assert_eq!(
        env.fetch::<router::Router>(&router).val,
        sv::VAL * 2,
        "the router stays on the one it was moved to"
    );
}

#[test]
fn readers_see_no_gap_during_rotation() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let read = |env: &mut Env| env.send(ix::single_val::router::read(router), &[]);
    read(&mut env).unwrap();

    let next = make_consumer(&mut env, router, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);
    poke(
        &mut env,
        next,
        router,
        sv::OTHER_NAME,
        sv::VAL * 2,
        sv::AGE + 1,
    )
    .unwrap();
    read(&mut env).unwrap();

    rotate(&mut env, router, next).unwrap();
    read(&mut env).unwrap();
}

//------------------------------------------------------------------------------
// Operational hazards
//
// Both are accepted behaviour. They are here so the behaviour is clearly
// defined.

/// Nothing compares ages across a rotation, so moving to a consumer holding an
/// older message walks the router's `age` backwards.
#[test]
fn rotation_to_staler_consumer_possible() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let first = sv::consumer_pda(&env);
    poke(&mut env, first, router, sv::NAME, sv::VAL, sv::AGE + 5).unwrap();

    let next = make_consumer(&mut env, router, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);
    poke(&mut env, next, router, sv::OTHER_NAME, sv::VAL * 2, sv::AGE).unwrap();
    rotate(&mut env, router, next).unwrap();

    let served: router::Router = env.fetch(&router);
    assert_eq!(served.age, sv::AGE, "older than the message before it");
    assert!(served.age < sv::AGE + 5);
}

/// A consumer links its router at `create` for life. Linking a router to a
/// consumer linked elsewhere succeeds, but that consumer's pokes then never
/// reach it, and only a `pull` moves it on.
#[test]
fn rotation_to_consumer_not_using_router_possible() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let payer = env.payer.pubkey();

    // A consumer that uses a router of its own.
    env.send(
        ix::single_val::router::create(payer, payer, sv::OTHER_NAME, sv::NEXT_FREE_NONCE),
        &[],
    )
    .unwrap();
    let elsewhere = router::Router::find_pda(&payer, sv::NEXT_FREE_NONCE).0;
    let next = make_consumer(&mut env, elsewhere, sv::OTHER_NAME, sv::NEXT_FREE_NONCE);
    poke(
        &mut env,
        next,
        elsewhere,
        sv::OTHER_NAME,
        sv::VAL * 2,
        sv::AGE + 1,
    )
    .unwrap();

    rotate(&mut env, router, next).unwrap();
    assert_eq!(
        env.fetch::<router::Router>(&router).val,
        sv::VAL * 2,
        "the move itself pulls once"
    );

    // From here the consumer pokes its own router, never this one.
    poke(
        &mut env,
        next,
        elsewhere,
        sv::OTHER_NAME,
        sv::VAL * 3,
        sv::AGE + 2,
    )
    .unwrap();
    assert_eq!(
        env.fetch::<router::Router>(&router).val,
        sv::VAL * 2,
        "and this one no longer follows"
    );

    env.send(ix::single_val::router::pull(router, next), &[])
        .unwrap();
    assert_eq!(env.fetch::<router::Router>(&router).val, sv::VAL * 3);
}
