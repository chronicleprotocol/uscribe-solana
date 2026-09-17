//! End-to-end smoke test using validator identities and signed poke data from
//! the API instead of locally generated validators.

use std::collections::BTreeSet;

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::{anyhow, bail, Context, Result};
use clap::Args as ClapArgs;
use serde::{Deserialize, Serialize};
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use uscribe_single_val_sdk::parse;
use verifier::crypto::Signature;

use super::{deploy, ok, Programs};
use crate::chain;
use crate::rpc::Rpc;

#[derive(ClapArgs)]
pub struct Args {
    /// External ECDSA-signatures API.
    #[arg(long, default_value = "http://localhost:8888/api/ecdsa/poa/signatures")]
    api_url: String,
    /// Feed to select from the API response. Defaults to the first entry.
    #[arg(long)]
    consumer_name: Option<String>,
}

macro_rules! check {
    ($cond:expr, $($arg:tt)*) => {
        if $cond { ok(&format!($($arg)*)) } else { bail!("ASSERT FAILED: {}", format!($($arg)*)) }
    };
}

#[derive(Deserialize, Serialize)]
struct ApiEntry {
    msg_body: String,
    data: ApiData,
    signers: Vec<ApiSigner>,
}

#[derive(Deserialize, Serialize)]
struct ApiData {
    wat: String,
    payload: String,
    proof_uri: String,
}

#[derive(Deserialize, Serialize)]
struct ApiSigner {
    feed: String,
    v: u8,
    r: String,
    s: String,
}

fn strip_0x(value: &str) -> &str {
    value.strip_prefix("0x").unwrap_or(value)
}

fn decode_fixed<const N: usize>(kind: &str, value: &str) -> Result<[u8; N]> {
    let bytes = hex::decode(strip_0x(value)).with_context(|| format!("decoding {kind} {value}"))?;
    bytes
        .try_into()
        .map_err(|bytes: Vec<u8>| anyhow!("{kind} {value} is {} bytes, expected {N}", bytes.len()))
}

fn decode_signature(signer: &ApiSigner) -> Result<Signature> {
    if !matches!(signer.v, 27 | 28) {
        bail!("signature v is {}, expected 27 or 28", signer.v);
    }
    Ok(Signature {
        v: signer.v,
        r: decode_fixed("signature r", &signer.r)?,
        s: decode_fixed("signature s", &signer.s)?,
    })
}

fn decode_payload(value: &str) -> Result<(Vec<u8>, u64, u128)> {
    let payload =
        hex::decode(strip_0x(value)).with_context(|| format!("decoding payload {value}"))?;
    let (age, val) = match payload.len() {
        64 => {
            if payload[..26] != [0u8; 26] || payload[32..48] != [0u8; 16] {
                bail!("payload is not an ABI-encoded PokeData");
            }
            let mut age_be = [0u8; 8];
            age_be[2..].copy_from_slice(&payload[26..32]);
            (
                u64::from_be_bytes(age_be),
                u128::from_be_bytes(payload[48..].try_into().unwrap()),
            )
        }
        20 => (
            u64::from(u32::from_be_bytes(payload[16..].try_into().unwrap())),
            u128::from_be_bytes(payload[..16].try_into().unwrap()),
        ),
        len => bail!("payload is {len} bytes, expected 20 or 64"),
    };
    Ok((payload, age, val))
}

pub fn run(rpc: &Rpc, deployer: &Keypair, args: Args) -> Result<()> {
    // Both of these mint fresh keys and fund them. Only a local validator has
    // a faucet, and `RPC_URL` reaches every command, thus a shell that once
    // exported it for a deployment would otherwise spend a minute of retries
    // before saying so.
    if !rpc.is_local() {
        bail!(
            "a smoke test needs a faucet, and {} is not a local validator.\n  \
             `cargo xtask e2e` starts one and tears it down,\n  \
             or point --rpc-url (or RPC_URL) at a local validator.",
            rpc.url()
        );
    }
    let programs = Programs::load()?;
    let verifier_config = chain::verifier_config(&programs.verifier);

    println!("Programs:");
    println!("  verifier                      {}", programs.verifier);
    println!("  uscribe_single_val_consumer   {}", programs.val);
    println!("  uscribe_single_val_router     {}", programs.router);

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

    let all_validators = entries
        .iter()
        .flat_map(|entry| entry.signers.iter())
        .map(|signer| decode_fixed::<20>("validator address", &signer.feed))
        .collect::<Result<BTreeSet<_>>>()?;
    ok(&format!(
        "{} unique validator(s) across {} entries",
        all_validators.len(),
        entries.len()
    ));

    let entry = match args.consumer_name.as_deref() {
        Some(consumer_name) => entries
            .iter()
            .find(|entry| entry.data.wat == consumer_name)
            .with_context(|| format!("{} has no {consumer_name} entry", args.api_url))?,
        None => &entries[0],
    };
    println!(
        "  selected API entry:\n{}",
        serde_json::to_string_pretty(entry).context("serializing selected API entry")?
    );
    let consumer_name = entry.data.wat.clone();
    let (payload, age, val) = decode_payload(&entry.data.payload)?;
    let proof_uri = entry.data.proof_uri.clone();
    let wat = chain::wat_of(&consumer_name);
    let digest = chain::digest_of(&wat, &payload, &proof_uri);
    let expected_digest = decode_fixed::<32>("digest", &entry.msg_body)?;
    check!(
        digest == expected_digest,
        "API payload and proof URI match msg_body"
    );

    let sigs = entry
        .signers
        .iter()
        .map(decode_signature)
        .collect::<Result<Vec<_>>>()?;
    let bar = u8::try_from(sigs.len()).context("more than 255 signers")?;
    if bar == 0 {
        bail!("{consumer_name} entry has no signers");
    }
    ok(&format!(
        "{} entry has {bar} signer(s); using that as bar",
        consumer_name
    ));

    let validators = all_validators
        .iter()
        .map(|address| format!("0x{}", hex::encode(address)))
        .collect::<Vec<_>>()
        .join(",");

    println!("\n[1] Initializing programs and lifting API validators…");
    deploy::verifier(rpc, deployer, deploy::VerifierArgs { bar, validators })?;
    deploy::consumer(rpc, deployer)?;
    deploy::router(rpc, deployer)?;

    let creator = Keypair::new();
    rpc.airdrop(&creator.pubkey(), 5.0)?;

    println!("\n[2] Creating the {consumer_name} consumer and router…");
    let consumer = chain::val_store(&programs.val, &creator.pubkey(), 0);
    let router = chain::router(&programs.router, &creator.pubkey(), 0);
    rpc.send(
        &[Instruction {
            program_id: programs.val,
            accounts: uscribe_single_val_consumer::accounts::Create {
                factory: chain::val_factory(&programs.val),
                child: consumer,
                creator: creator.pubkey(),
                payer: creator.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_consumer::instruction::Create {
                name: consumer_name.clone(),
                nonce: 0,
            }
            .data(),
        }],
        &creator,
        &[],
    )?;

    rpc.send(
        &[Instruction {
            program_id: programs.router,
            accounts: uscribe_single_val_router::accounts::Create {
                factory: chain::router_factory(&programs.router),
                router,
                creator: creator.pubkey(),
                consumer_program: programs.val,
                consumer,
                payer: creator.pubkey(),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::Create {
                name: consumer_name.clone(),
                nonce: 0,
            }
            .data(),
        }],
        &creator,
        &[],
    )?;

    rpc.send(
        &[Instruction {
            program_id: programs.val,
            accounts: uscribe_single_val_consumer::accounts::InitRouter {
                consumer,
                router,
                creator: creator.pubkey(),
            }
            .to_account_metas(None),
            data: uscribe_single_val_consumer::instruction::InitRouter {}.data(),
        }],
        &creator,
        &[],
    )?;
    ok(&format!(
        "consumer {} and router {} are bound",
        consumer, router
    ));

    println!("\n[3] Poking with API-sourced signatures…");
    chain::poke(
        rpc,
        &programs.verifier,
        &programs.val,
        &consumer,
        Some(router),
        wat,
        payload,
        proof_uri,
        sigs,
        deployer,
    )?;

    let stored: uscribe_single_val_consumer::Consumer = rpc.fetch(&consumer)?;
    check!(stored.val == val, "stored value == {val}");
    check!(stored.age == age, "stored age == {age}");
    check!(
        stored.verifier_program == programs.verifier && stored.verifier_config == verifier_config,
        "consumer is bound to the expected verifier"
    );

    println!("\n[4] Reading the mirrored value…");
    let router_data = rpc.account_data(&router)?;
    let mirrored =
        parse::router(&router_data, &programs.router).map_err(|error| anyhow!("{error:?}"))?;
    check!(
        mirrored.val == val && mirrored.age == age,
        "router mirror matches the API poke"
    );
    check!(
        mirrored.consumer == consumer,
        "router resolves to the consumer"
    );

    println!("\n✅ ALL CHECKS PASSED");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const API_ENTRY: &str = r#"{
      "msg_body": "0x84691f4f6b7c85a068e5944ce78b3ac5be7202f28a7c3dcdf1b8fae9b6c12d4b",
      "data": {
        "wat": "VAO::Centrifuge_deJAAA",
        "payload": "0x000000000000000000000000000000000000000000000000000000006a99ead40000000000000000000000000000000000000000000000000e8591132e422000",
        "proof_uri": "ipfs+cache://QmZwfBCbvQoA2dFP8p43Cy6AnPEBCvKLVzFVrcdEq1Rvds?checksum=0x58507beccb7f634eddc1a1102f8233ae035523073828d0ccfc8b13ec3a3664d5"
      },
      "signers": [{
        "feed": "0x0c4fc7d66b7b6c684488c1f218caa18d4082da18",
        "v": 27,
        "r": "0x2aa69a17dc7e469312e2e6d425142fa2254af6f6d693e15dfd2da158177f35f8",
        "s": "0x1a637d1b2b5285684cc42b3d45a0930a90f314cf093d711963333ad0de5bd969"
      }]
    }"#;

    #[test]
    fn parses_split_signature_fields() {
        let entry: ApiEntry = serde_json::from_str(API_ENTRY).unwrap();
        let signature = decode_signature(&entry.signers[0]).unwrap();
        assert_eq!(signature.v, 27);
        assert_eq!(signature.r[0], 0x2a);
        assert_eq!(signature.s[31], 0x69);
    }

    #[test]
    fn decodes_abi_payload() {
        let entry: ApiEntry = serde_json::from_str(API_ENTRY).unwrap();
        let (payload, age, val) = decode_payload(&entry.data.payload).unwrap();
        assert_eq!(age, 1_788_472_020);
        assert_eq!(val, 1_046_402_000_000_000_000);
        let digest = chain::digest_of(
            &chain::wat_of(&entry.data.wat),
            &payload,
            &entry.data.proof_uri,
        );
        assert_eq!(hex::encode(digest), strip_0x(&entry.msg_body));
    }
}
