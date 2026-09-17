//! Val Router Tests

use anchor_lang::ToAccountMetas;
use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use uscribe_tests::*;

use uscribe_single_val_router::{Pulled, ValueAge};

//------------------------------------------------------------------------------
// create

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

/// A creator owns their address space. Two routers need only two nonces.
#[test]
fn create_gives_one_creator_many_routers() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let a = env.create_router(&consumer);
    let b = env.create_router(&consumer);
    assert_ne!(a, b);
    assert_eq!(env.router_of(&a).consumer, consumer.address);
    assert_eq!(env.router_of(&b).consumer, consumer.address);
}

/// A repeated nonce fails. It does not write over the account.
#[test]
fn create_fails_if_the_nonce_is_reused() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let payer = env.payer.insecure_clone();
    env.create_router_as(
        &payer,
        &consumer.name,
        uscribe_single_val_consumer::ID,
        consumer.address,
        7,
    )
    .unwrap();
    assert!(env
        .create_router_as(
            &payer,
            &consumer.name,
            uscribe_single_val_consumer::ID,
            consumer.address,
            7
        )
        .is_err());
}

/// No key can mint into another key's address space.
#[test]
fn create_fails_if_the_creator_does_not_sign() {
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
        data: uscribe_single_val_router::instruction::Create {
            name: consumer.name.clone(),
            nonce: 42,
        }
        .data(),
    };
    // Remove the creator's signature.
    ix.accounts[2].is_signer = false;
    assert_err(env.send(ix, &[&outsider]), "AccountNotSigner");
}

#[test]
fn create_fails_if_the_consumer_program_does_not_own_it() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    // The outsider's account is system-owned, not the val consumer's.
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_router_as(
            &owner,
            &consumer.name,
            uscribe_single_val_consumer::ID,
            outsider_key,
            0,
        ),
        "ConstraintOwner",
    );
}

#[test]
fn create_fails_if_the_consumer_program_is_not_executable() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.create_router_as(&owner, &consumer.name, outsider_key, consumer.address, 0),
        "ConstraintExecutable",
    );
}

//------------------------------------------------------------------------------
// set_consumer

#[test]
fn set_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH2/USD");
    let router = env.create_router(&consumer);
    let owner = env.factory_owner.insecure_clone();

    env.set_consumer_as(&owner, router, consumer2.address)
        .unwrap();
    let r: uscribe_single_val_router::Router = env.fetch(&router);
    assert_eq!(r.consumer, consumer2.address);

    env.set_consumer_as(&owner, router, consumer.address)
        .unwrap();
    let r: uscribe_single_val_router::Router = env.fetch(&router);
    assert_eq!(r.consumer, consumer.address);
}

#[test]
fn set_consumer_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH2/USD");
    let router = env.create_router(&consumer);
    let outsider = env.outsider.insecure_clone();
    assert_err(
        env.set_consumer_as(&outsider, router, consumer2.address),
        "NotOwner",
    );
}

#[test]
fn set_consumer_emits_consumer_updated() {
    let mut env = Env::bootstrapped();
    let first = env.create_consumer("ETH/USD");
    let router = env.create_router(&first);
    env.init_router(&first, router).unwrap();

    let next = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();

    let meta = env.set_consumer_as(&owner, router, next.address).unwrap();

    let ev = event_of::<uscribe_single_val_router::ConsumerUpdated>(&meta);
    assert_eq!(
        (ev.wat, ev.consumer, ev.consumer_program),
        (next.wat, next.address, uscribe_single_val_consumer::ID)
    );
}

//------------------------------------------------------------------------------
// Roles

#[test]
fn set_owner() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    env.svm.airdrop(&next.pubkey(), 1_000_000_000).unwrap();
    let old = env.factory_owner.insecure_clone();

    let set_owner = |env: &mut Env, to: &Keypair, as_: &Keypair| {
        let ix = env.router_role_ix(
            uscribe_single_val_router::instruction::SetOwner {
                new_owner: to.pubkey(),
            }
            .data(),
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

//------------------------------------------------------------------------------
// Refresh (the mirror)
/// Poking a consumer with a router writes the router in the same transaction, so the
/// mirror can never lag the consumer it mirrors.

#[test]
fn poke_pulls_into_the_router() {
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

/// A consumer with no router still takes pokes. A router is optional.
#[test]
fn poke_lands_without_a_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer); // minted, but never bound
    let (age, val) = (env.next_age(), 42 * E18);

    env.poke(&consumer, age, val).unwrap();
    assert_eq!(env.consumer_state(&consumer).val, val);
    assert_eq!(env.router_of(&router).age, 0, "nothing was pushed");
}

/// After `init_router`, the router is not optional. A poke without it fails.
/// Thus the router cannot fall behind without notice.
#[test]
fn poke_fails_if_the_router_is_missing() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 42 * E18);

    assert_err(env.poke(&consumer, age, val), "RouterMissing");
    assert_eq!(
        env.consumer_state(&consumer).age,
        0,
        "the poke did not land either"
    );
}

/// The poker cannot give a different router.
#[test]
fn poke_fails_if_the_router_is_substituted() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    env.create_with_router(&consumer);
    let elsewhere = env.create_router(&other);

    let (age, val) = (env.next_age(), 42 * E18);
    assert_err(
        env.poke_with_router(&consumer, age, val, elsewhere),
        "WrongRouter",
    );
}

/// The mirror tracks every poke.
#[test]
fn poke_keeps_the_router_in_step() {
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

#[test]
fn offboard_fails_if_the_router_accounts_are_missing() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 12 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    let owner = env.factory_owner.insecure_clone();
    assert_err(
        env.offboard_with_router(&owner, &consumer, false, None),
        "RouterMissing",
    );
    assert!(!env.consumer_state(&consumer).offboarded, "nothing changed");
    assert_eq!(env.router_of(&router).val, val, "the router still holds it");
}

/// A consumer stays pokeable after the router moves on. The router ignores
/// its pulls, and its own state moves.
#[test]
fn set_consumer_leaves_the_old_consumer_pokeable() {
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
    env.poke_with_router(&consumer, age2, val2, router).unwrap();
    assert_eq!(env.consumer_state(&consumer).val, val2, "the poke landed");
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age), "the router is untouched");
}

/// Two consumers bound to one router take pokes side by side. The router
/// follows the one it points to, and the owner switches with `set_consumer`.
/// Neither consumer ever fails because of where the router points.
#[test]
fn two_consumers_poke_in_parallel_and_the_router_switches_on_repoint() {
    let mut env = Env::bootstrapped();
    let a = env.create_consumer("ETH/USD");
    let b = env.create_consumer("ETH/USD-v2");
    let router = env.create_with_router(&a);
    env.init_router(&b, router).unwrap();
    let owner = env.factory_owner.insecure_clone();

    let poke_both = |env: &mut Env, va: u128, vb: u128| -> ((u64, u128), (u64, u128)) {
        let age_a = env.next_age();
        env.poke_with_router(&a, age_a, va, router).unwrap();
        let age_b = env.next_age();
        env.poke_with_router(&b, age_b, vb, router).unwrap();
        assert_eq!(env.consumer_state(&a).val, va, "a took its poke");
        assert_eq!(env.consumer_state(&b).val, vb, "b took its poke");
        ((age_a, va), (age_b, vb))
    };

    // The router points to `a`: it follows `a`, and ignores `b`.
    let ((age_a, va), _) = poke_both(&mut env, 10 * E18, 20 * E18);
    assert_eq!(
        (env.router_of(&router).val, env.router_of(&router).age),
        (va, age_a)
    );

    // The switch: the router points to `b`. Both consumers still take pokes.
    env.set_consumer_as(&owner, router, b.address).unwrap();
    let (_, (age_b, vb)) = poke_both(&mut env, 11 * E18, 21 * E18);
    assert_eq!(
        (env.router_of(&router).val, env.router_of(&router).age),
        (vb, age_b)
    );

    // And back.
    env.set_consumer_as(&owner, router, a.address).unwrap();
    let ((age_a, va), _) = poke_both(&mut env, 12 * E18, 22 * E18);
    assert_eq!(
        (env.router_of(&router).val, env.router_of(&router).age),
        (va, age_a)
    );
}

#[test]
fn pull_emits_nothing_at_the_same_age() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    // A second pull reads the same consumer at the same age.
    let meta = env.pull(router, consumer.address).unwrap();
    assert!(
        events_of::<Pulled>(&meta).is_empty(),
        "a pull at an unchanged age must make no event"
    );
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age), "the value is still correct");

    // A new poke moves `age`, thus the event returns.
    let next = env.next_age();
    let meta = env
        .poke_with_router(&consumer, next, 43 * E18, router)
        .unwrap();
    assert_eq!(events_of::<Pulled>(&meta).len(), 1);
}

#[test]
fn pull_is_permissionless() {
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

    // Another consumer's account is ignored: the call succeeds, and the
    // router keeps its value.
    env.pull(router, other.address).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age));
}

#[test]
fn offboard_reaches_the_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_with_router(&consumer);
    let (age, val) = (env.next_age(), 12 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();
    assert_eq!(env.router_of(&router).val, val);

    let owner = env.factory_owner.insecure_clone();
    env.offboard_with_router(&owner, &consumer, false, Some(router))
        .unwrap();

    let r = env.router_of(&router);
    assert_eq!(r.val, 0, "the router shows the retirement");
    assert_eq!(r.age, age, "the replay guard stays");

    // The consumer returns to service, and the router follows again.
    env.offboard_with_router(&owner, &consumer, true, None)
        .unwrap();
    let fresh = env.next_age();
    env.poke_with_router(&consumer, fresh, 14 * E18, router)
        .unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (14 * E18, fresh));
}

#[test]
fn set_consumer_keeps_the_last_value() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH/USD-v2");
    let router = env.create_with_router(&consumer);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, consumer2.address)
        .unwrap();
    env.init_router(&consumer2, router).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age), "no gap across the switchover");
    assert_eq!(r.consumer, consumer2.address);

    // The new consumer is poked at a *lower* age than the old one held; an
    // unguarded push adopts it rather than wedging the router forever.
    env.poke_with_router(&consumer2, age - 1, 21 * E18, router)
        .unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (21 * E18, age - 1));

    // The old consumer is superseded. Its pokes still land, and the router
    // ignores them.
    let later = env.next_age();
    env.poke_with_router(&consumer, later, 22 * E18, router)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).val, 22 * E18);
    assert_eq!(env.router_of(&router).val, 21 * E18);
}

//------------------------------------------------------------------------------
// read_with_age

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
