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
use solana_sdk::instruction::AccountMeta;
use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::{MAX_AGE_AHEAD, MAX_LEN_PROOF_URI};
use uscribe_single_val_router as router;
use uscribe_tests::{ix, setup, *};

#[test]
fn poke() {
    let mut env = setup::wired();
    setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();

    let child = setup::consumer(&env);
    assert_eq!(child.val, setup::VAL);
    assert_eq!(child.age, setup::AGE);
    assert_eq!(child.proof_uri, setup::PROOF_URI);
}

#[test]
fn poke_sets_poke_age_and_poke_slot_from_chain() {
    let mut env = setup::wired();
    let (timestamp, slot) = (AGE_INITIAL + 1_000, SLOT_INITIAL + 500);
    env.set_clock(timestamp, slot);
    setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();

    let child = setup::consumer(&env);
    assert_eq!(child.age, setup::AGE, "what the validators signed");
    assert_eq!(child.poke_age, timestamp as u64, "the chain's clock");
    assert_eq!(child.poke_slot, slot, "the chain's slot");
    assert_ne!(child.poke_age, child.age, "the two are not one field");
}

#[test]
fn poke_again_moves_value_forward() {
    let mut env = setup::wired();
    setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();
    setup::send_poke(&mut env, setup::VAL * 2, setup::AGE + 1).unwrap();

    let child = setup::consumer(&env);
    assert_eq!(child.val, setup::VAL * 2);
    assert_eq!(child.age, setup::AGE + 1);
}

/// A consumer must be pokeable even without its router pulling from it.
#[test]
fn poke_does_not_need_router_to_point_back() {
    let mut env = setup::wired();
    let before: router::Router = env.fetch(&setup::router_pda(&env));
    assert_eq!(
        before.consumer,
        Pubkey::default(),
        "the router holds nobody"
    );

    setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();

    assert_eq!(
        setup::consumer(&env).val,
        setup::VAL,
        "the consumer took the poke"
    );
    let after: router::Router = env.fetch(&setup::router_pda(&env));
    assert_eq!(after.val, 0, "and the router still pulled nothing");
}

/// A router sits on one consumer at a time, so during a migration it is on
/// somebody else. That must not stop this consumer taking its own pokes, and
/// must not let it write over the router it is not on.
#[test]
fn poke_does_not_need_router_to_point_at_this_consumer() {
    let mut env = setup::wired();
    let payer = env.payer.pubkey();
    let router_pda = setup::router_pda(&env);

    // A second consumer, which the router takes instead of ours.
    let other = ix::consumer::create(
        payer,
        payer,
        router_pda,
        setup::OTHER_NAME,
        setup::NONCE + 1,
    );
    env.send(other, &[]).unwrap();
    let other_pda = consumer::Consumer::find_pda(&payer, setup::NONCE + 1).0;
    let init = ix::router::init_router(router_pda, consumer::ID, other_pda, payer);
    env.send(init, &[]).unwrap();
    assert_eq!(env.fetch::<router::Router>(&router_pda).consumer, other_pda);

    setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();

    assert_eq!(
        setup::consumer(&env).val,
        setup::VAL,
        "the consumer took the poke"
    );
    let after: router::Router = env.fetch(&router_pda);
    assert_eq!(after.consumer, other_pda, "the router stayed where it was");
    assert_eq!(
        after.val, 0,
        "and pulled nothing from a consumer it is not on"
    );
}

#[test]
fn poke_at_max_age_ahead() {
    let mut env = setup::wired();
    let age = env.clock().unix_timestamp as u64 + MAX_AGE_AHEAD;

    setup::send_poke(&mut env, setup::VAL, age).unwrap();
    assert_eq!(setup::consumer(&env).age, age);
}

#[test]
fn poke_emits_poked() {
    let mut env = setup::wired();
    let meta = setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();

    let ev: consumer::Poked = event_of(&meta);
    assert_eq!(ev.consumer, setup::consumer_pda(&env));
    assert_eq!(ev.wat, setup::wat(setup::NAME));
    assert_eq!(ev.val, setup::VAL);
    assert_eq!(ev.age, setup::AGE);
    assert_eq!(ev.poke_age, AGE_INITIAL as u64);
    assert_eq!(ev.poke_slot, SLOT_INITIAL);
    assert_eq!(ev.proof_uri, setup::PROOF_URI);
}

#[test]
fn poke_fails_if_wat_is_not_consumer_wat() {
    let mut env = setup::wired();
    let other = PokeArgs {
        wat: setup::wat(setup::OTHER_NAME),
        ..setup::poke_args(setup::VAL, setup::AGE)
    };

    let extra = setup::router_metas(&env);
    assert_err(setup::send_poke_with(&mut env, other, extra), "WrongWat");
}

#[test]
fn poke_fails_if_age_does_not_move_forward() {
    let mut env = setup::wired();
    setup::send_poke(&mut env, setup::VAL, setup::AGE).unwrap();

    assert_err(
        setup::send_poke(&mut env, setup::VAL * 2, setup::AGE),
        "StaleMessage",
    );
    assert_eq!(setup::consumer(&env).val, setup::VAL);
}

#[test]
fn poke_fails_if_age_is_too_far_ahead() {
    let mut env = setup::wired();
    let age = env.clock().unix_timestamp as u64 + MAX_AGE_AHEAD + 1;

    assert_err(setup::send_poke(&mut env, setup::VAL, age), "FutureMessage");
}

#[test]
fn poke_fails_if_payload_is_malformed() {
    let mut env = setup::wired();
    let short = PokeArgs {
        payload: vec![0u8; 63],
        ..setup::poke_args(setup::VAL, setup::AGE)
    };

    let extra = setup::router_metas(&env);
    assert_err(setup::send_poke_with(&mut env, short, extra), "BadPayload");
}

#[test]
fn poke_fails_if_proof_uri_is_too_long() {
    let mut env = setup::wired();
    let long = PokeArgs {
        proof_uri: "u".repeat(MAX_LEN_PROOF_URI + 1),
        ..setup::poke_args(setup::VAL, setup::AGE)
    };

    let extra = setup::router_metas(&env);
    assert_err(
        setup::send_poke_with(&mut env, long, extra),
        "ProofUriTooLong",
    );
}

#[test]
fn poke_fails_if_router_accounts_are_missing() {
    let mut env = setup::wired();

    assert_err(
        setup::send_poke_with(&mut env, setup::poke_args(setup::VAL, setup::AGE), vec![]),
        "RouterMissing",
    );
    assert_eq!(setup::consumer(&env).val, 0, "nothing was written");
}

#[test]
fn poke_fails_if_router_program_is_wrong() {
    let mut env = setup::wired();
    let mut extra = setup::router_metas(&env);
    extra[0] = AccountMeta::new_readonly(consumer::ID, false);

    assert_err(
        setup::send_poke_with(&mut env, setup::poke_args(setup::VAL, setup::AGE), extra),
        "NotRouter",
    );
}

#[test]
fn poke_fails_if_router_is_wrong() {
    let mut env = setup::wired();
    let payer = env.payer.pubkey();
    env.send(
        ix::router::create(payer, payer, setup::NAME, setup::NONCE + 1),
        &[],
    )
    .unwrap();

    let mut extra = setup::router_metas(&env);
    extra[1] = AccountMeta::new(router::Router::find_pda(&payer, setup::NONCE + 1).0, false);

    assert_err(
        setup::send_poke_with(&mut env, setup::poke_args(setup::VAL, setup::AGE), extra),
        "WrongRouter",
    );
}
