//! The arrangement more than one test file needs.
//!
//! What a single file arranges stays in that file. This holds only what has
//! earned a home, so the chain a test starts from reads the same everywhere.
//!
//! Each uscribe has a module of its own. What every uscribe needs, the
//! verifier, sits here.

pub mod single_val;

use solana_sdk::signature::Signer;

use crate::{ix, validator, Env};

/// The signature threshold [`verifier`] starts a chain with.
pub const BAR: u8 = 2;

/// A chain with the verifier running and `lifted` in its validator set.
///
/// Nothing else is started, so each uscribe builds on this.
pub fn verifier(lifted: &[u8]) -> Env {
    let mut env = Env::new();
    let owner = env.verifier_owner.insecure_clone();

    let init = ix::verifier::init(owner.pubkey(), env.payer.pubkey());
    env.send(init, &[]).unwrap();

    env.send(ix::verifier::set_bar(owner.pubkey(), BAR), &[&owner])
        .unwrap();

    let addrs = lifted.iter().map(|&id| validator(id).addr).collect();
    env.send(ix::verifier::lift(owner.pubkey(), addrs), &[&owner])
        .unwrap();
    env
}
