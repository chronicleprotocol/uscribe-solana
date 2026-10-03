//! `router.read`
//!
//! The router holds a copy of its consumer's value, so a reader needs one
//! account and no knowledge of the consumer behind it.

use anchor_lang::AnchorDeserialize;
use uscribe_single_val_router as router;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, setup, *};

/// A default wired chain setup with router linked to consumer.
fn env() -> Env {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    env
}

#[test]
fn read() {
    let mut env = env();
    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();

    let ix = ix::single_val::router::read(sv::router_pda(&env));
    let meta = env.send(ix, &[]).unwrap();

    let data = router::UScribeSingleValueData::try_from_slice(&meta.return_data.data).unwrap();
    assert_eq!(data.val, sv::VAL);
    assert_eq!(data.age, sv::AGE);
    assert_eq!(data.poke_age, AGE_INITIAL as u64);
    assert_eq!(data.poke_slot, SLOT_INITIAL);
}

#[test]
fn read_fails_if_no_value() {
    let mut env = env();

    let ix = ix::single_val::router::read(sv::router_pda(&env));
    assert_err(env.send(ix, &[]), "NoValue");
}
