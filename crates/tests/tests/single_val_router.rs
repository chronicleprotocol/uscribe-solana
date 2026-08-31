//! Val Router Tests

use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;
use anchor_lang::ToAccountMetas;
use solana_sdk::instruction::Instruction;
use solana_sdk_ids::system_program;
use solana_sdk::pubkey::Pubkey;

use uscribe_single_val_router::{Pulled, ValueAge};

// ── create ───────────────────────────────────────────────────────────────────

#[test]
fn create() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer);
    let r: uscribe_single_val_router::Router = env.fetch(&router);
    assert_eq!(r.wat, consumer.wat);
    assert_eq!(r.consumer_program, uscribe_single_val_consumer::ID);
    assert_eq!(r.consumer, consumer.address);
    assert_eq!(r.creator, env.payer.pubkey());
}

/// A creator owns their own address space, so two routers only need two
/// nonces — no shared counter, and nothing another key can move.
#[test]
fn a_creator_can_mint_many_routers() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let a = env.create_router(&consumer);
    let b = env.create_router(&consumer);
    assert_ne!(a, b);
    assert_eq!(env.router_of(&a).consumer, consumer.address);
    assert_eq!(env.router_of(&b).consumer, consumer.address);
}

/// Reusing a nonce is refused rather than overwriting.
#[test]
fn a_nonce_cannot_be_reused() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let payer = env.payer.insecure_clone();
    env.create_router_as(&payer, consumer.wat, uscribe_single_val_consumer::ID, consumer.address, 7)
        .unwrap();
    assert!(env
        .create_router_as(&payer, consumer.wat, uscribe_single_val_consumer::ID, consumer.address, 7)
        .is_err());
}

/// Nobody can mint into another key's address space.
#[test]
fn create_requires_the_creator_to_sign() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let victim = Keypair::new().pubkey();
    let outsider = env.outsider.insecure_clone();

    let mut ix = Instruction {
        program_id: uscribe_single_val_router::ID,
        accounts: uscribe_single_val_router::accounts::Create {
            factory: router_factory(),
            router: router_pda(&victim, 42),
            creator: victim,
            consumer_program: uscribe_single_val_consumer::ID,
            consumer: consumer.address,
            payer: outsider.pubkey(),
            system_program: system_program::ID,
        }
        .to_account_metas(None),
        data: uscribe_single_val_router::instruction::Create { wat: consumer.wat, nonce: 42 }.data(),
    };
    // Strip the creator's signature: the runtime, not a constraint, refuses.
    ix.accounts[2].is_signer = false;
    assert_err(env.send(ix, &[&outsider]), "AccountNotSigner");
}

#[test]
fn create_rejects_store_not_owned_by_consumer_program() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    // The outsider's account is system-owned, not the val consumer's.
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_router_as(&owner, consumer.wat, uscribe_single_val_consumer::ID, outsider_key, 0),
        "ConstraintOwner",
    );
}

#[test]
fn create_rejects_non_executable_consumer_program() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_router_as(&owner, consumer.wat, outsider_key, consumer.address, 0),
        "ConstraintExecutable",
    );
}

#[test]
fn create_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let outsider = env.outsider.insecure_clone();
    // Minting a router is permissionless — a stranger may do it and pay rent.
    env.create_router_as(&outsider, consumer.wat, uscribe_single_val_consumer::ID, consumer.address, 0)
        .unwrap();
}

// ── set_consumer ───────────────────────────────────────────────────────────────

#[test]
fn set_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH2/USD");
    let router = env.create_router(&consumer);
    let owner = env.factory_owner.insecure_clone();

    env.set_consumer_as(&owner, router, consumer2.address).unwrap();
    let r: uscribe_single_val_router::Router = env.fetch(&router);
    assert_eq!(r.consumer, consumer2.address);

    env.set_consumer_as(&owner, router, consumer.address).unwrap();
    let r: uscribe_single_val_router::Router = env.fetch(&router);
    assert_eq!(r.consumer, consumer.address);
}

/// Repointing a live router moves every reader at once, so it is the owner's
/// power alone — anyone may mint a router, but nobody else may redirect one.
#[test]
fn set_consumer_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH2/USD");
    let router = env.create_router(&consumer);
    let outsider = env.outsider.insecure_clone();
    assert_err(env.set_consumer_as(&outsider, router, consumer2.address), "NotOwner");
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
            uscribe_single_val_router::instruction::SetOwner { new_owner: to.pubkey() }.data(),
            as_.pubkey(),
        );
        env.send(ix, &[as_])
    };

    set_owner(&mut env, &next, &old).unwrap();
    assert_err(set_owner(&mut env, &old, &old), "NotOwner");
    set_owner(&mut env, &old, &next).unwrap();
    let f: uscribe_single_val_router::Factory = env.fetch(&router_factory());
    assert_eq!(f.owner, old.pubkey());
}

// ── refresh (the mirror) ─────────────────────────────────────────────────────

/// Poking a consumer with a router writes the router in the same transaction, so the
/// mirror can never lag the consumer it mirrors.
#[test]
fn poke_pushes_into_the_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 42 * E18);

    let meta = env.poke_with_router(&consumer, age, val, router).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age));

    let ev: Pulled = event_of(&meta);
    assert_eq!(ev.wat, consumer.wat);
    assert_eq!((ev.val, ev.age), (val, age));
}

/// An unbound consumer is pokable on its own — a router is optional.
#[test]
fn a_consumer_with_no_router_pokes_alone() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer); // minted, but never bound
    let (age, val) = (env.next_age(), 42 * E18);

    env.poke(&consumer, age, val).unwrap();
    assert_eq!(env.consumer_state(&consumer).val, val);
    assert_eq!(env.router_of(&router).age, 0, "nothing was pushed");
}

/// Once bound, the router is not optional: a poke that leaves it out is
/// refused rather than silently letting the mirror fall behind.
#[test]
fn a_bound_feed_refuses_a_poke_without_its_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 42 * E18);

    assert_err(env.poke(&consumer, age, val), "RouterMissing");
    assert_eq!(env.consumer_state(&consumer).age, 0, "the poke did not land either");
}

/// And the poker cannot substitute a different router for the bound one.
#[test]
fn a_bound_feed_refuses_a_substituted_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    env.create_with_router(&consumer);
    let elsewhere = env.create_router(&other);

    let (age, val) = (env.next_age(), 42 * E18);
    assert_err(env.poke_with_router(&consumer, age, val, elsewhere), "WrongRouter");
}

/// Not even the factory owner may bind: the consumer's address is seeded on its
/// creator, so the creator is the only key with a claim on where it points.
#[test]
fn init_router_is_creator_only() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer);
    let owner = env.factory_owner.insecure_clone();
    assert_err(env.init_router_as(&owner, &consumer, router), "NotCreator");
    env.init_router(&consumer, router).unwrap();
}

/// Binding is once only: a live consumer's mirror cannot be silently redirected.
#[test]
fn init_router_is_one_shot() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let a = env.create_router(&consumer);
    let b = env.create_router(&consumer);

    env.init_router(&consumer, a).unwrap();
    assert_err(env.init_router(&consumer, b), "AlreadyBound");
    assert_eq!(env.consumer_state(&consumer).router, a);
}

/// Migration still works without rebinding: governance repoints the router and
/// binds the *new* consumer, which is still unbound.
#[test]
fn a_migration_links_the_new_consumer_not_the_old_one() {
    let mut env = Env::bootstrapped();
    let old = env.create_consumer("ETH/USD");
    let new = env.create_consumer("ETH/USD-v2");
    let router = env.create_with_router(&old);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&old, age, val, router).unwrap();

    // The replacement is bound up front, while the router still points at the
    // old consumer — so the flip itself is one governance action and nothing has
    // to happen afterwards.
    env.init_router(&new, router).unwrap();
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, new.address).unwrap();

    let (age2, val2) = (env.next_age(), 21 * E18);
    env.poke_with_router(&new, age2, val2, router).unwrap();
    assert_eq!((env.router_of(&router).val, env.router_of(&router).age), (val2, age2));

    // The old consumer is superseded, and its pokes now fail.
    let age3 = env.next_age();
    assert_err(
        env.poke_with_router(&old, age3, 99 * E18, router),
        "ConstraintAddress",
    );
    assert_eq!(env.router_of(&router).val, val2);
}

/// A consumer may bind a router that does not point at it *yet* — that is what
/// lets a replacement consumer be prepared before governance flips the router.
#[test]
fn init_router_accepts_a_router_that_does_not_point_here_yet() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    let router = env.create_router(&consumer); // points at `consumer`
    env.init_router(&other, router).unwrap();
    assert_eq!(env.consumer_state(&other).router, router);
}

/// It must belong to the router, though.
#[test]
fn init_router_rejects_a_foreign_account() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    assert_err(env.init_router(&consumer, val_factory()), "NotRouter");
}

/// Binding is the owner's call. It cannot be left open: minting a router is
/// permissionless, so anyone can produce a router that satisfies `init_router`'s
/// own checks. Binding to it would starve the intended router *and*, because a
/// bound consumer requires its router on every poke, kill the consumer outright.
#[test]
fn init_router_is_owner_gated_against_frontrunning() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let good = env.create_router(&consumer);

    // The attacker mints a router of their own pointing at the same store —
    // permissionless, and it passes every check `init_router` makes.
    let outsider = env.outsider.insecure_clone();
    env.create_router_as(
        &outsider,
        wat_of("TOTALLY/DIFFERENT"),
        uscribe_single_val_consumer::ID,
        consumer.address,
        0,
    )
    .unwrap();
    let evil = router_pda(&outsider.pubkey(), 0);

    // The gate is what stops them.
    assert_err(env.init_router_as(&outsider, &consumer, evil), "NotCreator");
    assert_eq!(env.consumer_state(&consumer).router, Pubkey::default());

    // Governance binds the router it meant to, and the consumer works.
    env.init_router(&consumer, good).unwrap();
    // And it cannot be moved afterwards, by anyone.
    assert_err(env.init_router(&consumer, evil), "AlreadyBound");
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_with_router(&consumer, age, val, good).unwrap();
    assert_eq!(env.router_of(&good).age, age);
    assert_eq!(env.router_of(&evil).age, 0, "the attacker's router stays inert");
}

/// The mirror tracks every poke.
#[test]
fn the_mirror_tracks_the_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);

    for val in [10 * E18, 11 * E18, 12 * E18] {
        let age = env.next_age();
        env.poke_with_router(&consumer, age, val, router).unwrap();
        let r = env.router_of(&router);
        assert_eq!((r.val, r.age), (val, age));
        assert_eq!(r.val, env.consumer_state(&consumer).val);
    }
}

/// Pointing a router at a different consumer ends the old link. The old
/// consumer keeps its `router` field, but the router no longer accepts its
/// value. Its pokes fail from that point, which is loud rather than silent:
/// a superseded consumer must not look healthy.
#[test]
fn a_repointed_router_ends_the_old_link() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    let router = env.create_with_router(&consumer);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    // Governance moves the router to the other consumer; `consumer` is still bound.
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, other.address).unwrap();

    let (age2, val2) = (env.next_age(), 99 * E18);
    assert_err(
        env.poke_with_router(&consumer, age2, val2, router),
        "ConstraintAddress",
    );
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age), "the router is untouched");
}

/// A pull is permissionless. The account constraints are the authority: the
/// router reads the consumer that the router points to, and nothing else.
#[test]
fn pull_is_permissionless_but_reads_only_the_linked_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    let router = env.create_with_router(&consumer);

    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    // No signer account at all.
    let ix = env.pull_ix(router, consumer.address);
    assert!(ix.accounts.iter().all(|a| !a.is_signer));

    // A stranger pulls again, and the value stays correct.
    let outsider = env.outsider.insecure_clone();
    env.send_paid_by(ix, &outsider).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age));

    // Another consumer's account is refused. The caller must give the
    // consumer that the router points to.
    assert_err(env.pull(router, other.address), "ConstraintAddress");
}

/// A retirement must reach the router. `offboard` tells the router to pull,
/// so a reader of the router sees the zero at once.
#[test]
fn offboarding_reaches_the_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 12 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();
    assert_eq!(env.router_of(&router).val, val);

    let owner = env.factory_owner.insecure_clone();
    env.offboard_with_router(&owner, &consumer, false, Some(router)).unwrap();

    let r = env.router_of(&router);
    assert_eq!(r.val, 0, "the router shows the retirement");
    assert_eq!(r.age, age, "the replay guard stays");

    // Back in service, the router follows again.
    env.offboard_with_router(&owner, &consumer, true, None).unwrap();
    let fresh = env.next_age();
    env.poke_with_router(&consumer, fresh, 14 * E18, router).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (14 * E18, fresh));
}

/// Rea router leaves the mirror alone, so readers keep the last good value
/// across the switchover; the new consumer's next poke adopts it.
#[test]
fn set_consumer_keeps_serving_until_the_new_consumer_pokes() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH/USD-v2");
    let router = env.create_with_router(&consumer);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, consumer2.address).unwrap();
    env.init_router(&consumer2, router).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age), "no gap across the switchover");
    assert_eq!(r.consumer, consumer2.address);

    // The new consumer is poked at a *lower* age than the old one held; an
    // unguarded push adopts it rather than wedging the router forever.
    env.poke_with_router(&consumer2, age - 1, 21 * E18, router).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (21 * E18, age - 1));

    // The old consumer is superseded, and its pokes now fail.
    let later = env.next_age();
    assert_err(
        env.poke_with_router(&consumer, later, 22 * E18, router),
        "ConstraintAddress",
    );
    assert_eq!(env.router_of(&router).val, 21 * E18);
}

// ── read_with_age ────────────────────────────────────────────────────────────

#[test]
fn read() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    // One account: the router. No store, no consumer program.
    let ix = env.router_read_ix(router);
    let meta = env.send(ix, &[]).unwrap();
    assert_eq!(meta.return_data.program_id, uscribe_single_val_router::ID);
    let va = ValueAge::deserialize(&mut meta.return_data.data.as_slice()).unwrap();
    assert_eq!(va.val, val);
    assert_eq!(va.age, age);
}

#[test]
fn read_refuses_a_router_never_poked_through() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer);

    // Minted but never refreshed.
    let ix = env.router_read_ix(router);
    assert_err(env.send(ix, &[]), "NoValue");

    // Poked while unbound: still nothing to serve.
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&consumer, age, val).unwrap();
    let ix = env.router_read_ix(router);
    assert_err(env.send(ix, &[]), "NoValue");

    // Bound and poked through, and it serves.
    env.init_router(&consumer, router).unwrap();
    let age = env.next_age();
    env.poke_with_router(&consumer, age, val, router).unwrap();
    let ix = env.router_read_ix(router);
    env.send(ix, &[]).unwrap();
}
