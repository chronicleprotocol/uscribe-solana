//! Val Router Tests

use anchor_lang::ToAccountMetas;
use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::instruction::Instruction;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use uscribe_tests::*;

use uscribe_single_val_router::{Pulled, ValueAge};

//------------------------------------------------------------------------------
// create

/// A fresh router names no consumer. `init_consumer` points it.
#[test]
fn create() {
    let mut env = Env::bootstrapped();
    let router = env.create_router("ETH/USD");
    let r: uscribe_single_val_router::Router = env.fetch(&router);
    assert_eq!(r.wat, wat_of("ETH/USD"));
    assert_eq!(r.name, "ETH/USD");
    assert_eq!(r.decimals, 18);
    assert_eq!(r.creator, env.payer.pubkey());
    assert_eq!(r.consumer_program, Pubkey::default(), "unpointed");
    assert_eq!(r.consumer, Pubkey::default(), "unpointed");
    assert_eq!(r.age, 0);
}

/// A creator owns their address space. Two routers need only two nonces.
#[test]
fn create_gives_one_creator_many_routers() {
    let mut env = Env::bootstrapped();
    let a = env.create_router("ETH/USD");
    let b = env.create_router("ETH/USD");
    assert_ne!(a, b);
    assert_eq!(env.router_of(&a).wat, env.router_of(&b).wat);
}

/// A repeated nonce fails. It does not write over the account.
#[test]
fn create_fails_if_the_nonce_is_reused() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    env.create_router_as(&payer, "ETH/USD", 7).unwrap();
    assert!(env.create_router_as(&payer, "ETH/USD", 7).is_err());
}

/// No key can mint into another key's address space.
#[test]
fn create_fails_if_the_creator_does_not_sign() {
    let mut env = Env::bootstrapped();
    let victim = Keypair::new().pubkey();
    let outsider = env.outsider.insecure_clone();

    let mut ix = Instruction {
        program_id: uscribe_single_val_router::ID,
        accounts: uscribe_single_val_router::accounts::Create {
            factory: router_factory(),
            router: router_pda(&victim, 42),
            creator: victim,
            payer: outsider.pubkey(),
            system_program: system_program::ID,
        }
        .to_account_metas(None),
        data: uscribe_single_val_router::instruction::Create {
            name: "ETH/USD".to_string(),
            nonce: 42,
        }
        .data(),
    };
    // Remove the creator's signature.
    ix.accounts[2].is_signer = false;
    assert_err(env.send(ix, &[&outsider]), "AccountNotSigner");
}

#[test]
fn create_fails_if_the_name_is_empty() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    assert_err(env.create_router_as(&payer, "", 0), "BadName");
}

//------------------------------------------------------------------------------
// init_consumer

/// The first pointing needs no role. Thus a key with nothing but rent can
/// make a whole oracle: the router, the consumer, and this call.
#[test]
fn init_consumer_points_a_fresh_router() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let router = env.create_router("ETH/USD");
    let consumer = env.create_consumer_on(&payer, "ETH/USD", router);

    let meta = env
        .init_consumer_as(&payer, router, consumer.address)
        .unwrap();

    let r = env.router_of(&router);
    assert_eq!(r.consumer, consumer.address);
    assert_eq!(r.consumer_program, uscribe_single_val_consumer::ID);

    let ev = event_of::<uscribe_single_val_router::ConsumerInitialized>(&meta);
    assert_eq!((ev.wat, ev.consumer), (r.wat, consumer.address));
    assert_eq!(ev.router, router, "the event names the router");
}

/// The router's address is seeded on its creator, thus the creator is the
/// only key with a claim on where it first points.
#[test]
fn init_consumer_is_creator_gated() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let router = env.create_router("ETH/USD");
    let consumer = env.create_consumer_on(&payer, "ETH/USD", router);
    let outsider = env.outsider.insecure_clone();

    assert_err(
        env.init_consumer_as(&outsider, router, consumer.address),
        "NotCreator",
    );
    assert_eq!(env.router_of(&router).consumer, Pubkey::default());
}

/// One time only. After that a repoint is the owner's, through
/// `set_consumer`, which is what makes it a governed act.
#[test]
fn init_consumer_is_one_shot() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let router = env.create_router("ETH/USD");
    let a = env.create_consumer_on(&payer, "ETH/USD", router);
    let b = env.create_consumer_on(&payer, "ETH/USD-v2", router);

    env.init_consumer_as(&payer, router, a.address).unwrap();
    assert_err(
        env.init_consumer_as(&payer, router, b.address),
        "AlreadyPointed",
    );
    assert_eq!(env.router_of(&router).consumer, a.address);

    // The owner can still repoint it.
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, b.address).unwrap();
    assert_eq!(env.router_of(&router).consumer, b.address);
}

#[test]
fn init_consumer_rejects_an_account_the_consumer_program_does_not_own() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let router = env.create_router("ETH/USD");
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.init_consumer_as(&payer, router, outsider_key),
        "ConstraintOwner",
    );
}

//------------------------------------------------------------------------------
// set_consumer

#[test]
fn set_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let consumer2 = env.create_consumer("ETH2/USD");
    let router = consumer.router;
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
    let router = consumer.router;
    let outsider = env.outsider.insecure_clone();
    assert_err(
        env.set_consumer_as(&outsider, router, consumer2.address),
        "NotOwner",
    );
}

/// The router names a consumer it is not owned by, and the owner is refused
/// an account the consumer program does not own.
#[test]
fn set_consumer_rejects_an_account_the_consumer_program_does_not_own() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    let outsider_key = env.outsider.pubkey();
    assert_err(
        env.set_consumer_as(&owner, consumer.router, outsider_key),
        "ConstraintOwner",
    );
}

#[test]
fn set_consumer_emits_consumer_updated() {
    let mut env = Env::bootstrapped();
    let first = env.create_consumer("ETH/USD");
    let router = first.router;

    let next = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();

    let meta = env.set_consumer_as(&owner, router, next.address).unwrap();

    let ev = event_of::<uscribe_single_val_router::ConsumerUpdated>(&meta);
    assert_eq!(
        (ev.wat, ev.consumer, ev.consumer_program),
        (next.wat, next.address, uscribe_single_val_consumer::ID)
    );
    assert_eq!(ev.router, router, "the event names the router");
}

#[test]
fn set_consumer_emits_nothing_for_the_same_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();

    let meta = env
        .set_consumer_as(&owner, consumer.router, consumer.address)
        .unwrap();

    assert!(events_of::<uscribe_single_val_router::ConsumerUpdated>(&meta).is_empty());
    assert!(events_of::<Pulled>(&meta).is_empty());
    assert_eq!(env.router_of(&consumer.router).consumer, consumer.address);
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

#[test]
fn set_owner_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let outsider = env.outsider.insecure_clone();
    let ix = env.router_role_ix(
        uscribe_single_val_router::instruction::SetOwner {
            new_owner: outsider.pubkey(),
        }
        .data(),
        outsider.pubkey(),
    );
    assert_err(env.send(ix, &[&outsider]), "NotOwner");
    let f: uscribe_single_val_router::Factory = env.fetch(&router_factory());
    assert_eq!(f.owner, env.factory_owner.pubkey(), "nothing changed");
}

/// A write of the owner it already holds changes nothing, and makes no event.
#[test]
fn set_owner_emits_nothing_for_the_same_owner() {
    let mut env = Env::bootstrapped();
    let owner = env.factory_owner.insecure_clone();
    let ix = env.router_role_ix(
        uscribe_single_val_router::instruction::SetOwner {
            new_owner: owner.pubkey(),
        }
        .data(),
        owner.pubkey(),
    );
    let meta = env.send(ix, &[&owner]).unwrap();
    assert!(events_of::<uscribe_single_val_router::OwnerUpdated>(&meta).is_empty());
}

//------------------------------------------------------------------------------
// Refresh (the mirror)
/// Poking a consumer with a router writes the router in the same transaction, so the
/// mirror can never lag the consumer it mirrors.

#[test]
fn poke_pulls_into_the_router() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = consumer.router;
    let (age, val) = (env.next_age(), 42 * E18);

    let meta = env.poke_with_router(&consumer, age, val, router).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age));

    let ev: Pulled = event_of(&meta);
    assert_eq!(ev.wat, consumer.wat);
    assert_eq!(ev.router, router, "the event names the router");
    assert_eq!((ev.val, ev.age), (val, age));
}

/// An unpointed router copies nothing, however it is called. The default
/// pubkey is the system program's address, thus that account is the one a
/// caller would reach for.
#[test]
fn pull_is_a_no_op_while_the_router_is_unpointed() {
    let mut env = Env::bootstrapped();
    let router = env.create_router("ETH/USD");
    let consumer = env.create_consumer("BTC/USD");
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&consumer, age, val).unwrap();

    // Naming the real consumer does nothing: the router points at nothing.
    env.pull(router, consumer.address).unwrap();
    assert_eq!(env.router_of(&router).age, 0, "nothing was copied");

    // Nor does naming the system program, whose address is the default
    // pubkey the router holds.
    env.pull(router, Pubkey::default()).unwrap();
    assert_eq!(env.router_of(&router).age, 0, "nothing was copied");
}

/// Every consumer has a router, thus a poke must carry it. One without the
/// trailing accounts fails, and the router cannot fall behind unnoticed.
#[test]
fn poke_fails_if_the_router_is_missing() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let (age, val) = (env.next_age(), 42 * E18);

    assert_err(
        env.poke_with(
            &consumer,
            PokeArgs {
                omit_router: true,
                ..PokeArgs::new(age, val)
            },
        ),
        "RouterMissing",
    );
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
    let elsewhere = env.create_router("BTC/USD");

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
    let router = consumer.router;

    for val in [10 * E18, 11 * E18, 12 * E18] {
        let age = env.next_age();
        env.poke_with_router(&consumer, age, val, router).unwrap();
        let r = env.router_of(&router);
        assert_eq!((r.val, r.age), (val, age));
        assert_eq!(r.val, env.consumer_state(&consumer).val);
    }
}

/// A consumer stays pokeable after the router moves on. The router ignores
/// its pulls, and its own state moves.
#[test]
fn set_consumer_leaves_the_old_consumer_pokeable() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    let router = consumer.router;

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();
    let (age_o, val_o) = (env.next_age(), 30 * E18);
    env.poke(&other, age_o, val_o).unwrap();

    // Governance moves the router to the other consumer; `consumer` is still bound.
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, other.address).unwrap();
    let r = env.router_of(&router);
    assert_eq!(
        (r.val, r.age),
        (val_o, age_o),
        "the router took the other's value"
    );

    let (age2, val2) = (env.next_age(), 99 * E18);
    env.poke_with_router(&consumer, age2, val2, router).unwrap();
    assert_eq!(env.consumer_state(&consumer).val, val2, "the poke landed");
    let r = env.router_of(&router);
    assert_eq!(
        (r.val, r.age),
        (val_o, age_o),
        "the router ignores the old consumer"
    );
}

/// Two consumers bound to one router take pokes side by side. The router
/// follows the one it points to, and the owner switches with `set_consumer`.
/// Neither consumer ever fails because of where the router points.
#[test]
fn two_consumers_poke_in_parallel_and_the_router_switches_on_repoint() {
    let mut env = Env::bootstrapped();
    let a = env.create_consumer("ETH/USD");
    let router = a.router;
    let payer = env.payer.insecure_clone();
    let b = env.create_consumer_on(&payer, "ETH/USD-v2", router);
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
fn pull_emits_nothing_when_nothing_changes() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = consumer.router;
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    // A second pull reads the same consumer: same value, same age.
    let meta = env.pull(router, consumer.address).unwrap();
    assert!(
        events_of::<Pulled>(&meta).is_empty(),
        "a pull that changes nothing must make no event"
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
    let router = consumer.router;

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
fn set_consumer_pulls_the_new_consumer() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = consumer.router;
    // The successor shares the router, so both can be poked through it.
    let payer = env.payer.insecure_clone();
    let consumer2 = env.create_consumer_on(&payer, "ETH/USD-v2", router);

    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();
    // The successor is poked while the router still points elsewhere.
    let (age2, val2) = (env.next_age(), 21 * E18);
    env.poke_with_router(&consumer2, age2, val2, router)
        .unwrap();
    assert_eq!(env.router_of(&router).val, val, "not yet");

    let owner = env.factory_owner.insecure_clone();
    let meta = env
        .set_consumer_as(&owner, router, consumer2.address)
        .unwrap();
    let r = env.router_of(&router);
    assert_eq!(r.consumer, consumer2.address);
    assert_eq!((r.val, r.age), (val2, age2), "the router follows at once");
    let ev: Pulled = event_of(&meta);
    assert_eq!((ev.val, ev.age), (val2, age2));

    // The old consumer is superseded. Its pokes still land, and the router
    // ignores them.
    let later = env.next_age();
    env.poke_with_router(&consumer, later, 22 * E18, router)
        .unwrap();
    assert_eq!(env.consumer_state(&consumer).val, 22 * E18);
    assert_eq!(env.router_of(&router).val, val2);
}

/// A repoint to a consumer with no value leaves the router with none. The
/// mirror is honest, and a reader sees `NoValue` rather than a stale price.
#[test]
fn set_consumer_to_an_unpoked_consumer_shows_no_value() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = consumer.router;
    let (age, val) = (env.next_age(), 20 * E18);
    env.poke_with_router(&consumer, age, val, router).unwrap();

    let fresh = env.create_consumer("ETH/USD-v2");
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, fresh.address).unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (0, 0));
}

//------------------------------------------------------------------------------
// read_with_age

#[test]
fn read() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = consumer.router;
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
    let router = env.create_router("ETH/USD");

    // Minted but never pointed.
    let ix = env.router_read_ix(router);
    assert_err(env.send(ix, &[]), "NoValue");

    // A consumer on this router is poked, but the router still points at
    // nothing, so there is still nothing to serve.
    let payer = env.payer.insecure_clone();
    let consumer = env.create_consumer_on(&payer, "ETH/USD", router);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&consumer, age, val).unwrap();
    let ix = env.router_read_ix(router);
    assert_err(env.send(ix, &[]), "NoValue");

    // Pointed and poked through, and it serves.
    let owner = env.factory_owner.insecure_clone();
    env.set_consumer_as(&owner, router, consumer.address)
        .unwrap();
    let age = env.next_age();
    env.poke_with_router(&consumer, age, val, router).unwrap();
    let ix = env.router_read_ix(router);
    env.send(ix, &[]).unwrap();
}

//------------------------------------------------------------------------------
// What a router may point to

/// A router must follow the consumer it points to. A consumer bound to
/// another router never pulls into this one, thus a repoint to it must be
/// refused, or the mirror silently freezes at one snapshot.
#[test]
#[ignore = "review finding: set_consumer accepts a consumer bound to another router"]
fn set_consumer_refuses_a_consumer_bound_to_another_router() {
    let mut env = Env::bootstrapped();
    let a = env.create_consumer("ETH/USD");
    let b = env.create_consumer("ETH/USD"); // bound to its own router
    let owner = env.factory_owner.insecure_clone();
    assert!(env.set_consumer_as(&owner, a.router, b.address).is_err());
}

/// An account too short for the val/age prefix is refused, whichever
/// program owns it. The router factory is 41 bytes.
#[test]
fn set_consumer_rejects_an_account_without_the_prefix() {
    let mut env = Env::bootstrapped();
    let a = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    let ix = Instruction {
        program_id: uscribe_single_val_router::ID,
        accounts: uscribe_single_val_router::accounts::SetConsumer {
            factory: router_factory(),
            router: a.router,
            consumer_program: uscribe_single_val_router::ID,
            consumer: router_factory(),
            authority: owner.pubkey(),
        }
        .to_account_metas(None),
        data: uscribe_single_val_router::instruction::SetConsumer {}.data(),
    };
    assert_err(env.send(ix, &[&owner]), "NotSingleValConsumer");
    assert_eq!(env.router_of(&a.router).consumer, a.address, "unchanged");
}

/// An account the consumer program owns that is not a consumer must be
/// refused. The consumer factory is long enough to pass a length check, and
/// its bytes would read as a price.
#[test]
#[ignore = "review finding: set_consumer checks owner and length only, not the prefix"]
fn set_consumer_refuses_an_account_that_is_not_a_consumer() {
    let mut env = Env::bootstrapped();
    let a = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();
    assert!(env
        .set_consumer_as(&owner, a.router, val_factory())
        .is_err());
}

//------------------------------------------------------------------------------
// Names and events

#[test]
fn create_accepts_a_name_of_maximum_length() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let name = "n".repeat(uscribe_single_val_router::MAX_LEN_NAME);
    env.create_router_as(&payer, &name, 9_001).unwrap();
}

#[test]
fn create_fails_if_the_name_is_too_long() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let name = "n".repeat(uscribe_single_val_router::MAX_LEN_NAME + 1);
    assert_err(env.create_router_as(&payer, &name, 9_002), "BadName");
}

#[test]
fn create_emits_created() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let meta = env.create_router_as(&payer, "ETH/USD", 4_242).unwrap();
    let ev: uscribe_single_val_router::Created = event_of(&meta);
    assert_eq!(ev.wat, wat_of("ETH/USD"));
    assert_eq!(ev.name, "ETH/USD");
    assert_eq!((ev.creator, ev.nonce), (payer.pubkey(), 4_242));
    assert_eq!(ev.router, router_pda(&payer.pubkey(), 4_242));
}

#[test]
fn set_owner_emits_owner_updated() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    let old = env.factory_owner.insecure_clone();
    let ix = env.router_role_ix(
        uscribe_single_val_router::instruction::SetOwner {
            new_owner: next.pubkey(),
        }
        .data(),
        old.pubkey(),
    );
    let meta = env.send(ix, &[&old]).unwrap();
    let ev: uscribe_single_val_router::OwnerUpdated = event_of(&meta);
    assert_eq!((ev.old_owner, ev.new_owner), (old.pubkey(), next.pubkey()));
}

//------------------------------------------------------------------------------
// init_consumer mirrors

/// A consumer can be poked before its router points at it: the pull is a
/// no-op then. The first pointing copies the value it already holds, thus a
/// reader never waits for the next poke.
#[test]
fn init_consumer_mirrors_a_poked_consumer() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let router = env.create_router("ETH/USD");
    let consumer = env.create_consumer_on(&payer, "ETH/USD", router);
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke(&consumer, age, val).unwrap();
    assert_eq!(env.router_of(&router).age, 0, "not pointed yet");

    let meta = env
        .init_consumer_as(&payer, router, consumer.address)
        .unwrap();
    let r = env.router_of(&router);
    assert_eq!((r.val, r.age), (val, age));
    let ev: Pulled = event_of(&meta);
    assert_eq!((ev.val, ev.age), (val, age));
}

/// The first pointing refuses an account too short for the prefix, as a
/// repoint does. The router factory is 41 bytes.
#[test]
fn init_consumer_rejects_an_account_without_the_prefix() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let router = env.create_router("ETH/USD");
    let ix = Instruction {
        program_id: uscribe_single_val_router::ID,
        accounts: uscribe_single_val_router::accounts::InitConsumer {
            router,
            consumer_program: uscribe_single_val_router::ID,
            consumer: router_factory(),
            creator: payer.pubkey(),
        }
        .to_account_metas(None),
        data: uscribe_single_val_router::instruction::InitConsumer {}.data(),
    };
    assert_err(env.send(ix, &[&payer]), "NotSingleValConsumer");
    assert_eq!(
        env.router_of(&router).consumer,
        Pubkey::default(),
        "still unpointed"
    );
}
