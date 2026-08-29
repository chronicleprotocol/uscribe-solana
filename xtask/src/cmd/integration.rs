//! Smoke test against a running validator, sourced from a live signatures
//! API instead of locally generated keys.
//!
//! Same shape as `e2e`, except:
//!   - the validator set lifted onto the verifier is every unique signer
//!     reported across *all* entries returned by the API, and
//!   - the poke uses the real payload/signatures for the API response's
//!     first entry (whichever feed happens to be present), instead of a
//!     value signed on the fly.
//!
//! There is no offboard/onboard step here (unlike `e2e`): that would require
//! signing a fresh, arbitrary payload for a second feed, which isn't possible
//! without the API validators' private keys.

use std::collections::BTreeSet;

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::{anyhow, bail, Context, Result};
use clap::Args as ClapArgs;
use serde::Deserialize;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use uscribe_val_reader::parse;
use verifier::crypto::Signature;

use super::{ok, Programs};
use crate::chain;
use crate::rpc::{self, Rpc};

#[derive(ClapArgs)]
pub struct Args {
    /// The external ECDSA-signatures API to source validators and poke data from.
    #[arg(long, default_value = "http://localhost:8888/api/ecdsa/signatures")]
    api_url: String,
}

macro_rules! check {
    ($cond:expr, $($arg:tt)*) => {
        if $cond { ok(&format!($($arg)*)) } else { bail!("ASSERT FAILED: {}", format!($($arg)*)) }
    };
}

#[derive(Deserialize)]
struct ApiEntry {
    msg_body: String,
    data: ApiData,
    signers: Vec<ApiSigner>,
}

#[derive(Deserialize)]
struct ApiData {
    wat: String,
    /// A `uint128` too big for JSON to carry as a number, so it comes over as
    /// a decimal string.
    val: String,
    age: u64,
}

#[derive(Deserialize)]
struct ApiSigner {
    feed: String,
    signature: String,
}

fn strip_0x(s: &str) -> &str {
    s.strip_prefix("0x").unwrap_or(s)
}

fn decode_addr(s: &str) -> Result<[u8; 20]> {
    let bytes = hex::decode(strip_0x(s)).with_context(|| format!("decoding address {s}"))?;
    bytes
        .try_into()
        .map_err(|b: Vec<u8>| anyhow!("address {s} is {} bytes, expected 20", b.len()))
}

fn decode_digest(s: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(strip_0x(s)).with_context(|| format!("decoding digest {s}"))?;
    bytes
        .try_into()
        .map_err(|b: Vec<u8>| anyhow!("digest {s} is {} bytes, expected 32", b.len()))
}

/// `r || s || v`, the standard 65-byte EVM signature encoding.
fn decode_signature(s: &str) -> Result<Signature> {
    let bytes = hex::decode(strip_0x(s)).with_context(|| format!("decoding signature {s}"))?;
    if bytes.len() != 65 {
        bail!("signature {s} is {} bytes, expected 65", bytes.len());
    }
    Ok(Signature {
        v: bytes[64],
        r: bytes[0..32].try_into().unwrap(),
        s: bytes[32..64].try_into().unwrap(),
    })
}

pub fn run(rpc: &Rpc, deployer: &Keypair, args: Args) -> Result<()> {
    let programs = Programs::load()?;
    let verifier_config = chain::verifier_config(&programs.verifier);

    println!("Programs:");
    println!("  verifier              {}", programs.verifier);
    println!("  uscribe_val_consumer  {}", programs.val);
    println!("  uscribe_val_router    {}", programs.router);

    // ══ 0. fetch signatures from the external API ══════════════════════════
    println!("\n[0] Fetching signatures from {}…", args.api_url);
    let entries: Vec<ApiEntry> = reqwest::blocking::get(&args.api_url)
        .with_context(|| format!("requesting {}", args.api_url))?
        .error_for_status()
        .with_context(|| format!("{} returned an error status", args.api_url))?
        .json()
        .context("parsing signatures API response")?;
    if entries.is_empty() {
        bail!("{} returned no entries", args.api_url);
    }

    let mut all_validators: BTreeSet<[u8; 20]> = BTreeSet::new();
    for entry in &entries {
        for signer in &entry.signers {
            all_validators.insert(decode_addr(&signer.feed)?);
        }
    }
    ok(&format!(
        "{} unique validator(s) across {} entries",
        all_validators.len(),
        entries.len()
    ));

    // NOTE Ensure snooper has had time to produce some sigs:
    //    curl -s http://localhost:8888/api/ecdsa/signatures
    // Use whichever feed happens to be first in the API's response; its
    // rotation of assets isn't guaranteed to include any particular pair.
    let entry = &entries[0];
    let feed_name = entry.data.wat.clone();

    let val: u128 = entry
        .data
        .val
        .parse()
        .with_context(|| format!("parsing val {:?}", entry.data.val))?;
    let age: u64 = entry.data.age;
    let proof_uri = String::new();
    let wat = chain::wat_of(&feed_name);
    let payload = chain::encode_poke_data_tight(age, val);

    let digest = chain::digest_of(&wat, &payload, &proof_uri);
    let expected_digest = decode_digest(&entry.msg_body)?;
    check!(
        digest == expected_digest,
        "payload rebuilt from the API's data matches its msg_body digest"
    );

    let sigs: Vec<Signature> = entry
        .signers
        .iter()
        .map(|s| decode_signature(&s.signature))
        .collect::<Result<_>>()?;
    let bar = u8::try_from(sigs.len()).context("more than 255 signers")?;
    if bar == 0 {
        bail!("{feed_name} entry has no signers");
    }
    ok(&format!("{feed_name} entry has {bar} signer(s); using that as `bar`"));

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
                bar,
            }
            .data(),
        }],
        deployer,
        &[],
    )?;
    ok(&format!("verifier.initialize (bar = {bar})"));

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

    // ══ 2. lift every validator the API reported ═══════════════════════════
    println!("\n[2] Lifting validators sourced from the API…");
    let validator_count = all_validators.len();
    rpc.send(
        &[Instruction {
            program_id: programs.verifier,
            accounts: verifier::accounts::OwnerOnly {
                config: verifier_config,
                authority: deployer.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::Lift {
                validators: all_validators.into_iter().collect(),
            }
            .data(),
        }],
        deployer,
        &[],
    )?;
    ok(&format!("{validator_count} validator(s) lifted"));

    // ══ 3. feed + route ═════════════════════════════════════════════════════
    println!("\n[3] Creating the {feed_name} feed and its route…");
    let store = chain::val_store(&programs.val, 0);
    let route = chain::route(&programs.router, 0);

    rpc.send(
        &[Instruction {
            program_id: programs.val,
            accounts: uscribe_val_consumer::accounts::Create {
                factory: chain::val_factory(&programs.val),
                child: store,
                payer: anyone.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_val_consumer::instruction::Create {
                name: feed_name.clone(),
            }
            .data(),
        }],
        &anyone,
        &[],
    )?;
    ok(&format!("feed \"{feed_name}\" minted by a roleless key at {store}"));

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
        "route 0 targets {feed_name}"
    );

    // ══ 4. poke, using the API's real payload + signatures ═════════════════
    println!("\n[4] Poking the feed with API-sourced signatures…");
    chain::poke(
        rpc,
        &programs.verifier,
        &programs.val,
        &store,
        wat,
        payload.clone(),
        proof_uri.clone(),
        sigs,
        deployer,
    )?;

    let stored: uscribe_val_consumer::ValStore = rpc.fetch(&store)?;
    check!(stored.val == val, "stored value == {val}");
    check!(stored.decimals == 18, "stored decimals == 18");
    check!(stored.age == age, "stored age == {age}");
    check!(stored.proof_uri == proof_uri, "stored proof URI is empty, as the API supplies none");
    check!(
        stored.verifier_program == programs.verifier && stored.verifier_config == verifier_config,
        "feed is stamped with the runtime-bound verifier (program + config)"
    );

    // ══ 5. read ═════════════════════════════════════════════════════════════
    println!("\n[5] Reading the feed…");
    let route_data = rpc.account_data(&route)?;
    let parsed =
        parse::route(&route_data, &programs.router).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let store_account = rpc.client.get_account(&parsed.store)?;
    let value = parse::store(&store_account.data, &store_account.owner, &parsed.program)
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    check!(
        value.val == val && value.age == age,
        "zero-CPI routed read (route → store prefix) matches the poke"
    );
    check!(parsed.store == store, "route resolves to the minted feed");

    println!("\n✅ ALL CHECKS PASSED");
    Ok(())
}
