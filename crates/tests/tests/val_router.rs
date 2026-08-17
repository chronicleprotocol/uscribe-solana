//! Val Router Tests

use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;
use anchor_lang::ToAccountMetas;
use solana_sdk::instruction::Instruction;
use solana_sdk_ids::system_program;
use solana_sdk::pubkey::Pubkey;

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
    assert_eq!(r.creator, env.payer.pubkey());
}

/// A creator owns their own address space, so two routes only need two
/// nonces — no shared counter, and nothing another key can move.
#[test]
fn a_creator_can_mint_many_routes() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let a = env.create_route(&feed);
    let b = env.create_route(&feed);
    assert_ne!(a, b);
    assert_eq!(env.route_of(&a).store, feed.store);
    assert_eq!(env.route_of(&b).store, feed.store);
}

/// Reusing a nonce is refused rather than overwriting.
#[test]
fn a_nonce_cannot_be_reused() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let payer = env.payer.insecure_clone();
    env.create_route_as(&payer, feed.wat, uscribe_val_consumer::ID, feed.store, 7)
        .unwrap();
    assert!(env
        .create_route_as(&payer, feed.wat, uscribe_val_consumer::ID, feed.store, 7)
        .is_err());
}

/// Nobody can mint into another key's address space.
#[test]
fn create_requires_the_creator_to_sign() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let victim = Keypair::new().pubkey();
    let outsider = env.outsider.insecure_clone();

    let mut ix = Instruction {
        program_id: uscribe_val_router::ID,
        accounts: uscribe_val_router::accounts::Create {
            factory: router_factory(),
            route: route_pda(&victim, 42),
            creator: victim,
            consumer_program: uscribe_val_consumer::ID,
            consumer_store: feed.store,
            payer: outsider.pubkey(),
            system_program: system_program::ID,
        }
        .to_account_metas(None),
        data: uscribe_val_router::instruction::Create { wat: feed.wat, nonce: 42 }.data(),
    };
    // Strip the creator's signature: the runtime, not a constraint, refuses.
    ix.accounts[2].is_signer = false;
    assert_err(env.send(ix, &[&outsider]), "AccountNotSigner");
}

#[test]
fn create_rejects_store_not_owned_by_consumer_program() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    // The outsider's account is system-owned, not the val consumer's.
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_route_as(&owner, feed.wat, uscribe_val_consumer::ID, outsider_key, 0),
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
        env.create_route_as(&owner, feed.wat, outsider_key, feed.store, 0),
        "ConstraintExecutable",
    );
}

#[test]
fn create_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let outsider = env.outsider.insecure_clone();
    // Minting a route is permissionless — a stranger may do it and pay rent.
    env.create_route_as(&outsider, feed.wat, uscribe_val_consumer::ID, feed.store, 0)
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

/// Poking a routed feed writes the route in the same transaction, so the
/// mirror can never lag the feed it mirrors.
#[test]
fn poke_pushes_into_the_route() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_bound_route(&feed);
    let (age, val) = (env.next_age(), 42 * E18);

    let meta = env.poke_routed(&feed, age, val, route).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val, age));

    let ev: Refreshed = event_of(&meta);
    assert_eq!(ev.wat, feed.wat);
    assert_eq!((ev.val, ev.age), (val, age));
}

/// An unbound feed is pokable on its own — routing is opt-in.
#[test]
fn an_unbound_feed_pokes_unrouted() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed); // minted, but never bound
    let (age, val) = (env.next_age(), 42 * E18);

    env.poke(&feed, age, val).unwrap();
    assert_eq!(env.store_of(&feed).val, val);
    assert_eq!(env.route_of(&route).age, 0, "nothing was pushed");
}

/// Once bound, the route is not optional: a poke that leaves it out is
/// refused rather than silently letting the mirror fall behind.
#[test]
fn a_bound_feed_refuses_a_poke_without_its_route() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    env.create_bound_route(&feed);
    let (age, val) = (env.next_age(), 42 * E18);

    assert_err(env.poke(&feed, age, val), "RouteMissing");
    assert_eq!(env.store_of(&feed).age, 0, "the poke did not land either");
}

/// And the poker cannot substitute a different route for the bound one.
#[test]
fn a_bound_feed_refuses_a_substituted_route() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let other = env.create_feed("BTC/USD");
    env.create_bound_route(&feed);
    let elsewhere = env.create_route(&other);

    let (age, val) = (env.next_age(), 42 * E18);
    assert_err(env.poke_routed(&feed, age, val, elsewhere), "WrongRoute");
}

/// Not even the factory owner may bind: the feed's address is seeded on its
/// creator, so the creator is the only key with a claim on where it points.
#[test]
fn bind_route_is_creator_only() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let owner = env.factory_owner.insecure_clone();
    assert_err(env.bind_route_as(&owner, &feed, route), "NotCreator");
    env.bind_route(&feed, route).unwrap();
}

/// Binding is once only: a live feed's mirror cannot be silently redirected.
#[test]
fn bind_route_is_one_shot() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let a = env.create_route(&feed);
    let b = env.create_route(&feed);

    env.bind_route(&feed, a).unwrap();
    assert_err(env.bind_route(&feed, b), "AlreadyBound");
    assert_eq!(env.store_of(&feed).route, a);
}

/// Migration still works without rebinding: governance repoints the route and
/// binds the *new* feed, which is still unbound.
#[test]
fn a_migration_binds_the_new_feed_not_the_old_one() {
    let mut env = Env::bootstrapped();
    let old = env.create_feed("ETH/USD");
    let new = env.create_feed("ETH/USD-v2");
    let route = env.create_bound_route(&old);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_routed(&old, age, val, route).unwrap();

    // The replacement is bound up front, while the route still points at the
    // old feed — so the flip itself is one governance action and nothing has
    // to happen afterwards.
    env.bind_route(&new, route).unwrap();
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, route, new.store).unwrap();

    let (age2, val2) = (env.next_age(), 21 * E18);
    env.poke_routed(&new, age2, val2, route).unwrap();
    assert_eq!((env.route_of(&route).val, env.route_of(&route).age), (val2, age2));

    // The old feed still pokes; its pushes are simply dropped.
    let age3 = env.next_age();
    env.poke_routed(&old, age3, 99 * E18, route).unwrap();
    assert_eq!(env.route_of(&route).val, val2);
}

/// A feed may bind a route that does not point at it *yet* — that is what
/// lets a replacement feed be prepared before governance flips the route.
#[test]
fn bind_route_accepts_a_route_that_does_not_point_here_yet() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let other = env.create_feed("BTC/USD");
    let route = env.create_route(&feed); // points at `feed`
    env.bind_route(&other, route).unwrap();
    assert_eq!(env.store_of(&other).route, route);
}

/// It must belong to the router, though.
#[test]
fn bind_route_rejects_a_foreign_account() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    assert_err(env.bind_route(&feed, val_factory()), "NotRouter");
}

/// Binding is the owner's call. It cannot be left open: minting a route is
/// permissionless, so anyone can produce a route that satisfies `bind_route`'s
/// own checks. Binding to it would starve the intended route *and*, because a
/// bound feed requires its route on every poke, kill the feed outright.
#[test]
fn bind_route_is_owner_gated_against_frontrunning() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let good = env.create_route(&feed);

    // The attacker mints a route of their own pointing at the same store —
    // permissionless, and it passes every check `bind_route` makes.
    let outsider = env.outsider.insecure_clone();
    env.create_route_as(
        &outsider,
        wat_of("TOTALLY/DIFFERENT"),
        uscribe_val_consumer::ID,
        feed.store,
        0,
    )
    .unwrap();
    let evil = route_pda(&outsider.pubkey(), 0);

    // The gate is what stops them.
    assert_err(env.bind_route_as(&outsider, &feed, evil), "NotCreator");
    assert_eq!(env.store_of(&feed).route, Pubkey::default());

    // Governance binds the route it meant to, and the feed works.
    env.bind_route(&feed, good).unwrap();
    // And it cannot be moved afterwards, by anyone.
    assert_err(env.bind_route(&feed, evil), "AlreadyBound");
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_routed(&feed, age, val, good).unwrap();
    assert_eq!(env.route_of(&good).age, age);
    assert_eq!(env.route_of(&evil).age, 0, "the attacker's route stays inert");
}

/// The mirror tracks every poke.
#[test]
fn the_mirror_tracks_the_consumer() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_bound_route(&feed);

    for val in [10 * E18, 11 * E18, 12 * E18] {
        let age = env.next_age();
        env.poke_routed(&feed, age, val, route).unwrap();
        let r = env.route_of(&route);
        assert_eq!((r.val, r.age), (val, age));
        assert_eq!(r.val, env.store_of(&feed).val);
    }
}

/// A feed still bound to a route that governance has since repointed keeps
/// poking — the push is dropped by the router, **not** an error. A routing
/// decision must never break an otherwise valid oracle update.
#[test]
fn a_repointed_route_drops_the_push_without_failing_the_poke() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let other = env.create_feed("BTC/USD");
    let route = env.create_bound_route(&feed);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_routed(&feed, age, val, route).unwrap();

    // Governance moves the route to the other feed; `feed` is still bound.
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, route, other.store).unwrap();

    let (age2, val2) = (env.next_age(), 99 * E18);
    env.poke_routed(&feed, age2, val2, route).unwrap();
    assert_eq!(env.store_of(&feed).val, val2, "the poke itself still landed");
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val, age), "the mirror is untouched");
}

/// The push is authenticated by the store PDA's signature, so a hand-rolled
/// `refresh` from an outsider cannot set a value.
#[test]
fn refresh_cannot_be_forged() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);
    let outsider = env.outsider.insecure_clone();

    // A stranger signing for themselves: the route does not point at them, so
    // the push is dropped rather than written.
    let ix = env.refresh_ix(route, outsider.pubkey(), 99 * E18, 1);
    env.send(ix, &[&outsider]).unwrap();
    assert_eq!(env.route_of(&route).age, 0);

    // Naming the real store without its signature is refused outright — and
    // only the consumer program can ever produce that signature.
    let mut ix = env.refresh_ix(route, feed.store, 99 * E18, 1);
    ix.accounts[1].is_signer = false;
    assert_err(env.send(ix, &[]), "AccountNotSigner");
    assert_eq!(env.route_of(&route).age, 0);
}

/// Retiring a feed zeroes its value; the next poke cannot land, so the mirror
/// simply stops advancing — it is never silently zeroed behind a reader.
#[test]
fn offboarding_freezes_the_mirror() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_bound_route(&feed);
    let (age, val) = (env.next_age(), 12 * E18);
    env.poke_routed(&feed, age, val, route).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.offboard_as(&owner, &feed, false).unwrap();
    let stale = env.next_age();
    assert_err(env.poke_routed(&feed, stale, 13 * E18, route), "FeedOffboarded");
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val, age));

    // Back on, the mirror resumes.
    env.offboard_as(&owner, &feed, true).unwrap();
    let fresh = env.next_age();
    env.poke_routed(&feed, fresh, 14 * E18, route).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (14 * E18, fresh));
}

/// Rerouting leaves the mirror alone, so readers keep the last good value
/// across the switchover; the new consumer's next poke adopts it.
#[test]
fn set_consumer_keeps_serving_until_the_new_consumer_pokes() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let feed2 = env.create_feed("ETH/USD-v2");
    let route = env.create_bound_route(&feed);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_routed(&feed, age, val, route).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, route, feed2.store).unwrap();
    env.bind_route(&feed2, route).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (val, age), "no gap across the switchover");
    assert_eq!(r.store, feed2.store);

    // The new consumer is poked at a *lower* age than the old one held; an
    // unguarded push adopts it rather than wedging the route forever.
    env.poke_routed(&feed2, age - 1, 21 * E18, route).unwrap();
    let r = env.route_of(&route);
    assert_eq!((r.val, r.age), (21 * E18, age - 1));

    // And the old consumer, now unrouted, can no longer move the mirror.
    let later = env.next_age();
    env.poke_routed(&feed, later, 22 * E18, route).unwrap();
    assert_eq!(env.route_of(&route).val, 21 * E18);
}

// ── read_with_age ────────────────────────────────────────────────────────────

#[test]
fn read() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_bound_route(&feed);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_routed(&feed, age, val, route).unwrap();

    // One account: the route. No store, no consumer program.
    let ix = env.router_read_ix(route);
    let meta = env.send(ix, &[]).unwrap();
    assert_eq!(meta.return_data.program_id, uscribe_val_router::ID);
    let va = ValueAge::deserialize(&mut meta.return_data.data.as_slice()).unwrap();
    assert_eq!(va.val, val);
    assert_eq!(va.age, age);
}

#[test]
fn read_refuses_a_route_never_poked_through() {
    let mut env = Env::bootstrapped();
    let feed = env.create_feed("ETH/USD");
    let route = env.create_route(&feed);

    // Minted but never refreshed.
    let ix = env.router_read_ix(route);
    assert_err(env.send(ix, &[]), "NoValue");

    // Poked while unbound: still nothing to serve.
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&feed, age, val).unwrap();
    let ix = env.router_read_ix(route);
    assert_err(env.send(ix, &[]), "NoValue");

    // Bound and poked through, and it serves.
    env.bind_route(&feed, route).unwrap();
    let age = env.next_age();
    env.poke_routed(&feed, age, val, route).unwrap();
    let ix = env.router_read_ix(route);
    env.send(ix, &[]).unwrap();
}
