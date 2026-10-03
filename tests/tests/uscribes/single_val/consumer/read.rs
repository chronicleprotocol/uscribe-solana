//! `consumer.wat`, `consumer.name` and `consumer.read`
//!
//! These return data rather than write, for a caller that prefers a CPI to
//! parsing the account. What they return is an interface, so each test pins
//! the layout a caller decodes.

use anchor_lang::AnchorDeserialize;
use uscribe_single_val_consumer as consumer;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};

/// A default wired chain setup.
fn env() -> Env {
    sv::wired()
}

/// The consumer every test here reads.
fn target(env: &Env) -> solana_sdk::pubkey::Pubkey {
    sv::consumer_pda(env)
}

#[test]
fn read() {
    let mut env = env();
    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();

    let meta = env
        .send(ix::single_val::consumer::read(target(&env)), &[])
        .unwrap();
    let data = consumer::UScribeSingleValueData::try_from_slice(&meta.return_data.data).unwrap();
    assert_eq!(data.val, sv::VAL);
    assert_eq!(data.age, sv::AGE);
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
    assert_eq!(meta.return_data.data, sv::wat(sv::NAME));
}

#[test]
fn name() {
    let mut env = env();

    let meta = env
        .send(ix::single_val::consumer::name(target(&env)), &[])
        .unwrap();
    let decoded = String::try_from_slice(&meta.return_data.data).unwrap();
    assert_eq!(decoded, sv::NAME);
}
