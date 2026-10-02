//! The arrangement more than one test file needs.
//!
//! What a single file arranges stays in that file. This holds only what has
//! earned a home, so the chain a test starts from reads the same everywhere.

use anchor_lang::prelude::Pubkey;
use consumer_interface::PokeArgs;
use solana_program::keccak;
use solana_sdk::instruction::AccountMeta;
use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::encode_poke_payload;
use uscribe_single_val_router as router;
use uscribe_verifier::crypto::{chronicle_signed_message, SCHEME_ECDSA};

use crate::{ix, validator, Env, TxResult, AGE_INITIAL, BAR};

/// The name of the oracle [`wired`] makes.
pub const NAME: &str = "ETH/USD";

/// A second oracle, for a test that needs two.
pub const OTHER_NAME: &str = "BTC/USD";

/// The creator's salt for the router and consumer [`wired`] makes.
pub const NONCE: u64 = 7;

/// The validators [`wired`] lifts. `BAR` of them sign each poke.
pub const LIFTED: [u8; 2] = [0x01, 0x02];

pub const PROOF_URI: &str = "ipfs://proof";

/// A value in `Consumer::DECIMALS` precision.
pub const VAL: u128 = 2_500_000_000_000_000_000_000;

/// An age the starting clock accepts, being the clock itself.
pub const AGE: u64 = AGE_INITIAL as u64;

/// A chain with the verifier running, [`LIFTED`] in the registry, both
/// factories started, and one router and consumer made.
///
/// The router holds no consumer, so a test that wants the two joined calls
/// `init_router` itself.
pub fn wired() -> Env {
    let mut env = Env::new();
    let payer = env.payer.pubkey();

    let init = ix::verifier::init(env.verifier_owner.pubkey(), BAR, payer);
    env.send(init, &[]).unwrap();

    let owner = env.verifier_owner.insecure_clone();
    let addrs = LIFTED.iter().map(|&id| validator(id).addr).collect();
    env.send(ix::verifier::lift(owner.pubkey(), addrs), &[&owner])
        .unwrap();

    env.send(ix::consumer::init_factory(payer), &[]).unwrap();

    let init = ix::router::init_factory(env.router_owner.pubkey(), payer);
    env.send(init, &[]).unwrap();
    env.send(ix::router::create(payer, payer, NAME, NONCE), &[])
        .unwrap();

    let create = ix::consumer::create(payer, payer, router_pda(&env), NAME, NONCE);
    env.send(create, &[]).unwrap();
    env
}

/// The consumer identifier of `name`.
pub fn wat(name: &str) -> [u8; 32] {
    keccak::hash(name.as_bytes()).to_bytes()
}

/// The router [`wired`] made.
pub fn router_pda(env: &Env) -> Pubkey {
    router::Router::find_pda(&env.payer.pubkey(), NONCE).0
}

/// The consumer [`wired`] made.
pub fn consumer_pda(env: &Env) -> Pubkey {
    consumer::Consumer::find_pda(&env.payer.pubkey(), NONCE).0
}

/// The consumer [`wired`] made.
pub fn consumer(env: &Env) -> consumer::Consumer {
    env.fetch(&consumer_pda(env))
}

/// The router [`wired`] made.
pub fn router(env: &Env) -> router::Router {
    env.fetch(&router_pda(env))
}

/// Joins the router to the consumer, which is the live arrangement.
pub fn join(env: &mut Env) {
    let payer = env.payer.pubkey();
    let ix = ix::router::init_router(router_pda(env), consumer::ID, consumer_pda(env), payer);
    env.send(ix, &[]).unwrap();
}

/// The accounts the single_val consumer wants behind its own.
pub fn router_metas(env: &Env) -> Vec<AccountMeta> {
    vec![
        AccountMeta::new_readonly(router::ID, false),
        AccountMeta::new(router_pda(env), false),
    ]
}

/// The arguments of a poke of `val` at `age`.
pub fn poke_args(val: u128, age: u64) -> PokeArgs {
    PokeArgs {
        wat: wat(NAME),
        payload: encode_poke_payload(val, age).unwrap(),
        proof_uri: PROOF_URI.to_string(),
    }
}

/// Runs the whole verifier flow and returns what `poke_finalize` gave back.
pub fn send_poke_with(env: &mut Env, args: PokeArgs, extra: Vec<AccountMeta>) -> TxResult {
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
pub fn send_poke(env: &mut Env, val: u128, age: u64) -> TxResult {
    let extra = router_metas(env);
    send_poke_with(env, poke_args(val, age), extra)
}
