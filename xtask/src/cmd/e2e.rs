//! A smoke test against a running validator. It starts the three programs,
//! mints a consumer and a router, pokes it with a real Chronicle Signed
//! Message, reads it back, then does an offboard and an onboard.

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::{bail, Result};
use clap::Args as ClapArgs;
use solana_sdk::instruction::Instruction;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use uscribe_single_val_sdk::parse;

use super::{deploy, ok, Programs};
use crate::chain;
use crate::rpc::Rpc;

#[derive(ClapArgs)]
pub struct Args {
    /// Validator signatures required per poke.
    #[arg(long, default_value_t = 1)]
    bar: u8,
    #[arg(long, default_value = "ETH/USD")]
    consumer_name: String,
    /// Whole units; poked and stored as an 18-decimal uint128.
    #[arg(long, default_value_t = 3000)]
    price: u128,
    /// Skip the Squads deployment step when its program is not on the cluster.
    #[arg(long)]
    skip_multisig: bool,
}

/// Bytes as lower-case hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

macro_rules! check {
    ($cond:expr, $($arg:tt)*) => {
        if $cond { ok(&format!($($arg)*)) } else { bail!("ASSERT FAILED: {}", format!($($arg)*)) }
    };
}

pub fn run(rpc: &Rpc, deployer: &Keypair, args: Args) -> Result<()> {
    let programs = Programs::load()?;
    let verifier_config = chain::verifier_config(&programs.verifier);

    let expected_val = args.price * 10u128.pow(18);

    println!("Programs:");
    println!("  verifier              {}", programs.verifier);
    println!("  uscribe_single_val_consumer  {}", programs.val);
    println!("  uscribe_single_val_router    {}", programs.router);

    let owner = Keypair::new();
    // Minting is permissionless, so a key with no role at all mints below.
    let anyone = Keypair::new();
    for key in [&owner, &anyone] {
        rpc.airdrop(&key.pubkey(), 5.0)?;
    }

    // ══ 1. the runbook: multisig, init, hand over, status ═══════════════════
    //
    // These are the same functions `cargo xtask` runs for a real deployment.
    // The test calls them, thus the runbook itself is under test.
    println!("\n[1] Running the deployment steps…");

    if !args.skip_multisig {
        // Step 3 of the runbook. The cluster must have Squads v4.
        let members: Vec<String> = (0..3)
            .map(|_| Keypair::new().pubkey().to_string())
            .collect();
        let vault = deploy::multisig(
            rpc,
            deployer,
            deploy::MultisigArgs {
                members: members.join(","),
                threshold: 2,
                time_lock: 0,
            },
        )?;
        check!(vault != Pubkey::default(), "deploy-multisig made a vault");
    } else {
        ok("Squads deployment skipped for a deterministic run");
    }

    // Steps 5, 6 and 7. Each one makes the deployer the first owner.
    let validators = chain::gen_validators(args.bar as usize);
    let addresses: Vec<String> = validators
        .iter()
        .map(|v| format!("0x{}", hex(&v.addr)))
        .collect();
    deploy::verifier(
        rpc,
        deployer,
        deploy::VerifierArgs {
            bar: args.bar,
            validators: addresses.join(","),
        },
    )?;
    deploy::consumer(rpc, deployer)?;
    deploy::router(rpc, deployer)?;
    ok("init-verifier, init-consumer and init-router");

    // Step 8. The owner role goes to a key this test can sign with. A real
    // deployment gives it to the vault above.
    for program in ["verifier", "consumer", "router"] {
        deploy::set_owner(
            rpc,
            deployer,
            deploy::SetOwnerArgs {
                program: program.to_string(),
                new_owner: owner.pubkey().to_string(),
            },
        )?;
    }
    ok("set-owner moved all three roles");

    // Step 10.
    println!();
    let status = deploy::status(rpc)?;
    check!(
        status.bar == Some(args.bar),
        "status reports bar = {}",
        args.bar
    );
    check!(
        status.verifier_owner == Some(owner.pubkey())
            && status.consumer_owner == Some(owner.pubkey())
            && status.router_owner == Some(owner.pubkey()),
        "status reports the new owner for all three programs"
    );
    check!(
        status.upgrade_authorities.len() == 3
            && status
                .upgrade_authorities
                .iter()
                .all(|(_, a)| *a == Some(deployer.pubkey())),
        "status reports the deployer as each upgrade authority"
    );

    // ══ 2. consumer + router ═════════════════════════════════════════════════════
    println!("\n[2] Creating a consumer and its router…");
    let wat = chain::wat_of(&args.consumer_name);
    let wat2 = chain::wat_of("BTC/USD");
    // An address lives in the creator's own space. Thus it is known before
    // the call, and no other key can take it.
    let store = chain::val_store(&programs.val, &anyone.pubkey(), 0);
    let store2 = chain::val_store(&programs.val, &anyone.pubkey(), 1);
    let router = chain::router(&programs.router, &anyone.pubkey(), 0);

    // The router comes first: a consumer names its router when it is made.
    rpc.send(
        &[Instruction {
            program_id: programs.router,
            accounts: uscribe_single_val_router::accounts::Create {
                factory: chain::router_factory(&programs.router),
                router,
                creator: anyone.pubkey(),
                payer: anyone.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::Create {
                name: args.consumer_name.clone(),
                nonce: 0,
            }
            .data(),
        }],
        &anyone,
        &[],
    )?;
    let fresh: uscribe_single_val_router::Router = rpc.fetch(&router)?;
    check!(
        fresh.consumer == Pubkey::default(),
        "a fresh router points at nothing until set_consumer"
    );

    for (nonce, (name, child)) in [(args.consumer_name.as_str(), store), ("BTC/USD", store2)]
        .into_iter()
        .enumerate()
    {
        rpc.send(
            &[Instruction {
                program_id: programs.val,
                accounts: uscribe_single_val_consumer::accounts::Create {
                    factory: chain::val_factory(&programs.val),
                    child,
                    creator: anyone.pubkey(),
                    router,
                    payer: anyone.pubkey(),
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: uscribe_single_val_consumer::instruction::Create {
                    name: name.to_string(),
                    nonce: nonce as u64,
                }
                .data(),
            }],
            &anyone,
            &[],
        )?;
        ok(&format!(
            "consumer \"{name}\" minted by a key with no role at {child}"
        ));
    }

    let bound: uscribe_single_val_consumer::Consumer = rpc.fetch(&store)?;
    check!(
        bound.router == router,
        "the consumer is bound to its router at creation"
    );

    // The first pointing is the router creator's, and needs no role. Thus a
    // key with nothing but rent made the whole oracle.
    let init_ix = |creator: &Keypair| Instruction {
        program_id: programs.router,
        accounts: uscribe_single_val_router::accounts::InitConsumer {
            router,
            consumer_program: programs.val,
            consumer: store,
            creator: creator.pubkey(),
        }
        .to_account_metas(None),
        data: uscribe_single_val_router::instruction::InitConsumer {}.data(),
    };
    check!(
        rpc.send(&[init_ix(&owner)], &owner, &[]).is_err(),
        "only the router's creator can point it the first time"
    );
    rpc.send(&[init_ix(&anyone)], &anyone, &[])?;
    check!(
        rpc.send(&[init_ix(&anyone)], &anyone, &[]).is_err(),
        "the first pointing is once only; a repoint is set_consumer"
    );

    let router_account: uscribe_single_val_router::Router = rpc.fetch(&router)?;
    check!(
        router_account.consumer_program == programs.val && router_account.consumer == store,
        "the router points to {}",
        args.consumer_name
    );
    check!(
        router_account.name == args.consumer_name && router_account.decimals == 18,
        "the router names its pair and its scale, thus one account is enough"
    );

    // ══ 3. poke ═════════════════════════════════════════════════════════════
    println!("\n[3] Poking the consumer…");
    let age = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let payload = chain::encode_poke_data(age, expected_val);
    let proof_uri = "ipfs://demo-proof".to_string();
    let digest = chain::digest_of(&wat, &payload, &proof_uri);
    let sigs: Vec<_> = validators.iter().map(|v| v.sign(&digest)).collect();

    chain::poke(
        rpc,
        &programs.verifier,
        &programs.val,
        &store,
        Some(router),
        wat,
        payload.clone(),
        proof_uri.clone(),
        sigs,
        deployer,
    )?;

    let stored: uscribe_single_val_consumer::Consumer = rpc.fetch(&store)?;
    check!(
        stored.val == expected_val,
        "the stored value is {expected_val}"
    );
    check!(stored.decimals == 18, "stored decimals == 18");
    check!(stored.age == age, "stored age == {age}");
    check!(
        stored.proof_uri == proof_uri,
        "stored proof URI == {proof_uri}"
    );
    check!(
        stored.verifier_program == programs.verifier && stored.verifier_config == verifier_config,
        "the consumer holds the verifier it was bound to (program and config)"
    );

    // ══ 4. read ═════════════════════════════════════════════════════════════
    println!("\n[4] Reading the consumer…");
    let router_data = rpc.account_data(&router)?;
    let parsed =
        parse::router(&router_data, &programs.router).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    check!(
        parsed.val == expected_val && parsed.age == age,
        "one-account read (the router alone) matches the poke"
    );
    check!(
        parsed.consumer == store,
        "the router resolves to the minted consumer"
    );

    // ══ 5. offboard and onboard ═══════════════════════════════════════════════
    println!("\n[5] Retiring and reviving BTC/USD…");
    let payload2 = chain::encode_poke_data(age, expected_val);
    let digest2 = chain::digest_of(&wat2, &payload2, &proof_uri);
    let sigs2: Vec<_> = validators.iter().map(|v| v.sign(&digest2)).collect();

    // The second consumer has no router. Thus both accounts are `None`.
    let role_ix = |onboard: bool| {
        if onboard {
            Instruction {
                program_id: programs.val,
                accounts: uscribe_single_val_consumer::accounts::Onboard {
                    factory: chain::val_factory(&programs.val),
                    consumer: store2,
                    authority: owner.pubkey(),
                }
                .to_account_metas(None),
                data: uscribe_single_val_consumer::instruction::Onboard {}.data(),
            }
        } else {
            Instruction {
                program_id: programs.val,
                accounts: uscribe_single_val_consumer::accounts::Offboard {
                    factory: chain::val_factory(&programs.val),
                    consumer: store2,
                    authority: owner.pubkey(),
                    // store2 shares the router, which points at `store`.
                    // Thus the pull is a no-op and the mirror is untouched.
                    router_program: programs.router,
                    router,
                }
                .to_account_metas(None),
                data: uscribe_single_val_consumer::instruction::Offboard {}.data(),
            }
        }
    };

    rpc.send(&[role_ix(false)], &owner, &[])?;
    let off: uscribe_single_val_consumer::Consumer = rpc.fetch(&store2)?;
    check!(
        off.offboarded && off.val == 0,
        "the owner retired the consumer: the value is zero and pokes stop"
    );

    // store2 shares the router, which points at `store`. The poke carries it
    // all the same, and the pull is a no-op.
    let poke_second = |sigs: Vec<verifier::crypto::Signature>| {
        chain::poke(
            rpc,
            &programs.verifier,
            &programs.val,
            &store2,
            Some(router),
            wat2,
            payload2.clone(),
            proof_uri.clone(),
            sigs,
            deployer,
        )
    };
    check!(
        poke_second(sigs2.clone()).is_err(),
        "a poke of a retired consumer is refused"
    );

    rpc.send(&[role_ix(true)], &owner, &[])?;
    poke_second(sigs2)?;
    let back: uscribe_single_val_consumer::Consumer = rpc.fetch(&store2)?;
    check!(
        !back.offboarded && back.val == expected_val,
        "the consumer accepts pokes again"
    );

    // ══ 6. the router follows ═══════════════════════════════════════════════════════
    println!("\n[6] Checking that the router follows the consumer…");
    let mirrored: uscribe_single_val_router::Router = rpc.fetch(&router)?;
    check!(
        mirrored.val == expected_val && mirrored.age == age,
        "the poke moved the router in the same transaction"
    );

    let next_age = age + 1;
    let next_val = expected_val + 1;
    let payload3 = chain::encode_poke_data(next_age, next_val);
    let digest3 = chain::digest_of(&wat, &payload3, &proof_uri);
    let sigs3: Vec<_> = validators.iter().map(|v| v.sign(&digest3)).collect();
    chain::poke(
        rpc,
        &programs.verifier,
        &programs.val,
        &store,
        Some(router),
        wat,
        payload3,
        proof_uri.clone(),
        sigs3,
        deployer,
    )?;
    let moved: uscribe_single_val_router::Router = rpc.fetch(&router)?;
    let stored: uscribe_single_val_consumer::Consumer = rpc.fetch(&store)?;
    check!(
        moved.val == next_val && moved.age == next_age && moved.val == stored.val,
        "a second poke moved the consumer and the router together"
    );

    println!("\n✅ ALL CHECKS PASSED");
    Ok(())
}
