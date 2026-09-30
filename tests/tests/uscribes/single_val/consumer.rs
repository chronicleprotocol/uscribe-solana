//! Val consumer Tests

use anchor_lang::{AnchorDeserialize, InstructionData};
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use uscribe_tests::*;

use uscribe_single_val_consumer::{Created, Poked, ValueAge};
use verifier::PokeFinalized;

//----------------------------------------------------------------------------
// create

#[test]
fn create() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let s = env.consumer_state(&consumer);
    assert_eq!(s.wat, consumer.wat);
    assert_eq!(s.name, "ETH/USD");
    assert_eq!(s.decimals, 18);
    assert_eq!(s.proof_uri, "");
    assert_eq!(s.val, 0);
    assert_eq!(s.age, 0);
    assert_eq!(s.verifier_program, verifier::ID);
    assert_eq!(s.verifier_config, verifier_config());
    assert_eq!(s.router_program, uscribe_single_val_router::ID);
    assert_eq!(s.router, consumer.router);
    assert_ne!(s.router, Pubkey::default());
    assert_eq!((s.creator, s.nonce), (consumer.creator, consumer.nonce));
}

#[test]
fn create_emits_created() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let anyone = env.outsider.insecure_clone();
    let wat = wat_of("ETH/USD");
    let meta = env
        .create_consumer_as(&anyone, "ETH/USD", 0, aux_router)
        .unwrap();
    let ev: Created = event_of(&meta);
    assert_eq!(ev.wat, wat);
    assert_eq!(ev.name, "ETH/USD");
    assert_eq!(ev.consumer, consumer_pda(&anyone.pubkey(), 0));
    assert_eq!(ev.router, aux_router);
    assert_eq!((ev.creator, ev.nonce), (anyone.pubkey(), 0));

    let s: uscribe_single_val_consumer::Consumer = env.fetch(&ev.consumer);
    assert_eq!((s.val, s.age), (0, 0), "a fresh consumer holds nothing");
}

#[test]
fn create_gives_each_creator_its_own_space() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let outsider = env.outsider.insecure_clone();
    let payer = env.payer.insecure_clone();

    env.create_consumer_as(&payer, "ETH/USD", 0, aux_router)
        .unwrap();
    env.create_consumer_as(&outsider, "ETH/USD", 0, aux_router)
        .unwrap();

    assert_ne!(
        consumer_pda(&payer.pubkey(), 0),
        consumer_pda(&outsider.pubkey(), 0)
    );
}

#[test]
fn create_fails_if_the_creator_does_not_sign() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let victim = Keypair::new().pubkey();
    let outsider = env.outsider.insecure_clone();

    let mut ix = Instruction {
        program_id: uscribe_single_val_consumer::ID,
        accounts: anchor_lang::ToAccountMetas::to_account_metas(
            &uscribe_single_val_consumer::accounts::Create {
                factory: val_factory(),
                child: consumer_pda(&victim, 42),
                creator: victim,
                router: aux_router,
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
    // Remove the creator's signature.
    ix.accounts[2].is_signer = false;
    assert_err(env.send(ix, &[&outsider]), "AccountNotSigner");
}

#[test]
fn create_fails_if_the_nonce_is_reused() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let anyone = env.outsider.insecure_clone();
    env.create_consumer_as(&anyone, "ETH/USD", 3, aux_router)
        .unwrap();
    assert_err(
        env.create_consumer_as(&anyone, "BTC/USD", 3, aux_router),
        "already in use",
    );
}

#[test]
fn create_fails_if_the_name_is_too_long() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let anyone = env.outsider.insecure_clone();
    let name = "X".repeat(uscribe_single_val_consumer::MAX_LEN_NAME + 1);
    assert_err(
        env.create_consumer_as(&anyone, &name, 0, aux_router),
        "BadName",
    );
}

//----------------------------------------------------------------------------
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
    assert_eq!(
        poked.consumer, consumer.address,
        "the event names the account"
    );
    assert_eq!(poked.wat, consumer.wat);
    assert_eq!((poked.val, poked.age), (val, age));
    assert_eq!(poked.proof_uri, "ipfs://proof-1");

    let upoked: PokeFinalized = event_of(&meta);
    assert_eq!(upoked.payer, env.payer.pubkey());
    assert_eq!(upoked.wat, consumer.wat);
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
fn poke_fails_if_the_age_is_zero() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    assert_err(env.poke(&consumer, 0, E18), "StaleMessage");
    assert_eq!(env.consumer_state(&consumer).age, 0);
    assert_eq!(env.router_of(&consumer.router).age, 0);
}

#[test]
fn poke_lands_on_any_consumer_with_the_wat() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let outsider = env.outsider.insecure_clone();
    let a = env.create_consumer("ETH/USD");
    let router_b = env.create_router("ETH/USD");
    let b = env.create_consumer_on(&outsider, "ETH/USD", router_b);
    env.init_consumer_as(&payer, router_b, b.address).unwrap();
    assert_ne!(a.address, b.address);

    // One signed message. Cross-consumer replay is by design: the wat is
    // the name, not the account.
    let (age, val) = (env.next_age(), 7 * E18);
    let payload = encode_poke_data(age, val);
    let digest = digest_of(&a.wat, &payload, "ipfs://proof");
    let sigs = vec![env.validators[0].sign(&digest)];
    for c in [&a, &b] {
        let args = PokeArgs {
            sigs: Some(sigs.clone()),
            ..PokeArgs::new(age, val)
        };
        env.poke_with(c, args).unwrap();
        let s = env.consumer_state(c);
        assert_eq!((s.val, s.age), (val, age));
        let r = env.router_of(&c.router);
        assert_eq!((r.val, r.age), (val, age));
    }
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
fn poke_fails_if_the_proof_uri_is_too_long() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let uri = "x".repeat(uscribe_single_val_consumer::MAX_LEN_PROOF_URI + 1);
    let args = PokeArgs {
        proof_uri: Some(uri),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "ProofUriTooLong");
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

    // Against the re-split digest the signatures recover to a stranger.
    let args = PokeArgs {
        payload: Some(shifted),
        proof_uri: Some(String::new()),
        sigs: Some(sigs),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "UnknownValidator");
}

//----------------------------------------------------------------------------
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

//----------------------------------------------------------------------------
// Router binding

#[test]
fn create_fails_if_the_router_is_not_the_router_programs() {
    let mut env = Env::bootstrapped();
    let anyone = env.outsider.insecure_clone();
    assert_err(
        env.create_consumer_as(&anyone, "ETH/USD", 0, val_factory()),
        "ConstraintOwner",
    );
}

#[test]
fn create_lets_two_consumers_share_a_router() {
    let mut env = Env::bootstrapped();
    let payer = env.payer.insecure_clone();
    let a = env.create_consumer("ETH/USD");
    let b = env.create_consumer_on(&payer, "ETH/USD-v2", a.router);
    assert_eq!(env.consumer_state(&b).router, a.router);
    assert_eq!(env.consumer_state(&a).router, a.router);
}

//----------------------------------------------------------------------------
// Poke authority

/// The poke authority is the PDA of the digest, so a forwarder that rewrites
/// the payload derives a different key.
#[test]
fn poke_fails_if_a_forwarder_rewrites_the_payload() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let forwarder = env.install_program("poke_forwarder");

    // An honest poke first, so the consumer holds a value to protect.
    let age = env.next_age();
    env.poke(&consumer, age, E18).unwrap();

    // Finalize into the forwarder, with the real consumer as extra accounts.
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

//----------------------------------------------------------------------------
// The router accounts a poke carries

#[test]
fn poke_fails_if_the_router_program_is_substituted() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let args = PokeArgs {
        extra_accounts: Some(vec![
            AccountMeta::new_readonly(verifier::ID, false),
            AccountMeta::new(consumer.router, false),
        ]),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "NotRouter");
    assert_eq!(env.consumer_state(&consumer).age, 0, "nothing landed");
}

#[test]
fn poke_fails_if_the_router_is_missing() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();

    // No router accounts at all.
    let args = PokeArgs {
        omit_router: true,
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "RouterMissing");

    // The router program without the router.
    let args = PokeArgs {
        extra_accounts: Some(vec![AccountMeta::new_readonly(
            uscribe_single_val_router::ID,
            false,
        )]),
        ..PokeArgs::new(age, E18)
    };
    assert_err(env.poke_with(&consumer, args), "RouterMissing");
    assert_eq!(env.consumer_state(&consumer).age, 0, "nothing landed");
}

/// Else every poke of that consumer fails inside the router's `pull`.
#[test]
#[ignore = "review finding: create accepts any router-program-owned account as the router"]
fn create_fails_if_the_router_is_not_a_router() {
    let mut env = Env::bootstrapped();
    let stranger = env.outsider.insecure_clone();
    assert!(env
        .create_consumer_as(&stranger, "ETH/USD", 0, router_factory())
        .is_err());
}

//----------------------------------------------------------------------------
// The poke authority binds the verifier program

/// The forwarder shows the digest binds; this shows the program id binds.
#[test]
fn poke_fails_if_another_program_signs_with_its_own_poke_authority() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let rogue = env.install_program("rogue_verifier");
    let age = env.next_age();

    let args = consumer_interface::PokeArgs {
        wat: consumer.wat,
        payload: encode_poke_data(age, E18),
        proof_uri: "ipfs://p".into(),
    };
    let authority = consumer_interface::expected_poke_authority(&rogue, &args);
    let ix = Instruction {
        program_id: rogue,
        accounts: vec![
            AccountMeta::new_readonly(authority, false),
            AccountMeta::new(consumer.address, false),
            AccountMeta::new_readonly(uscribe_single_val_consumer::ID, false),
            AccountMeta::new_readonly(uscribe_single_val_router::ID, false),
            AccountMeta::new(consumer.router, false),
        ],
        data: uscribe_single_val_consumer::instruction::Poke { args }.data(),
    };
    assert_err(env.send(ix, &[]), "NotVerifier");
    assert_eq!(env.consumer_state(&consumer).age, 0, "nothing landed");
}

//------------------------------------------------------------------------------
// Bounds and shapes, as named cases next to the properties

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
fn poke_accepts_a_proof_uri_of_maximum_length() {
    let mut env = Env::bootstrapped();
    let consumer = env.create_consumer("ETH/USD");
    let age = env.next_age();
    let uri = "i".repeat(uscribe_single_val_consumer::MAX_LEN_PROOF_URI);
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
fn create_fails_if_the_name_is_empty() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let anyone = env.outsider.insecure_clone();
    assert_err(
        env.create_consumer_as(&anyone, "", 0, aux_router),
        "BadName",
    );
}

#[test]
fn create_accepts_a_name_of_maximum_length() {
    let mut env = Env::bootstrapped();
    let aux_router = env.create_router("aux");
    let anyone = env.outsider.insecure_clone();
    let name = "N".repeat(uscribe_single_val_consumer::MAX_LEN_NAME);
    env.create_consumer_as(&anyone, &name, 0, aux_router)
        .unwrap();
    let store: uscribe_single_val_consumer::Consumer =
        env.fetch(&consumer_pda(&anyone.pubkey(), 0));
    assert_eq!(store.name, name);
    assert_eq!(store.wat, wat_of(&name));
}
