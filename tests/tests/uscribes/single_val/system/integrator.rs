//! What an integrator reads.
//!
//! An integrator holds the router's address and nothing else. It reads either
//! by parsing the account with the SDK or by a CPI to `read`. Both are an
//! interface, so these pin what a reader actually gets off a live chain
//! rather than off bytes a test made up.

use anchor_lang::prelude::Pubkey;
use anchor_lang::AnchorDeserialize;
use solana_account_info::AccountInfo;
use uscribe_single_val_sdk as sdk;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};

/// A default wired chain setup with router linked to consumer and poked.
fn env() -> Env {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();
    env
}

/// Reads `key` with the SDK, as an integrator's program does.
fn sdk_read(env: &Env, key: &Pubkey) -> Result<sdk::UScribeSingleValueData, sdk::ReadError> {
    let account = env.svm.get_account(key).expect("no such account");
    let mut lamports = account.lamports;
    let mut data = account.data;
    let info = AccountInfo::new(
        key,
        false,
        false,
        &mut lamports,
        &mut data,
        &account.owner,
        false,
    );
    sdk::read(&info)
}

#[test]
fn integrators_can_read_router_account() {
    let env = env();

    let data = sdk_read(&env, &sv::router_pda(&env)).unwrap();
    assert_eq!(data.val, sv::VAL);
    assert_eq!(data.age, sv::AGE);
    assert_eq!(data.poke_age, AGE_INITIAL as u64);
    assert_eq!(data.poke_slot, SLOT_INITIAL);
}

#[test]
fn integrators_can_read_router_through_cpi() {
    let mut env = env();
    let router = sv::router_pda(&env);

    let meta = env.send(ix::single_val::router::read(router), &[]).unwrap();
    let parsed = sdk_read(&env, &router).unwrap();
    let returned =
        uscribe_single_val_router::UScribeSingleValueData::try_from_slice(&meta.return_data.data)
            .unwrap();

    assert_eq!(returned.val, parsed.val);
    assert_eq!(returned.age, parsed.age);
    assert_eq!(returned.poke_age, parsed.poke_age);
    assert_eq!(returned.poke_slot, parsed.poke_slot);
}

#[test]
fn router_and_consumer_agree_on_data() {
    let mut env = env();
    let router = sv::router_pda(&env);
    let consumer = sv::consumer_pda(&env);

    let from_router = env.send(ix::single_val::router::read(router), &[]).unwrap();
    let from_consumer = env
        .send(ix::single_val::consumer::read(consumer), &[])
        .unwrap();

    assert_eq!(
        from_router.return_data.data, from_consumer.return_data.data,
        "one layout, one value"
    );
}

#[test]
fn integrators_cannot_read_router_never_poked() {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    let router = sv::router_pda(&env);

    assert_eq!(sdk_read(&env, &router), Err(sdk::ReadError::NoValue));
    assert_err(
        env.send(ix::single_val::router::read(router), &[]),
        "NoValue",
    );
}

#[test]
fn sdk_refuses_account_of_another_program() {
    let env = env();

    assert_eq!(
        sdk_read(&env, &sv::consumer_pda(&env)),
        Err(sdk::ReadError::InvalidOwner)
    );
}
