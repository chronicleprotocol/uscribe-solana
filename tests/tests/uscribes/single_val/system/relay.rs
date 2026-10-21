//! What a relay does.
//!
//! A poke takes more signatures than one may transaction hold, so a relay works
//! in steps against a scratch of its own. Nothing stops two relays racing the
//! same poke, or one relay serving many oracles.

use anchor_lang::prelude::Pubkey;
use consumer_interface::PokeArgs;
use solana_sdk::instruction::AccountMeta;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::encode_poke_payload;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};
use uscribe_verifier::crypto::{chronicle_signed_message, SCHEME_ECDSA};
use uscribe_verifier::PokeScratch;

/// A chain with the oracle wired and the router linked to its consumer.
fn env() -> Env {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    env
}

/// The arguments of a poke of `val` at `age` for the oracle `name`.
fn args_for(name: &str, val: u128, age: u64) -> PokeArgs {
    PokeArgs {
        wat: sv::wat(name),
        payload: encode_poke_payload(val, age).unwrap(),
        proof_uri: sv::PROOF_URI.to_string(),
    }
}

/// The message the validators sign for `args`.
fn digest(args: &PokeArgs) -> [u8; 32] {
    chronicle_signed_message(&SCHEME_ECDSA, &args.wat, &args.payload, &args.proof_uri)
}

/// Opens `relay`'s scratch for `args`.
fn open(env: &mut Env, relay: &Keypair, args: &PokeArgs) -> TxResult {
    let ix = ix::verifier::poke_open(relay.pubkey(), args.wat, digest(args));
    env.send(ix, &[relay])
}

/// Adds the signatures of `validators` over `args` to `relay`'s scratch.
fn accumulate(env: &mut Env, relay: &Keypair, args: &PokeArgs, validators: &[u8]) -> TxResult {
    let digest = digest(args);
    let sigs = validators
        .iter()
        .map(|&id| validator(id).sign(&digest))
        .collect();
    let ix = ix::verifier::poke_accumulate(relay.pubkey(), args.wat, sigs);
    env.send(ix, &[relay])
}

/// Finalizes `relay`'s scratch onto `consumer`, with the router behind it.
fn finalize(env: &mut Env, relay: &Keypair, consumer: Pubkey, args: PokeArgs) -> TxResult {
    let extra: Vec<AccountMeta> = sv::router_metas(env);
    let ix = ix::verifier::poke_finalize(
        relay.pubkey(),
        uscribe_single_val_consumer::ID,
        consumer,
        args,
        extra,
    );
    env.send(ix, &[relay])
}

/// Closes `relay`'s scratch for `wat`.
fn close(env: &mut Env, relay: &Keypair, wat: [u8; 32]) -> TxResult {
    let ix = ix::verifier::poke_close(relay.pubkey(), wat);
    env.send(ix, &[relay])
}

/// `relay`'s scratch for `wat`.
fn scratch(env: &Env, relay: &Keypair, wat: [u8; 32]) -> PokeScratch {
    env.fetch(&PokeScratch::find_pda(&relay.pubkey(), &wat).0)
}

/// The two relays of these tests. Neither has a role beyond paying.
fn relays(env: &Env) -> (Keypair, Keypair) {
    (env.payer.insecure_clone(), env.outsider.insecure_clone())
}

//------------------------------------------------------------------------------

#[test]
fn relays_can_poke_in_parallel() {
    let mut env = env();
    let (first, second) = relays(&env);
    let wat = sv::wat(sv::NAME);

    let early = args_for(sv::NAME, sv::VAL, sv::AGE);
    let late = args_for(sv::NAME, sv::VAL * 2, sv::AGE + 1);
    open(&mut env, &first, &early).unwrap();
    open(&mut env, &second, &late).unwrap();

    accumulate(&mut env, &first, &early, &sv::LIFTED[..1]).unwrap();
    accumulate(&mut env, &second, &late, &sv::LIFTED).unwrap();
    assert_eq!(scratch(&env, &first, wat).signer_count(), 1);
    assert_eq!(scratch(&env, &second, wat).signer_count(), 2);

    // The second relay is the one that reached `bar`, so it lands the poke.
    let target = sv::consumer_pda(&env);
    finalize(&mut env, &second, target, late).unwrap();
    assert_eq!(sv::consumer(&env).val, sv::VAL * 2);
    assert_eq!(scratch(&env, &first, wat).signer_count(), 1, "untouched");
}

#[test]
fn relays_can_resume_pokes_after_partial_progress() {
    let mut env = env();
    let (relay, _) = relays(&env);
    let args = args_for(sv::NAME, sv::VAL, sv::AGE);
    let target = sv::consumer_pda(&env);

    open(&mut env, &relay, &args).unwrap();
    accumulate(&mut env, &relay, &args, &sv::LIFTED[..1]).unwrap();
    assert_err(
        finalize(&mut env, &relay, target, args.clone()),
        "BarNotReached",
    );

    accumulate(&mut env, &relay, &args, &sv::LIFTED[1..]).unwrap();
    finalize(&mut env, &relay, target, args).unwrap();
    assert_eq!(sv::consumer(&env).val, sv::VAL);
}

#[test]
fn relays_can_reuse_scratch_across_pokes() {
    let mut env = env();
    let (relay, _) = relays(&env);
    let wat = sv::wat(sv::NAME);

    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();
    let first = scratch(&env, &relay, wat);

    sv::send_poke(&mut env, sv::VAL * 2, sv::AGE + 1).unwrap();
    let second = scratch(&env, &relay, wat);

    assert_eq!(first.bump, second.bump, "the same account");
    assert_ne!(first.digest, second.digest, "a new message in it");
    assert_eq!(sv::consumer(&env).val, sv::VAL * 2);
}

#[test]
fn relays_can_serve_many_oracles() {
    let mut env = env();
    let (relay, _) = relays(&env);

    let other = sv::OTHER_NAME;
    let payer = env.payer.pubkey();
    let ours_pda = sv::consumer_pda(&env);
    let router = sv::router_pda(&env);
    let create = ix::single_val::consumer::create(payer, payer, router, other, sv::NEXT_FREE_NONCE);
    env.send(create, &[]).unwrap();
    let other_pda = consumer::Consumer::find_pda(&payer, sv::NEXT_FREE_NONCE).0;

    let ours = args_for(sv::NAME, sv::VAL, sv::AGE);
    let theirs = args_for(other, sv::VAL * 3, sv::AGE);
    open(&mut env, &relay, &ours).unwrap();
    open(&mut env, &relay, &theirs).unwrap();
    accumulate(&mut env, &relay, &ours, &sv::LIFTED).unwrap();
    accumulate(&mut env, &relay, &theirs, &sv::LIFTED).unwrap();

    finalize(&mut env, &relay, ours_pda, ours).unwrap();
    finalize(&mut env, &relay, other_pda, theirs).unwrap();

    assert_eq!(sv::consumer(&env).val, sv::VAL);
    assert_eq!(env.fetch::<consumer::Consumer>(&other_pda).val, sv::VAL * 3);
}

#[test]
fn relays_must_accumulate_once_per_consumer() {
    let mut env = env();
    let (relay, _) = relays(&env);
    let wat = sv::wat(sv::NAME);

    // A second consumer under the same `wat`, which one accumulation reached
    // before finalize spent its signatures.
    let payer = env.payer.pubkey();
    let router = sv::router_pda(&env);
    let create =
        ix::single_val::consumer::create(payer, payer, router, sv::NAME, sv::NEXT_FREE_NONCE);
    env.send(create, &[]).unwrap();
    let twin = consumer::Consumer::find_pda(&payer, sv::NEXT_FREE_NONCE).0;

    let args = args_for(sv::NAME, sv::VAL, sv::AGE);
    open(&mut env, &relay, &args).unwrap();
    accumulate(&mut env, &relay, &args, &sv::LIFTED).unwrap();
    assert_eq!(scratch(&env, &relay, wat).signer_count(), 2);

    let target = sv::consumer_pda(&env);
    finalize(&mut env, &relay, target, args.clone()).unwrap();
    assert_eq!(sv::consumer(&env).val, sv::VAL);
    assert_eq!(scratch(&env, &relay, wat).signer_count(), 0, "spent");

    // The same accumulation does not reach the twin.
    assert_err(
        finalize(&mut env, &relay, twin, args.clone()),
        "BarNotReached",
    );
    assert_eq!(env.fetch::<consumer::Consumer>(&twin).val, 0);

    // The signatures are still good, so a new round pokes it.
    open(&mut env, &relay, &args).unwrap();
    accumulate(&mut env, &relay, &args, &sv::LIFTED).unwrap();
    finalize(&mut env, &relay, twin, args).unwrap();
    assert_eq!(env.fetch::<consumer::Consumer>(&twin).val, sv::VAL);
}

#[test]
fn relays_can_recover_after_verifier_config_update() {
    let mut env = env();
    let (relay, _) = relays(&env);
    let args = args_for(sv::NAME, sv::VAL, sv::AGE);

    open(&mut env, &relay, &args).unwrap();
    accumulate(&mut env, &relay, &args, &sv::LIFTED[..1]).unwrap();

    let authority = env.verifier_authority.insecure_clone();
    let lift = ix::verifier::lift(authority.pubkey(), vec![validator(0x09).addr]);
    env.send(lift, &[&authority]).unwrap();
    assert_err(
        accumulate(&mut env, &relay, &args, &sv::LIFTED[1..]),
        "StaleScratch",
    );

    open(&mut env, &relay, &args).unwrap();
    accumulate(&mut env, &relay, &args, &sv::LIFTED).unwrap();
    let target = sv::consumer_pda(&env);
    finalize(&mut env, &relay, target, args).unwrap();
    assert_eq!(sv::consumer(&env).val, sv::VAL);
}

#[test]
fn relays_can_close_scratch_and_start_again() {
    let mut env = env();
    let (relay, _) = relays(&env);
    let wat = sv::wat(sv::NAME);

    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();
    close(&mut env, &relay, wat).unwrap();
    assert!(env
        .svm
        .get_account(&PokeScratch::find_pda(&relay.pubkey(), &wat).0)
        .is_none_or(|a| a.lamports == 0));

    sv::send_poke(&mut env, sv::VAL * 2, sv::AGE + 1).unwrap();
    assert_eq!(sv::consumer(&env).val, sv::VAL * 2);
}
