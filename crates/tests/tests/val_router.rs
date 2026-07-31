//! Val Router Tests

use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;

use uscribe_val_consumer::ValueAge;

// ── create ───────────────────────────────────────────────────────────────────

#[test]
fn create() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let r: uscribe_val_router::Route = env.fetch(&route);
    assert_eq!(r.wat, feed.wat);
    assert_eq!(r.program, uscribe_val_consumer::ID);
    assert_eq!(r.store, feed.store);
    assert_eq!(r.index, 0);
}

#[test]
fn create_increments_route_counter() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    env.create_route(&feed);
    env.create_route(&feed);
    assert_eq!(env.router_factory_count(), 2);
}

#[test]
fn create_rejects_store_not_owned_by_target_program() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    // The outsider's account is system-owned, not the val consumer's.
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_route_as(&owner, feed.wat, uscribe_val_consumer::ID, outsider_key),
        "ConstraintOwner",
    );
}

#[test]
fn create_rejects_non_executable_target_program() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_route_as(&owner, feed.wat, outsider_key, feed.store),
        "ConstraintExecutable",
    );
}

#[test]
fn create_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let outsider = env.outsider.insecure_clone();
    assert_err(
        env.create_route_as(&outsider, feed.wat, uscribe_val_consumer::ID, feed.store),
        "NotOwner",
    );
}

// ── set_target ───────────────────────────────────────────────────────────────

#[test]
fn set_target() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH2/USD");
    let route = env.create_route(&feed);
    let retargeter = env.retargeter.insecure_clone();

    env.set_target_as(&retargeter, route, feed2.store).unwrap();
    let r: uscribe_val_router::Route = env.fetch(&route);
    assert_eq!(r.store, feed2.store);

    env.set_target_as(&retargeter, route, feed.store).unwrap();
    let r: uscribe_val_router::Route = env.fetch(&route);
    assert_eq!(r.store, feed.store);
}

#[test]
fn set_target_is_retargeter_gated() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH2/USD");
    let route = env.create_route(&feed);
    let owner = env.factory_owner.insecure_clone();
    let outsider = env.outsider.insecure_clone();
    assert_err(env.set_target_as(&owner, route, feed2.store), "NotRetargeter");
    assert_err(env.set_target_as(&outsider, route, feed2.store), "NotRetargeter");
}

// ── roles ────────────────────────────────────────────────────────────────────

#[test]
fn set_owner() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    env.svm.airdrop(&next.pubkey(), 1_000_000_000).unwrap();
    let old = env.factory_owner.insecure_clone();

    let set_owner = |env: &mut Env, to: &Keypair, as_: &Keypair| {
        let ix = env.router_role_ix(
            uscribe_val_router::instruction::SetOwner { new_owner: to.pubkey() }.data(),
            as_.pubkey(),
        );
        env.send(ix, &[as_])
    };

    set_owner(&mut env, &next, &old).unwrap();
    assert_err(set_owner(&mut env, &old, &old), "NotOwner");
    set_owner(&mut env, &old, &next).unwrap();
    let f: uscribe_val_router::Factory = env.fetch(&router_factory());
    assert_eq!(f.owner, old.pubkey());
}

#[test]
fn set_retargeter() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    env.svm.airdrop(&next.pubkey(), 1_000_000_000).unwrap();
    let old = env.retargeter.insecure_clone();

    let set_retargeter = |env: &mut Env, to: &Keypair, as_: &Keypair| {
        let ix = env.router_role_ix(
            uscribe_val_router::instruction::SetRetargeter { new_retargeter: to.pubkey() }.data(),
            as_.pubkey(),
        );
        env.send(ix, &[as_])
    };

    set_retargeter(&mut env, &next, &old).unwrap();
    assert_err(set_retargeter(&mut env, &old, &old), "NotRetargeter");
    set_retargeter(&mut env, &old, &next).unwrap();
    let f: uscribe_val_router::Factory = env.fetch(&router_factory());
    assert_eq!(f.retargeter, old.pubkey());
}

// ── read_with_age ────────────────────────────────────────────────────────────

#[test]
fn read() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&feed, age, val).unwrap();

    let ix = env.router_read_ix(route, feed.store);
    let meta = env.send(ix, &[]).unwrap();
    assert_eq!(meta.return_data.program_id, uscribe_val_router::ID);
    let va = ValueAge::deserialize(&mut meta.return_data.data.as_slice()).unwrap();
    assert_eq!(va.val, val);
    assert_eq!(va.age, age);
}

#[test]
fn read_rejects_a_store_that_is_not_the_routed_one() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH2/USD");
    let route = env.create_route(&feed);
    let ix = env.router_read_ix(route, feed2.store);
    assert_err(env.send(ix, &[]), "ConstraintAddress");
}
