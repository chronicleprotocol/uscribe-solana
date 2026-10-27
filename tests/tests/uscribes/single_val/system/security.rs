//! Security properties.

use anchor_lang::{InstructionData, ToAccountMetas};
use consumer_interface::PokeArgs;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::encode_poke_payload;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::{ix, *};
use uscribe_verifier::crypto::{chronicle_signed_message, SCHEME_ECDSA};
use uscribe_verifier::PokeScratch;

/// A chain serving the oracle, with the router linked to its consumer.
fn env() -> Env {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    env
}

/// The arguments of a poke of `val` at `age`.
fn args(val: u128, age: u64) -> PokeArgs {
    PokeArgs {
        wat: sv::wat(sv::NAME),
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

/// Finalizes `relay`'s scratch onto the consumer.
fn finalize(env: &mut Env, relay: &Keypair, args: PokeArgs) -> TxResult {
    let target = sv::consumer_pda(env);
    let extra = sv::router_metas(env);
    let ix = ix::verifier::poke_finalize(relay.pubkey(), consumer::ID, target, args, extra);
    env.send(ix, &[relay])
}

/// `relay`'s scratch for the oracle.
fn scratch(env: &Env, relay: &Keypair) -> PokeScratch {
    let wat = sv::wat(sv::NAME);
    env.fetch(&PokeScratch::find_pda(&relay.pubkey(), &wat).0)
}

/// Sets the signature threshold, as the verifier authority does.
fn set_bar(env: &mut Env, bar: u8) {
    let authority = env.verifier_authority.insecure_clone();
    env.send(
        ix::verifier::set_bar(authority.pubkey(), bar),
        &[&authority],
    )
    .unwrap();
}

//------------------------------------------------------------------------------

#[test]
fn rogue_verifier_cannot_poke_consumer() {
    let mut env = sv::wired();
    sv::init_router(&mut env);
    env.install(rogue_verifier::ID, "rogue_verifier", env.payer.pubkey());

    let args = PokeArgs {
        wat: sv::wat(sv::NAME),
        payload: encode_poke_payload(sv::VAL, sv::AGE).unwrap(),
        proof_uri: sv::PROOF_URI.to_string(),
    };
    let (poke_signer, _bump) = args.find_signer(&rogue_verifier::ID);

    let mut accounts = rogue_verifier::accounts::Poke {
        poke_signer,
        consumer_program: consumer::ID,
        consumer: sv::consumer_pda(&env),
    }
    .to_account_metas(None);
    accounts.extend(sv::router_metas(&env));

    let ix = Instruction {
        program_id: rogue_verifier::ID,
        accounts,
        data: rogue_verifier::instruction::Poke { args }.data(),
    };
    assert_err(env.send(ix, &[]), "NotVerifier");
    assert_eq!(sv::consumer(&env).val, 0, "nothing was written");
}

#[test]
fn consumer_rejects_replayed_pokes() {
    let mut env = env();
    let relay = env.payer.insecure_clone();
    sv::send_poke(&mut env, sv::VAL, sv::AGE).unwrap();

    let replay = args(sv::VAL, sv::AGE);
    open(&mut env, &relay, &replay).unwrap();
    accumulate(&mut env, &relay, &replay, &sv::LIFTED).unwrap();

    assert_err(finalize(&mut env, &relay, replay), "StaleMessage");
    assert_eq!(sv::consumer(&env).age, sv::AGE, "the message still stands");
}

#[test]
fn consumer_rejects_offboarded_validator_signatures() {
    let mut env = env();
    let relay = env.payer.insecure_clone();
    let authority = env.verifier_authority.insecure_clone();

    // A third validator, so the set still reaches `bar` once one is dropped.
    let spare = 0x03;
    let lift = ix::verifier::lift(authority.pubkey(), vec![validator(spare).addr]);
    env.send(lift, &[&authority]).unwrap();

    let offboarded = sv::LIFTED[0];
    let drop = ix::verifier::drop(authority.pubkey(), vec![validator(offboarded).addr]);
    env.send(drop, &[&authority]).unwrap();

    let args = args(sv::VAL, sv::AGE);
    open(&mut env, &relay, &args).unwrap();
    assert_err(
        accumulate(&mut env, &relay, &args, &[offboarded]),
        "UnknownValidator",
    );

    // The validators that remain still carry a poke through.
    accumulate(&mut env, &relay, &args, &[sv::LIFTED[1], spare]).unwrap();
    finalize(&mut env, &relay, args).unwrap();
    assert_eq!(sv::consumer(&env).val, sv::VAL);
}

//------------------------------------------------------------------------------
// Operational hazards

/// `set_bar` does not bump the validator set revision, so it leaves every open
/// scratch standing. A scratch is checked against `bar` when it is finalized,
/// not when its signatures were gathered.
///
/// So a poke correctly refused under `bar` lands later under `bar - 1`, with
/// the signatures it already had.
#[test]
fn consumer_bar_update_does_not_invalidate_poke_scratches() {
    let mut env = env();
    let relay = env.payer.insecure_clone();
    let args = args(sv::VAL, sv::AGE);

    // One signature short of the threshold the oracle started under.
    open(&mut env, &relay, &args).unwrap();
    accumulate(&mut env, &relay, &args, &sv::LIFTED[..1]).unwrap();
    assert_err(finalize(&mut env, &relay, args.clone()), "BarNotReached");

    set_bar(&mut env, setup::BAR - 1);

    // The same scratch, untouched, now carries the poke through.
    assert_eq!(scratch(&env, &relay).signer_count(), 1, "no new signature");
    finalize(&mut env, &relay, args).unwrap();
    assert_eq!(
        sv::consumer(&env).val,
        sv::VAL,
        "a poke the old threshold refused"
    );
}
