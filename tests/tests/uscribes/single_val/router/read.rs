//! `router.read`
//!
//! The router holds a copy of its consumer's value, so a reader needs one
//! account and no knowledge of the consumer behind it.

use anchor_lang::AnchorDeserialize;
use uscribe_single_val_router as router;
use uscribe_tests::{ix, setup, *};

#[test]
fn read() {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);
    setup::single_val::send_poke(&mut env, setup::single_val::VAL, setup::single_val::AGE).unwrap();

    let ix = ix::single_val::router::read(setup::single_val::router_pda(&env));
    let meta = env.send(ix, &[]).unwrap();

    let data = router::UScribeSingleValueData::try_from_slice(&meta.return_data.data).unwrap();
    assert_eq!(data.val, setup::single_val::VAL);
    assert_eq!(data.age, setup::single_val::AGE);
    assert_eq!(data.poke_age, AGE_INITIAL as u64);
    assert_eq!(data.poke_slot, SLOT_INITIAL);
}

#[test]
fn read_fails_if_no_value() {
    let mut env = setup::single_val::wired();
    setup::single_val::init_router(&mut env);

    let ix = ix::single_val::router::read(setup::single_val::router_pda(&env));
    assert_err(env.send(ix, &[]), "NoValue");
}
