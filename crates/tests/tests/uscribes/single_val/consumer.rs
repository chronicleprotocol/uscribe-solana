//! Val consumer Tests

use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;

use uscribe_single_val_consumer::{Created, Offboarded, Poked, ValueAge};
use verifier::PokeFinalized;

//------------------------------------------------------------------------------
// create

#[test]
fn create() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let s = env.consumer_state(&consumer);
    assert_eq!(s.wat, consumer.wat);
    assert_eq!(s.name, "ETH/USD");
    assert_eq!(s.decimals, 18);
    assert!(!s.offboarded);
    assert_eq!(s.proof_uri, "");
    assert_eq!(s.val, 0);
    assert_eq!(s.age, 0);
    assert_eq!(s.verifier_program, verifier::ID);
    assert_eq!(s.verifier_config, verifier_config());
    assert_eq!((s.creator, s.nonce), (consumer.creator, consumer.nonce));
}

#[test]
fn create_emits_created() {
    let mut env = Env::bootstrapped();
    let anyone = env.outsider.insecure_clone();
    let wat = wat_of("ETH/USD");
    let meta = env.create_consumer_as(&anyone, "ETH/USD", 0).unwrap();
    let ev: Created = event_of(&meta);
    assert_eq!(ev.wat, wat);
    assert_eq!(ev.name, "ETH/USD");
    assert_eq!((ev.creator, ev.nonce), (anyone.pubkey(), 0));
}

/// A consumer lives in its creator's address space. Thus two creators can
/// use the same nonce.
#[test]
fn create_gives_each_creator_its_own_space() {
    let mut env = Env::bootstrapped();
    let outsider = env.outsider.insecure_clone();
    let payer = env.payer.insecure_clone();

    env.create_consumer_as(&payer, "ETH/USD", 0).unwrap();
    env.create_consumer_as(&outsider, "ETH/USD", 0).unwrap();

    assert_ne!(
        consumer_pda(&payer.pubkey(), 0),
        consumer_pda(&outsider.pubkey(), 0)
    );
}

/// No key can mint into another key's address space.
#[test]
fn create_fails_if_the_creator_does_not_sign() {
    let mut env = Env::bootstrapped();
    let victim = Keypair::new().pubkey();
    let outsider = env.outsider.insecure_clone();

    let mut ix = Instruction {
        program_id: uscribe_single_val_consumer::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_single_val_consumer::accounts::Create {
                factory: val_factory(),
                child: consumer_pda(&victim, 42),
                creator: victim,
                payer: outsider.pubkey(),
                system_program: solana_sdk_ids::system_program::ID,
            },
            None,
        ),
        data: uscribe_single_val_consumer::instruction::Create {
            name: "ETH/USD".into(),
            nonce: 42,
        }
        .data(),
    };
    // Remove the creator's signature. The runtime refuses it, not a
    // constraint.
    ix.accounts[2].is_signer = false;
    assert_err(env.send(ix, &[&outsider]), "AccountNotSigner");
}

/// A repeated nonce fails. It does not write over the account.
#[test]
fn create_fails_if_the_nonce_is_reused() {
    let mut env = Env::bootstrapped();
    let anyone = env.outsider.insecure_clone();
    env.create_consumer_as(&anyone, "ETH/USD", 3).unwrap();
    assert!(env.create_consumer_as(&anyone, "BTC/USD", 3).is_err());
}

#[test]
fn create_fails_if_the_name_is_empty() {
    let mut env = Env::bootstrapped();
    let anyone = env.outsider.insecure_clone();
    assert_err(env.create_consumer_as(&anyone, "", 0), "BadName");
}

#[test]
fn create_fails_if_the_name_is_too_long() {
    let mut env = Env::bootstrapped();
    let anyone = env.outsider.insecure_clone();
    let name = "X".repeat(129); // MAX_LEN_NAME is 128
    assert_err(env.create_consumer_as(&anyone, &name, 0), "BadName");
}

//------------------------------------------------------------------------------
// poke

#[test]
fn poke() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let (age, val) = (env.next_age(), 3000 * E18);
    let meta = env
        .poke_with(
            &consumer,
            PokeArgs {
                proof_uri: Some("ipfs://proof-1".into()),
                ..PokeArgs::new(age, val)
            },
        )
        .unwrap();

    let s = env.consumer_state(&consumer);
    assert_eq!(s.val, val);
    assert_eq!(s.age, age);
    assert_eq!(s.proof_uri, "ipfs://proof-1");

    let poked: Poked = event_of(&meta);
    assert_eq!(poked.wat, consumer.wat);
    assert_eq!(poked.age, age);
    assert_eq!(poked.proof_uri, "ipfs://proof-1");

    let upoked: PokeFinalized = event_of(&meta);
    assert_eq!(upoked.consumer_program, uscribe_single_val_consumer::ID);
    assert_eq!(upoked.consumer, consumer.address);
    assert_eq!(upoked.proof_uri, "ipfs://proof-1");
}

#[test]
fn poke_fails_if_the_age_does_not_move_forward() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    env.poke(&consumer, age, E18).unwrap();
    assert_err(env.poke(&consumer, age, 2 * E18), "StaleMessage");
    assert_err(env.poke(&consumer, age - 1, 2 * E18), "StaleMessage");
}

#[test]
fn poke_fails_if_the_wat_is_for_another_consumer() {
    let mut env = Env::bootstrapped();
    let eth = env.create_consumer("ETH/USD");
    let btc = env.create_consumer("BTC/USD");
    // Validly signed for ETH's wat, but aimed at the BTC store.
    let age = env.next_age();
    let args = PokeArgs {
        consumer: Some(btc.address),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&eth, args), "WrongWat");
}

#[test]
fn poke_fails_if_the_payload_length_is_wrong() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let args = PokeArgs {
        payload: Some(vec![0u8; 63]),
        ..Default::default()
    };
    assert_err(env.poke_with(&consumer, args), "BadPayload");
}

#[test]
fn poke_fails_if_the_age_padding_is_not_zero() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let mut payload = encode_poke_data(age, E18);
    payload[0] = 1;
    let args = PokeArgs {
        payload: Some(payload),
        ..Default::default()
    };
    assert_err(env.poke_with(&consumer, args), "BadPayload");
}

#[test]
fn poke_fails_if_the_val_padding_is_not_zero() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let mut payload = encode_poke_data(age, E18);
    payload[33] = 1;
    let args = PokeArgs {
        payload: Some(payload),
        ..Default::default()
    };
    assert_err(env.poke_with(&consumer, args), "BadPayload");
}

#[test]
fn poke_fails_if_the_proof_uri_is_too_long() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let uri = format!("ipfs://{}", "x".repeat(256)); // MAX_LEN_PROOF_URI is 256
    let args = PokeArgs {
        proof_uri: Some(uri),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "ProofUriTooLong");
}

#[test]
fn poke_fails_if_the_signature_count_is_below_bar() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let args = PokeArgs {
        sigs: Some(vec![]),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "BarNotReached");
}

#[test]
fn poke_fails_if_a_signature_is_invalid() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    // Signed for a *different* proof URI than the poked one.
    let payload = encode_poke_data(age, E18);
    let digest = digest_of(&consumer.wat, &payload, "ipfs://signed");
    let sigs = vec![env.validators[0].sign(&digest)];
    let args = PokeArgs {
        proof_uri: Some("ipfs://other".into()),
        sigs: Some(sigs),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "UnknownValidator");
}

#[test]
fn poke_fails_if_the_caller_is_not_the_verifier() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let ix = Instruction {
        program_id: uscribe_single_val_consumer::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_single_val_consumer::accounts::Poke {
                poke_authority: env.outsider.pubkey(),
                consumer: consumer.address,
            },
            None,
        ),
        data: uscribe_single_val_consumer::instruction::Poke {
            args: consumer_interface::PokeArgs {
                wat: consumer.wat,
                payload: encode_poke_data(age, E18),
                proof_uri: "ipfs://direct".into(),
            },
        }
        .data(),
    };
    let outsider = env.outsider.insecure_clone();
    assert_err(env.send(ix, &[&outsider]), "NotVerifier");
}

//------------------------------------------------------------------------------
// offboard / onboard

#[test]
fn offboard() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("BTC/USD");
    let age = env.next_age();
    env.poke(&consumer, age, 60_000 * E18).unwrap();

    let owner = env.factory_owner.insecure_clone();
    let meta = env.offboard_as(&owner, &consumer, false).unwrap();

    let s = env.consumer_state(&consumer);
    assert!(s.offboarded);
    assert_eq!(s.val, 0);
    assert_eq!(s.proof_uri, "");
    // The replay guard survives retirement.
    assert_eq!(s.age, age);

    let ev: Offboarded = event_of(&meta);
    assert_eq!(ev.consumer, consumer.address);

    let age = env.next_age();
    assert_err(env.poke(&consumer, age, E18), "ConsumerOffboarded");
}

#[test]
fn onboard() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("BTC/USD");
    let owner = env.factory_owner.insecure_clone();
    env.offboard_as(&owner, &consumer, false).unwrap();
    env.offboard_as(&owner, &consumer, true).unwrap();
    assert!(!env.consumer_state(&consumer).offboarded);

    let (age, val) = (env.next_age(), 61_000 * E18);
    env.poke(&consumer, age, val).unwrap();
    assert_eq!(env.consumer_state(&consumer).val, val);
}

#[test]
fn onboard_emits_onboarded() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("BTC/USD");
    let owner = env.factory_owner.insecure_clone();
    env.offboard_as(&owner, &consumer, false).unwrap();

    let meta = env.offboard_as(&owner, &consumer, true).unwrap();

    let ev = event_of::<uscribe_single_val_consumer::Onboarded>(&meta);
    assert_eq!((ev.wat, ev.consumer), (consumer.wat, consumer.address));
}

/// A retirement must not open the replay window again. A message signed
/// while the consumer was in service is still too old after it returns.
#[test]
fn onboard_keeps_the_replay_guard() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("BTC/USD");
    let age = env.next_age();
    env.poke(&consumer, age, 60_000 * E18).unwrap();

    let owner = env.factory_owner.insecure_clone();
    env.offboard_as(&owner, &consumer, false).unwrap();
    env.offboard_as(&owner, &consumer, true).unwrap();

    assert_err(env.poke(&consumer, age, E18), "StaleMessage");
    let fresh = env.next_age();
    env.poke(&consumer, fresh, 61_000 * E18).unwrap();
    assert_eq!(env.consumer_state(&consumer).val, 61_000 * E18);
}

/// Only the owner can retire a consumer.
#[test]
fn offboard_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("BTC/USD");
    let outsider = env.outsider.insecure_clone();
    assert_err(env.offboard_as(&outsider, &consumer, false), "NotOwner");
    assert_err(env.offboard_as(&outsider, &consumer, true), "NotOwner");
}

/// Anyone can mint a consumer. It holds no value until the validators sign
/// for its `wat`. Thus a mint gives no power to publish a price.
#[test]
fn create_is_permissionless() {
    let mut env = Env::bootstrapped();
    let stranger = env.outsider.insecure_clone();
    env.create_consumer_as(&stranger, "ETH/USD", 0).unwrap();

    let store: uscribe_single_val_consumer::Consumer =
        env.fetch(&consumer_pda(&stranger.pubkey(), 0));
    assert_eq!(store.val, 0, "a fresh consumer holds nothing");
    assert_eq!(store.age, 0);
    assert!(!store.offboarded);
}

#[test]
fn init_router_emits_router_initialized() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer);

    let meta = env.init_router(&consumer, router).unwrap();

    let ev = event_of::<uscribe_single_val_consumer::RouterInitialized>(&meta);
    assert_eq!(
        (ev.wat, ev.consumer, ev.router),
        (consumer.wat, consumer.address, router)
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
        let ix = env.val_role_ix(
            uscribe_single_val_consumer::instruction::SetOwner {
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
    let f: uscribe_single_val_consumer::Factory = env.fetch(&val_factory());
    assert_eq!(f.owner, old.pubkey());
}

#[test]
fn set_owner_is_owner_gated() {
    let mut env = Env::bootstrapped();
    let next = Keypair::new();
    env.svm.airdrop(&next.pubkey(), 1_000_000_000).unwrap();
    let old = env.factory_owner.insecure_clone();

    let set_owner = |env: &mut Env, to: &Keypair, as_: &Keypair| {
        let ix = env.val_role_ix(
            uscribe_single_val_consumer::instruction::SetOwner {
                new_owner: to.pubkey(),
            }
            .data(),
            as_.pubkey(),
        );
        env.send(ix, &[as_])
    };

    // A non-owner cannot take the role; the owner can hand it over.
    assert_err(set_owner(&mut env, &next, &next), "NotOwner");
    set_owner(&mut env, &next, &old).unwrap();
    assert_err(set_owner(&mut env, &old, &old), "NotOwner");
}

//------------------------------------------------------------------------------
// Readers

#[test]
fn read_with_age() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let (age, val) = (env.next_age(), 3210 * E18);
    env.poke(&consumer, age, val).unwrap();

    let ix = env.read_ix(
        consumer.address,
        uscribe_single_val_consumer::instruction::ReadWithAge {}.data(),
    );
    let meta = env.send(ix, &[]).unwrap();
    assert_eq!(meta.return_data.program_id, uscribe_single_val_consumer::ID);
    let va = ValueAge::deserialize(&mut meta.return_data.data.as_slice()).unwrap();
    assert_eq!(va.val, val);
    assert_eq!(va.age, age);
}

#[test]
fn read_with_age_fails_if_there_is_no_value() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("FRESH/USD");
    let ix = env.read_ix(
        consumer.address,
        uscribe_single_val_consumer::instruction::ReadWithAge {}.data(),
    );
    assert_err(env.send(ix, &[]), "NoValue");
}

#[test]
fn wat() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let ix = env.read_ix(
        consumer.address,
        uscribe_single_val_consumer::instruction::Wat {}.data(),
    );
    let meta = env.send(ix, &[]).unwrap();
    assert_eq!(meta.return_data.data, consumer.wat);
}

#[test]
fn name() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let ix = env.read_ix(
        consumer.address,
        uscribe_single_val_consumer::instruction::Name {}.data(),
    );
    let meta = env.send(ix, &[]).unwrap();
    let name = String::deserialize(&mut meta.return_data.data.as_slice()).unwrap();
    assert_eq!(name, "ETH/USD");
}

#[test]
fn poke_fails_if_the_payload_and_uri_are_resplit() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let payload = encode_poke_data(age, E18);
    let proof_uri = "ipfs://proof";

    // Sign the honest message, then move the URI's bytes into the payload.
    let digest = digest_of(&consumer.wat, &payload, proof_uri);
    let sigs = vec![env.validators[0].sign(&digest)];
    let mut shifted = payload.clone();
    shifted.extend_from_slice(proof_uri.as_bytes());
    assert_ne!(
        digest,
        digest_of(&consumer.wat, &shifted, ""),
        "the digest must bind the payload/proofURI boundary"
    );

    // The signatures are over the honest digest, so against the re-split one
    // they recover to something that is not a registered validator.
    let args = PokeArgs {
        payload: Some(shifted),
        proof_uri: Some(String::new()),
        sigs: Some(sigs),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "UnknownValidator");
}

#[test]
fn poke_accepts_a_proof_uri_of_maximum_length() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let uri = "i".repeat(128); // MAX_LEN_PROOF_URI
    let args = PokeArgs {
        proof_uri: Some(uri.clone()),
        ..PokeArgs::new(age, E18)
    };
    env.poke_with(&consumer, args).unwrap();
    assert_eq!(
        env.fetch::<uscribe_single_val_consumer::Consumer>(&consumer.address)
            .proof_uri,
        uri
    );
}

#[test]
fn create_accepts_a_name_of_maximum_length() {
    let mut env = Env::bootstrapped();
    let anyone = env.outsider.insecure_clone();
    let name = "N".repeat(128); // MAX_LEN_NAME
    env.create_consumer_as(&anyone, &name, 0).unwrap();
    let store: uscribe_single_val_consumer::Consumer =
        env.fetch(&consumer_pda(&anyone.pubkey(), 0));
    assert_eq!(store.name, name);
    assert_eq!(store.wat, wat_of(&name));
}

//------------------------------------------------------------------------------
// init_router

/// Not even the factory owner may bind: the consumer's address is seeded on its
/// creator, so the creator is the only key with a claim on where it points.
#[test]
fn init_router_is_creator_gated() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let router = env.create_router(&consumer);
    let owner = env.factory_owner.insecure_clone();
    assert_err(env.init_router_as(&owner, &consumer, router), "NotCreator");
    env.init_router(&consumer, router).unwrap();
}

/// `init_router` works one time only. Thus no key can move a live
/// consumer's router without notice.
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

/// A consumer can set a router that does not point to it yet. Thus a new
/// consumer is ready before the owner moves the router.
#[test]
fn init_router_accepts_a_router_that_points_elsewhere() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let other = env.create_consumer("BTC/USD");
    let router = env.create_router(&consumer); // points at `consumer`
    env.init_router(&other, router).unwrap();
    assert_eq!(env.consumer_state(&other).router, router);
}

/// The account must belong to the router program.
#[test]
fn init_router_fails_if_the_account_is_not_the_routers() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    assert_err(env.init_router(&consumer, val_factory()), "NotRouter");
}

/// Only the creator can call `init_router`. It cannot be open: anyone can
/// mint a router that passes its checks. A different router would starve the
/// correct one. It would also stop every poke, because a poke must carry the
/// router that is set.
#[test]
fn init_router_is_not_open_to_a_front_runner() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let good = env.create_router(&consumer);

    // The attacker mints a router that points to the same consumer. Anyone
    // can do this, and it passes each check in `init_router`.
    let outsider = env.outsider.insecure_clone();
    env.create_router_as(
        &outsider,
        "TOTALLY/DIFFERENT",
        uscribe_single_val_consumer::ID,
        consumer.address,
        0,
    )
    .unwrap();
    let evil = router_pda(&outsider.pubkey(), 0);

    // The gate is what stops them.
    assert_err(env.init_router_as(&outsider, &consumer, evil), "NotCreator");
    assert_eq!(env.consumer_state(&consumer).router, Pubkey::default());

    // The creator sets the correct router, and the consumer works.
    env.init_router(&consumer, good).unwrap();
    // No key can move it after that.
    assert_err(env.init_router(&consumer, evil), "AlreadyBound");
    let (age, val) = (env.next_age(), 42 * E18);
    env.poke_with_router(&consumer, age, val, good).unwrap();
    assert_eq!(env.router_of(&good).age, age);
    assert_eq!(
        env.router_of(&evil).age,
        0,
        "the attacker's router stays inert"
    );
}

//------------------------------------------------------------------------------
// The poke authority

/// The verifier pokes any program the relayer names, and a signer flag passes
/// on through CPI. A program in the middle can therefore poke the real
/// consumer with the authority it was handed, and a payload of its own. The
/// authority is the PDA of the message digest, thus the consumer derives a
/// different key from the forged arguments and refuses.
#[test]
fn poke_fails_if_a_forwarder_rewrites_the_payload() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let forwarder = env.install_program("poke_forwarder");

    // An honest poke first, so the consumer holds a value to protect.
    let age = env.next_age();
    env.poke(&consumer, age, E18).unwrap();

    // A relayer with real signatures over a real message finalizes into the
    // forwarder, and hands it the real consumer as extra accounts.
    let age = env.next_age();
    let payload = encode_poke_data(age, 2 * E18);
    let proof_uri = "ipfs://proof".to_string();
    let digest = digest_of(&consumer.wat, &payload, &proof_uri);
    env.poke_open(consumer.wat, digest).unwrap();
    env.poke_accumulate(consumer.wat, vec![env.validators[0].sign(&digest)])
        .unwrap();
    let mut accounts = anchor_lang::ToAccountMetas::to_account_metas(
        &verifier::accounts::PokeFinalize {
            config: verifier_config(),
            scratch: poke_scratch_pda(&env.payer.pubkey(), &consumer.wat),
            payer: env.payer.pubkey(),
            poke_authority: poke_authority_pda(&consumer.wat, &payload, &proof_uri),
            consumer_program: forwarder,
            consumer: consumer.address,
        },
        None,
    );
    accounts.push(AccountMeta::new_readonly(
        uscribe_single_val_consumer::ID,
        false,
    ));
    accounts.push(AccountMeta::new(consumer.address, false));
    let ix = Instruction {
        program_id: verifier::ID,
        accounts,
        data: anchor_lang::InstructionData::data(&verifier::instruction::PokeFinalize {
            wat: consumer.wat,
            payload,
            proof_uri,
        }),
    };
    assert_err(env.send(ix, &[]), "NotVerifier");

    // The forged val never landed.
    let s: uscribe_single_val_consumer::Consumer = env.fetch(&consumer.address);
    assert_eq!(s.val, E18);
    assert_ne!(s.val, poke_forwarder::FORGED_VAL);
}
