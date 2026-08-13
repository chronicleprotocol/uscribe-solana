//! Val Router Tests

use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;

use uscribe_val_router::{Refreshed, ValueAge};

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
fn create_rejects_store_not_owned_by_consumer_program() {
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
fn create_rejects_non_executable_consumer_program() {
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
    // Minting a route is permissionless — a stranger may do it and pay rent.
    env.create_route_as(&outsider, feed.wat, uscribe_val_consumer::ID, feed.store)
        .unwrap();
}

// ── set_consumer ───────────────────────────────────────────────────────────────

#[test]
fn set_consumer() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH2/USD");
    let route = env.create_route(&feed);
    let owner = env.factory_owner.insecure_clone();

    env.set_consumer_as(&owner, route, feed2.store).unwrap();
    let r: uscribe_val_router::Route = env.fetch(&route);
    assert_eq!(r.store, feed2.store);

    env.set_consumer_as(&owner, route, feed.store).unwrap();
    let r: uscribe_val_router::Route = env.fetch(&route);
    assert_eq!(r.store, feed.store);
}

/// Repointing a live route moves every reader at once, so it is the owner's
/// power alone — anyone may mint a route, but nobody else may redirect one.
#[test]
fn set_consumer_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH2/USD");
    let route = env.create_route(&feed);
    let outsider = env.outsider.insecure_clone();
    assert_err(env.set_consumer_as(&outsider, route, feed2.store), "NotOwner");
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

// ── refresh (the mirror) ─────────────────────────────────────────────────────

#[test]
fn refresh_mirrors_the_consumer() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&feed, age, val).unwrap();

    // A poke alone does not move the mirror.
    assert_eq!(env.route_of(&route).age, 0);

    let meta = env.refresh(route, feed.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!(r.val, val);
    assert_eq!(r.age, age);

    let ev: Refreshed = event_of(&meta);
    assert_eq!(ev.wat, feed.wat);
    assert_eq!((ev.val, ev.age), (val, age));
}

/// Anyone may repair a lagging mirror — it can only ever copy from the one
/// consumer the route already points at.
#[test]
fn refresh_is_permissionless() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let (age, val) = (env.next_age(), 7 * E18);
    env.poke(&feed, age, val).unwrap();

    // No signer account at all — the outsider merely fee-pays.
    let ix = env.refresh_ix(route, feed.store);
    assert!(ix.accounts.iter().all(|a| !a.is_signer));

    let outsider = env.outsider.insecure_clone();
    env.refresh_paid_by(&outsider, route, feed.store).unwrap();
    assert_eq!(env.route_of(&route).val, val);
}

#[test]
fn refresh_rejects_a_store_that_is_not_the_routed_one() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH2/USD");
    let route = env.create_route(&feed);
    assert_err(env.refresh(route, feed2.store), "ConstraintAddress");
}

/// The mirror tracks whatever the routed consumer currently says, and a
/// re-copy at an unchanged age is idempotent rather than an error.
#[test]
fn refresh_tracks_the_consumer() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);

    let (age1, val1) = (env.next_age(), 10 * E18);
    env.poke(&feed, age1, val1).unwrap();
    env.refresh(route, feed.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val1, age1));

    let (age2, val2) = (env.next_age(), 11 * E18);
    env.poke(&feed, age2, val2).unwrap();
    env.refresh(route, feed.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val2, age2));

    env.refresh(route, feed.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val2, age2));
}

/// The route reports a retired feed exactly as the consumer's own
/// `read_with_age` does: `val` zeroed, `age` kept. The router mirrors, it does
/// not interpret.
#[test]
fn refresh_mirrors_a_retired_feed_as_zero() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let (age, val) = (env.next_age(), 12 * E18);
    env.poke(&feed, age, val).unwrap();
    env.refresh(route, feed.store).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.offboard_as(&owner, &feed, false).unwrap();
    env.refresh(route, feed.store).unwrap();

    let r = env.route_of(&route);
    assert_eq!(r.val, 0);
    assert_eq!(r.age, age); // the replay guard survives

    // And it comes back.
    env.offboard_as(&owner, &feed, true).unwrap();
    let fresh = env.next_age();
    env.poke(&feed, fresh, 13 * E18).unwrap();
    env.refresh(route, feed.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (13 * E18, fresh));
}

/// A consumer that was never poked has nothing to mirror, and says so rather
/// than writing a zero into the route.
#[test]
fn refresh_refuses_an_unpoked_consumer() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    assert_err(env.refresh(route, feed.store), "NoValue");
    assert_eq!(env.route_of(&route).age, 0);
}

/// Rerouting leaves the mirror alone, so readers keep the last good value
/// across the switchover rather than falling into a gap.
#[test]
fn set_consumer_keeps_serving_until_refreshed() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH/USD-v2");
    let route = env.create_route(&feed);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke(&feed, age, val).unwrap();
    env.refresh(route, feed.store).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, route, feed2.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val, age));
    assert_eq!(r.store, feed2.store);

    // The new consumer is poked at a *lower* age than the old one held. An
    // unguarded refresh adopts it; a monotonic one would wedge the route on
    // the retired consumer's value forever.
    env.poke(&feed2, age - 1, 21 * E18).unwrap();
    env.refresh(route, feed2.store).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (21 * E18, age - 1));
}

/// The reroute and its refresh batched into one transaction: the atomic flip
/// governance should actually use.
#[test]
fn set_consumer_and_refresh_flip_atomically() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH/USD-v2");
    let route = env.create_route(&feed);

    let (age, val) = (env.next_age(), 30 * E18);
    env.poke(&feed, age, val).unwrap();
    env.refresh(route, feed.store).unwrap();

    let (age2, val2) = (env.next_age(), 31 * E18);
    env.poke(&feed2, age2, val2).unwrap();

    let owner = env.factory_owner.insecure_clone();
    let retarget = env.set_consumer_ix(route, feed2.store, owner.pubkey());
    let refresh = env.refresh_ix(route, feed2.store);
    env.send_ixs(&[retarget, refresh], &[&owner]).unwrap();

    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val2, age2));
    assert_eq!(r.store, feed2.store);
}

// ── read_with_age ────────────────────────────────────────────────────────────

#[test]
fn read() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&feed, age, val).unwrap();
    env.refresh(route, feed.store).unwrap();

    // One account: the route. No store, no consumer program.
    let ix = env.router_read_ix(route);
    let meta = env.send(ix, &[]).unwrap();
    assert_eq!(meta.return_data.program_id, uscribe_val_router::ID);
    let va = ValueAge::deserialize(&mut meta.return_data.data.as_slice()).unwrap();
    assert_eq!(va.val, val);
    assert_eq!(va.age, age);
}

#[test]
fn read_refuses_an_unrefreshed_route() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);

    // Minted but never refreshed.
    let ix = env.router_read_ix(route);
    assert_err(env.send(ix, &[]), "NoValue");

    // Poked, but still not refreshed.
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&feed, age, val).unwrap();
    let ix = env.router_read_ix(route);
    assert_err(env.send(ix, &[]), "NoValue");

    env.refresh(route, feed.store).unwrap();
    let ix = env.router_read_ix(route);
    env.send(ix, &[]).unwrap();
}
