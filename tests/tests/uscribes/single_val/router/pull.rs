//! `router.pull`
//!
//! A consumer is bound to one router for life and its pokes keep that router
//! current. An owner may point further routers at the same consumer, and
//! nothing pokes those. `pull` is permissionless so that anyone can bring one
//! of them up to date.

use anchor_lang::prelude::Pubkey;
use solana_sdk::signature::Signer;
use solana_sdk_ids::system_program;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_router as router;
use uscribe_tests::{ix, setup, *};

/// The nonce of the second router, which no fixture takes.
const SPARE: u64 = setup::single_val::NONCE + 1;

/// A chain where the consumer is poked, its own router is current, and a
/// second router watches the same consumer without being poked into.
///
/// That second router is the one `pull` exists for.
fn env() -> (Env, Pubkey) {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);

    let payer = env.payer.pubkey();
    env.send(
        ix::single_val::router::create(payer, payer, setup::single_val::NAME, SPARE),
        &[],
    )
    .unwrap();
    let spare = router::Router::find_pda(&payer, SPARE).0;

    let owner = env.router_owner.insecure_clone();
    let target = setup::single_val::consumer_pda(&env);
    let point = ix::single_val::router::set_consumer(spare, consumer::ID, target, owner.pubkey());
    env.send(point, &[&owner]).unwrap();

    // The poke reaches the bound router only, so the spare falls behind.
    setup::single_val::send_poke(&mut env, setup::single_val::VAL, setup::single_val::AGE).unwrap();
    (env, spare)
}

/// Sends `pull` for `router` over the fixture's consumer.
fn send_pull(env: &mut Env, router: Pubkey) -> TxResult {
    let target = setup::single_val::consumer_pda(env);
    env.send(ix::single_val::router::pull(router, target), &[])
}

#[test]
fn pull() {
    let (mut env, spare) = env();
    assert_eq!(
        env.fetch::<router::Router>(&spare).val,
        0,
        "the spare is behind"
    );

    send_pull(&mut env, spare).unwrap();

    let pulled: router::Router = env.fetch(&spare);
    assert_eq!(pulled.val, setup::single_val::VAL);
    assert_eq!(pulled.age, setup::single_val::AGE);
    assert_eq!(pulled.poke_age, AGE_INITIAL as u64);
    assert_eq!(pulled.poke_slot, SLOT_INITIAL);
}

#[test]
fn pull_needs_no_signer() {
    let (mut env, spare) = env();

    let target = setup::single_val::consumer_pda(&env);
    let ix = ix::single_val::router::pull(spare, target);
    assert!(ix.accounts.iter().all(|meta| !meta.is_signer));
    env.send(ix, &[]).unwrap();
}

#[test]
fn pull_emits_pulled() {
    let (mut env, spare) = env();
    let meta = send_pull(&mut env, spare).unwrap();

    let ev: router::Pulled = event_of(&meta);
    assert_eq!(ev.wat, setup::single_val::wat(setup::single_val::NAME));
    assert_eq!(ev.router, spare);
    assert_eq!(ev.val, setup::single_val::VAL);
    assert_eq!(ev.age, setup::single_val::AGE);
    assert_eq!(ev.poke_age, AGE_INITIAL as u64);
    assert_eq!(ev.poke_slot, SLOT_INITIAL);
}

#[test]
fn pull_emits_nothing_if_data_is_unchanged() {
    let (mut env, spare) = env();
    send_pull(&mut env, spare).unwrap();
    let meta = send_pull(&mut env, spare).unwrap();

    assert!(events_of::<router::Pulled>(&meta).is_empty());
    assert_eq!(
        env.fetch::<router::Router>(&spare).val,
        setup::single_val::VAL
    );
}

//------------------------------------------------------------------------------

#[test]
fn pull_does_nothing_if_router_holds_no_consumer() {
    let mut env = setup::single_val::wired();
    let fresh = setup::single_val::router_pda(&env);

    send_pull(&mut env, fresh).unwrap();

    let router: router::Router = env.fetch(&fresh);
    assert_eq!(router.consumer, Pubkey::default());
    assert_eq!((router.val, router.age), (0, 0));
}

/// The system program's address is the default pubkey, which is also what a
/// router with no consumer holds. Without the guard on that, the two would
/// match and the router would read the system program as a consumer.
#[test]
fn pull_does_nothing_if_handed_system_program() {
    let mut env = setup::single_val::wired();
    let fresh = setup::single_val::router_pda(&env);
    assert_eq!(system_program::ID, Pubkey::default(), "the same address");

    env.send(ix::single_val::router::pull(fresh, system_program::ID), &[])
        .unwrap();

    assert_eq!(env.fetch::<router::Router>(&fresh).val, 0);
}

#[test]
fn pull_does_nothing_if_account_is_not_router_consumer() {
    let (mut env, spare) = env();
    send_pull(&mut env, spare).unwrap();

    let payer = env.payer.pubkey();
    let create = ix::single_val::consumer::create(
        payer,
        payer,
        setup::single_val::router_pda(&env),
        setup::single_val::OTHER_NAME,
        SPARE,
    );
    env.send(create, &[]).unwrap();
    let other = consumer::Consumer::find_pda(&payer, SPARE).0;

    env.send(ix::single_val::router::pull(spare, other), &[])
        .unwrap();

    let router: router::Router = env.fetch(&spare);
    assert_eq!(
        router.consumer,
        setup::single_val::consumer_pda(&env),
        "unmoved"
    );
    assert_eq!(
        router.val,
        setup::single_val::VAL,
        "and its value untouched"
    );
}

//------------------------------------------------------------------------------

/// Reassigns the fixture's consumer to another program, which no instruction
/// can do.
///
/// `pull_from_consumer` copies raw bytes at fixed offsets, so the owner check
/// is the only thing standing between the router and an account somebody else
/// writes. The guard is unreachable today, because `set_consumer` pins the
/// owner when the consumer is chosen. These two pin it against a change that
/// relaxes that.
fn reassign_consumer(env: &mut Env, owner: Pubkey, len: usize) {
    let key = setup::single_val::consumer_pda(env);
    let mut account = env.svm.get_account(&key).unwrap();
    account.owner = owner;
    account.data.truncate(len);
    env.svm.set_account(key, account).unwrap();
}

#[test]
fn pull_fails_if_consumer_program_does_not_own_consumer() {
    let (mut env, spare) = env();
    reassign_consumer(&mut env, router::ID, 642);

    assert_err(send_pull(&mut env, spare), "NotConsumerProgram");
}

#[test]
fn pull_fails_if_consumer_is_too_short() {
    let (mut env, spare) = env();
    reassign_consumer(&mut env, consumer::ID, 79);

    assert_err(send_pull(&mut env, spare), "NotSingleValConsumer");
}
