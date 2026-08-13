//! Smoke test against a running validator: initialize the three programs,
//! mint a feed and a route, poke it with a real Chronicle Signed Message,
//! read it back both ways, and exercise offboard/onboard.

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::{bail, Result};
use clap::Args as ClapArgs;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use uscribe_val_reader::parse;

use super::{ok, Programs};
use crate::chain;
use crate::rpc::{self, Rpc};

#[derive(ClapArgs)]
pub struct Args {
    /// Validator signatures required per poke.
    #[arg(long, default_value_t = 1)]
    bar: u8,
    #[arg(long, default_value = "ETH/USD")]
    feed_name: String,
    /// Whole units; poked and stored as an 18-decimal uint128.
    #[arg(long, default_value_t = 3000)]
    price: u128,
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
    println!("  uscribe_val_consumer  {}", programs.val);
    println!("  uscribe_val_router    {}", programs.router);

    let owner = Keypair::new();
    // Minting is permissionless, so a key with no role at all mints below.
    let anyone = Keypair::new();
    for key in [&owner, &anyone] {
        rpc.airdrop(&key.pubkey(), 5.0)?;
    }

    // ══ 1. bootstrap ════════════════════════════════════════════════════════
    println!("\n[1] Initializing programs…");
    rpc.send(
        &[Instruction {
            program_id: programs.verifier,
            accounts: verifier::accounts::Initialize {
                config: verifier_config,
                payer: deployer.pubkey(),
                program: programs.verifier,
                program_data: rpc::program_data_address(&programs.verifier),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: verifier::instruction::Initialize {
                owner: deployer.pubkey(),
                bar: args.bar,
            }
            .data(),
        }],
        deployer,
        &[],
    )?;
    ok(&format!("verifier.initialize (bar = {})", args.bar));

    rpc.send(
        &[Instruction {
            program_id: programs.val,
            accounts: uscribe_val_consumer::accounts::InitFactory {
                factory: chain::val_factory(&programs.val),
                verifier_program: programs.verifier,
                verifier_config,
                payer: deployer.pubkey(),
                program: programs.val,
                program_data: rpc::program_data_address(&programs.val),
                verifier_program_data: rpc::program_data_address(&programs.verifier),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_val_consumer::instruction::InitFactory {
                owner: owner.pubkey(),
            }
            .data(),
        }],
        deployer,
        &[],
    )?;
    ok("val.init_factory (owner governs; minting is permissionless)");

    rpc.send(
        &[Instruction {
            program_id: programs.router,
            accounts: uscribe_val_router::accounts::InitFactory {
                factory: chain::router_factory(&programs.router),
                payer: deployer.pubkey(),
                program: programs.router,
                program_data: rpc::program_data_address(&programs.router),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_val_router::instruction::InitFactory {
                owner: owner.pubkey(),
            }
            .data(),
        }],
        deployer,
        &[],
    )?;
    ok("router.init_factory (owner governs; minting is permissionless)");

    // ══ 2. lift a validator ═════════════════════════════════════════════════
    println!("\n[2] Lifting a validator…");
    let validators = chain::gen_validators(args.bar as usize);
    rpc.send(
        &[Instruction {
            program_id: programs.verifier,
            accounts: verifier::accounts::OwnerOnly {
                config: verifier_config,
                authority: deployer.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::Lift {
                validators: validators.iter().map(|v| v.addr).collect(),
            }
            .data(),
        }],
        deployer,
        &[],
    )?;
    ok(&format!("{} validator(s) lifted", validators.len()));

    // ══ 3. feed + route ═════════════════════════════════════════════════════
    println!("\n[3] Creating a feed and its route…");
    let wat = chain::wat_of(&args.feed_name);
    let wat2 = chain::wat_of("BTC/USD");
    let store = chain::val_store(&programs.val, 0);
    let store2 = chain::val_store(&programs.val, 1);
    let route = chain::route(&programs.router, 0);

    for (name, child) in [(args.feed_name.as_str(), store), ("BTC/USD", store2)] {
        rpc.send(
            &[Instruction {
                program_id: programs.val,
                accounts: uscribe_val_consumer::accounts::Create {
                    factory: chain::val_factory(&programs.val),
                    child,
                    payer: anyone.pubkey(),
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: uscribe_val_consumer::instruction::Create { name: name.to_string() }.data(),
            }],
            &anyone,
            &[],
        )?;
        ok(&format!("feed \"{name}\" minted by a roleless key at {child}"));
    }

    rpc.send(
        &[Instruction {
            program_id: programs.router,
            accounts: uscribe_val_router::accounts::Create {
                factory: chain::router_factory(&programs.router),
                route,
                consumer_program: programs.val,
                consumer_store: store,
                payer: anyone.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_val_router::instruction::Create { wat }.data(),
        }],
        &anyone,
        &[],
    )?;
    let route_account: uscribe_val_router::Route = rpc.fetch(&route)?;
    check!(
        route_account.program == programs.val && route_account.store == store,
        "route 0 targets {}",
        args.feed_name
    );

    // ══ 4. poke ═════════════════════════════════════════════════════════════
    println!("\n[4] Poking the feed…");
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
        Some((route, store)),
        wat,
        payload.clone(),
        proof_uri.clone(),
        sigs,
        deployer,
    )?;

    let stored: uscribe_val_consumer::ValStore = rpc.fetch(&store)?;
    check!(stored.val == expected_val, "stored value == {expected_val}");
    check!(stored.decimals == 18, "stored decimals == 18");
    check!(stored.age == age, "stored age == {age}");
    check!(stored.proof_uri == proof_uri, "stored proof URI == {proof_uri}");
    check!(
        stored.verifier_program == programs.verifier && stored.verifier_config == verifier_config,
        "feed is stamped with the runtime-bound verifier (program + config)"
    );

    // ══ 5. read ═════════════════════════════════════════════════════════════
    println!("\n[5] Reading the feed…");
    let route_data = rpc.account_data(&route)?;
    let parsed =
        parse::route(&route_data, &programs.router).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    check!(
        parsed.val == expected_val && parsed.age == age,
        "one-account read (the route alone) matches the poke"
    );
    check!(parsed.store == store, "route resolves to the minted feed");

    // ══ 6. offboard / onboard ═══════════════════════════════════════════════
    println!("\n[6] Offboarding and re-onboarding BTC/USD…");
    let payload2 = chain::encode_poke_data(age, expected_val);
    let digest2 = chain::digest_of(&wat2, &payload2, &proof_uri);
    let sigs2: Vec<_> = validators.iter().map(|v| v.sign(&digest2)).collect();

    let role_ix = |onboard: bool| Instruction {
        program_id: programs.val,
        accounts: uscribe_val_consumer::accounts::Offboard {
            factory: chain::val_factory(&programs.val),
            store: store2,
            authority: owner.pubkey(),
        }
        .to_account_metas(None),
        data: if onboard {
            uscribe_val_consumer::instruction::Onboard {}.data()
        } else {
            uscribe_val_consumer::instruction::Offboard {}.data()
        },
    };

    rpc.send(&[role_ix(false)], &owner, &[])?;
    let off: uscribe_val_consumer::ValStore = rpc.fetch(&store2)?;
    check!(
        off.offboarded && off.val == 0,
        "owner offboarded the feed: value zeroed, marked un-pokable"
    );

    // store2 carries no route, so there is no mirror to refresh.
    let poke_second = |sigs: Vec<verifier::crypto::EcdsaData>| {
        chain::poke(
            rpc,
            &programs.verifier,
            &programs.val,
            &store2,
            None,
            wat2,
            payload2.clone(),
            proof_uri.clone(),
            sigs,
            deployer,
        )
    };
    check!(
        poke_second(sigs2.clone()).is_err(),
        "poking an offboarded feed is rejected"
    );

    rpc.send(&[role_ix(true)], &owner, &[])?;
    poke_second(sigs2)?;
    let back: uscribe_val_consumer::ValStore = rpc.fetch(&store2)?;
    check!(
        !back.offboarded && back.val == expected_val,
        "onboarded feed accepts pokes again"
    );

    // ══ 7. the mirror ═══════════════════════════════════════════════════════
    println!("\n[7] Letting the mirror lag, then repairing it…");
    let next_age = age + 1;
    let next_val = expected_val + 1;
    let payload3 = chain::encode_poke_data(next_age, next_val);
    let digest3 = chain::digest_of(&wat, &payload3, &proof_uri);
    let sigs3: Vec<_> = validators.iter().map(|v| v.sign(&digest3)).collect();

    // Poked with no route argument, so nothing refreshes the mirror.
    chain::poke(
        rpc,
        &programs.verifier,
        &programs.val,
        &store,
        None,
        wat,
        payload3,
        proof_uri.clone(),
        sigs3,
        deployer,
    )?;
    let lagging: uscribe_val_router::Route = rpc.fetch(&route)?;
    check!(
        lagging.val == expected_val && lagging.age == age,
        "a poke without a refresh leaves the mirror on its previous value"
    );

    // Permissionless: `anyone` holds no role and still repairs it.
    let refresh_ix = Instruction {
        program_id: programs.router,
        accounts: uscribe_val_router::accounts::Refresh {
            route,
            consumer_program: programs.val,
            store,
        }
        .to_account_metas(None),
        data: uscribe_val_router::instruction::Refresh {}.data(),
    };
    rpc.send(&[refresh_ix], &anyone, &[])?;
    let repaired: uscribe_val_router::Route = rpc.fetch(&route)?;
    check!(
        repaired.val == next_val && repaired.age == next_age,
        "a roleless key refreshed the mirror back into step with the consumer"
    );

    println!("\n✅ ALL CHECKS PASSED");
    Ok(())
}
