//! `consumer.wat`, `consumer.name` and `consumer.read`
//!
//! These return data rather than write, for a caller that prefers a CPI to
//! parsing the account. What they return is an interface, so each test pins
//! the layout a caller decodes.

use anchor_lang::AnchorDeserialize;
use uscribe_single_val_consumer as consumer;
use uscribe_tests::{ix, setup, *};

/// A default wired chain setup.
fn env() -> Env {
    setup::single_val::wired()
}

/// The consumer every test here reads.
fn target(env: &Env) -> solana_sdk::pubkey::Pubkey {
    setup::single_val::consumer_pda(env)
}

#[test]
fn read() {
    let mut env = env();
    setup::single_val::send_poke(&mut env, setup::single_val::VAL, setup::single_val::AGE).unwrap();

    let meta = env
        .send(ix::single_val::consumer::read(target(&env)), &[])
        .unwrap();
    let data = consumer::UScribeSingleValueData::try_from_slice(&meta.return_data.data).unwrap();
    assert_eq!(data.val, setup::single_val::VAL);
    assert_eq!(data.age, setup::single_val::AGE);
    assert_eq!(data.poke_age, AGE_INITIAL as u64);
    assert_eq!(data.poke_slot, SLOT_INITIAL);
}

#[test]
fn read_fails_if_no_value() {
    let mut env = env();

    assert_err(
        env.send(ix::single_val::consumer::read(target(&env)), &[]),
        "NoValue",
    );
}

#[test]
fn wat() {
    let mut env = env();

    let meta = env
        .send(ix::single_val::consumer::wat(target(&env)), &[])
        .unwrap();
    assert_eq!(
        meta.return_data.data,
        setup::single_val::wat(setup::single_val::NAME)
    );
}

#[test]
fn name() {
    let mut env = env();

    let meta = env
        .send(ix::single_val::consumer::name(target(&env)), &[])
        .unwrap();
    let decoded = String::try_from_slice(&meta.return_data.data).unwrap();
    assert_eq!(decoded, setup::single_val::NAME);
}
