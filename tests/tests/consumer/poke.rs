//! `consumer.poke`
//!
//! The poke signer is a verifier PDA, so nothing but the verifier can reach
//! this instruction. Every test here drives the real flow, `poke_open` then
//! `poke_accumulate` then `poke_finalize`, and asserts what the consumer did
//! with what arrived.
//!
//! The payload encoding is covered in the consumer crate, which needs no
//! chain for it. This file only checks that a bad payload is refused.

use anchor_lang::prelude::Pubkey;
use consumer_interface::PokeArgs;
use solana_program::keccak;
use solana_sdk::instruction::AccountMeta;
use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::{encode_poke_payload, MAX_AGE_AHEAD, MAX_LEN_PROOF_URI};
use uscribe_single_val_router as router;
use uscribe_tests::{ix, *};
use uscribe_verifier::crypto::{chronicle_signed_message, SCHEME_ECDSA};

const NAME: &str = "ETH/USD";
const OTHER_NAME: &str = "BTC/USD";
const NONCE: u64 = 7;
const PROOF_URI: &str = "ipfs://proof";

/// The validators the fixture lifts. `BAR` of them sign each poke.
const LIFTED: [u8; 2] = [0x01, 0x02];

/// A value in [`consumer::Consumer::DECIMALS`] precision.
const VAL: u128 = 2_500_000_000_000_000_000_000;

/// An age the fixture's clock accepts, being at the clock itself.
const AGE: u64 = AGE_INITIAL as u64;

/// A chain with the verifier running, both factories started, and a router and
/// consumer made. The router is left without a consumer.
fn env() -> Env {
    let mut env = Env::new();
    let payer = env.payer.pubkey();

    let verifier_init = ix::verifier::init(env.verifier_owner.pubkey(), BAR, payer);
    env.send(verifier_init, &[]).unwrap();

    let owner = env.verifier_owner.insecure_clone();
    let addrs = LIFTED.iter().map(|&id| validator(id).addr).collect();
    env.send(ix::verifier::lift(owner.pubkey(), addrs), &[&owner])
        .unwrap();

    env.send(ix::consumer::init_factory(payer), &[]).unwrap();

    let router_init = ix::router::init_factory(env.router_owner.pubkey(), payer);
    env.send(router_init, &[]).unwrap();
    env.send(ix::router::create(payer, payer, NAME, NONCE), &[])
        .unwrap();

    let create = ix::consumer::create(payer, payer, router_pda(&env), NAME, NONCE);
    env.send(create, &[]).unwrap();
    env
}

/// The consumer identifier of `name`.
fn wat(name: &str) -> [u8; 32] {
    keccak::hash(name.as_bytes()).to_bytes()
}

fn router_pda(env: &Env) -> Pubkey {
    router::Router::find_pda(&env.payer.pubkey(), NONCE).0
}

fn consumer_pda(env: &Env) -> Pubkey {
    consumer::Consumer::find_pda(&env.payer.pubkey(), NONCE).0
}

/// The consumer the fixture made.
fn child(env: &Env) -> consumer::Consumer {
    env.fetch(&consumer_pda(env))
}

/// The accounts the single_val consumer wants behind its own.
fn router_metas(env: &Env) -> Vec<AccountMeta> {
    vec![
        AccountMeta::new_readonly(router::ID, false),
        AccountMeta::new(router_pda(env), false),
    ]
}

/// The arguments of a poke of `val` at `age`.
fn args(val: u128, age: u64) -> PokeArgs {
    PokeArgs {
        wat: wat(NAME),
        payload: encode_poke_payload(val, age).unwrap(),
        proof_uri: PROOF_URI.to_string(),
    }
}

/// Runs the whole verifier flow and returns what `poke_finalize` gave back.
fn send_poke_with(env: &mut Env, args: PokeArgs, extra: Vec<AccountMeta>) -> TxResult {
    let payer = env.payer.pubkey();
    let digest = chronicle_signed_message(&SCHEME_ECDSA, &args.wat, &args.payload, &args.proof_uri);

    let open = ix::verifier::poke_open(payer, args.wat, digest);
    env.send(open, &[]).unwrap();

    let sigs = LIFTED
        .iter()
        .map(|&id| validator(id).sign(&digest))
        .collect();
    let accumulate = ix::verifier::poke_accumulate(payer, args.wat, sigs);
    env.send(accumulate, &[]).unwrap();

    let target = consumer_pda(env);
    let finalize = ix::verifier::poke_finalize(payer, consumer::ID, target, args, extra);
    env.send(finalize, &[])
}

/// Pokes `val` at `age`, with the consumer's own router behind it.
fn send_poke(env: &mut Env, val: u128, age: u64) -> TxResult {
    let extra = router_metas(env);
    send_poke_with(env, args(val, age), extra)
}

#[test]
fn poke() {
    let mut env = env();
    send_poke(&mut env, VAL, AGE).unwrap();

    let child = child(&env);
    assert_eq!(child.val, VAL);
    assert_eq!(child.age, AGE);
    assert_eq!(child.proof_uri, PROOF_URI);
}

#[test]
fn poke_sets_poke_age_and_poke_slot_from_chain() {
    let mut env = env();
    let (timestamp, slot) = (AGE_INITIAL + 1_000, SLOT_INITIAL + 500);
    env.set_clock(timestamp, slot);
    send_poke(&mut env, VAL, AGE).unwrap();

    let child = child(&env);
    assert_eq!(child.age, AGE, "what the validators signed");
    assert_eq!(child.poke_age, timestamp as u64, "the chain's clock");
    assert_eq!(child.poke_slot, slot, "the chain's slot");
    assert_ne!(child.poke_age, child.age, "the two are not one field");
}

#[test]
fn poke_again_moves_value_forward() {
    let mut env = env();
    send_poke(&mut env, VAL, AGE).unwrap();
    send_poke(&mut env, VAL * 2, AGE + 1).unwrap();

    let child = child(&env);
    assert_eq!(child.val, VAL * 2);
    assert_eq!(child.age, AGE + 1);
}

/// A consumer must be pokeable even without its router pulling from it.
#[test]
fn poke_does_not_need_router_to_point_back() {
    let mut env = env();
    let before: router::Router = env.fetch(&router_pda(&env));
    assert_eq!(
        before.consumer,
        Pubkey::default(),
        "the router holds nobody"
    );

    send_poke(&mut env, VAL, AGE).unwrap();

    assert_eq!(child(&env).val, VAL, "the consumer took the poke");
    let after: router::Router = env.fetch(&router_pda(&env));
    assert_eq!(after.val, 0, "and the router still pulled nothing");
}

/// A router sits on one consumer at a time, so during a migration it is on
/// somebody else. That must not stop this consumer taking its own pokes, and
/// must not let it write over the router it is not on.
#[test]
fn poke_does_not_need_router_to_point_at_this_consumer() {
    let mut env = env();
    let payer = env.payer.pubkey();
    let router_pda = router_pda(&env);

    // A second consumer, which the router takes instead of ours.
    let other = ix::consumer::create(payer, payer, router_pda, OTHER_NAME, NONCE + 1);
    env.send(other, &[]).unwrap();
    let other_pda = consumer::Consumer::find_pda(&payer, NONCE + 1).0;
    let init = ix::router::init_router(router_pda, consumer::ID, other_pda, payer);
    env.send(init, &[]).unwrap();
    assert_eq!(env.fetch::<router::Router>(&router_pda).consumer, other_pda);

    send_poke(&mut env, VAL, AGE).unwrap();

    assert_eq!(child(&env).val, VAL, "the consumer took the poke");
    let after: router::Router = env.fetch(&router_pda);
    assert_eq!(after.consumer, other_pda, "the router stayed where it was");
    assert_eq!(
        after.val, 0,
        "and pulled nothing from a consumer it is not on"
    );
}

#[test]
fn poke_at_max_age_ahead() {
    let mut env = env();
    let age = env.clock().unix_timestamp as u64 + MAX_AGE_AHEAD;

    send_poke(&mut env, VAL, age).unwrap();
    assert_eq!(child(&env).age, age);
}

#[test]
fn poke_emits_poked() {
    let mut env = env();
    let meta = send_poke(&mut env, VAL, AGE).unwrap();

    let ev: consumer::Poked = event_of(&meta);
    assert_eq!(ev.consumer, consumer_pda(&env));
    assert_eq!(ev.wat, wat(NAME));
    assert_eq!(ev.val, VAL);
    assert_eq!(ev.age, AGE);
    assert_eq!(ev.poke_age, AGE_INITIAL as u64);
    assert_eq!(ev.poke_slot, SLOT_INITIAL);
    assert_eq!(ev.proof_uri, PROOF_URI);
}

#[test]
fn poke_fails_if_wat_is_not_consumer_wat() {
    let mut env = env();
    let other = PokeArgs {
        wat: wat(OTHER_NAME),
        ..args(VAL, AGE)
    };

    let extra = router_metas(&env);
    assert_err(send_poke_with(&mut env, other, extra), "WrongWat");
}

#[test]
fn poke_fails_if_age_does_not_move_forward() {
    let mut env = env();
    send_poke(&mut env, VAL, AGE).unwrap();

    assert_err(send_poke(&mut env, VAL * 2, AGE), "StaleMessage");
    assert_eq!(child(&env).val, VAL);
}

#[test]
fn poke_fails_if_age_is_too_far_ahead() {
    let mut env = env();
    let age = env.clock().unix_timestamp as u64 + MAX_AGE_AHEAD + 1;

    assert_err(send_poke(&mut env, VAL, age), "FutureMessage");
}

#[test]
fn poke_fails_if_payload_is_malformed() {
    let mut env = env();
    let short = PokeArgs {
        payload: vec![0u8; 63],
        ..args(VAL, AGE)
    };

    let extra = router_metas(&env);
    assert_err(send_poke_with(&mut env, short, extra), "BadPayload");
}

#[test]
fn poke_fails_if_proof_uri_is_too_long() {
    let mut env = env();
    let long = PokeArgs {
        proof_uri: "u".repeat(MAX_LEN_PROOF_URI + 1),
        ..args(VAL, AGE)
    };

    let extra = router_metas(&env);
    assert_err(send_poke_with(&mut env, long, extra), "ProofUriTooLong");
}

#[test]
fn poke_fails_if_router_accounts_are_missing() {
    let mut env = env();

    assert_err(
        send_poke_with(&mut env, args(VAL, AGE), vec![]),
        "RouterMissing",
    );
    assert_eq!(child(&env).val, 0, "nothing was written");
}

#[test]
fn poke_fails_if_router_program_is_wrong() {
    let mut env = env();
    let mut extra = router_metas(&env);
    extra[0] = AccountMeta::new_readonly(consumer::ID, false);

    assert_err(send_poke_with(&mut env, args(VAL, AGE), extra), "NotRouter");
}

#[test]
fn poke_fails_if_router_is_wrong() {
    let mut env = env();
    let payer = env.payer.pubkey();
    env.send(ix::router::create(payer, payer, NAME, NONCE + 1), &[])
        .unwrap();

    let mut extra = router_metas(&env);
    extra[1] = AccountMeta::new(router::Router::find_pda(&payer, NONCE + 1).0, false);

    assert_err(
        send_poke_with(&mut env, args(VAL, AGE), extra),
        "WrongRouter",
    );
}
