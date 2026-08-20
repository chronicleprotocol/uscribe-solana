//! Deployment steps
//!
//! Each command is idempotent where it can be: initializing twice is refused
//! by the programs themselves, and `set-owner` is a no-op if already set.

use anchor_lang::{InstructionData, ToAccountMetas};
use anyhow::{bail, Context, Result};
use clap::Args;
use solana_sdk::instruction::Instruction;
use solana_sdk::pubkey::Pubkey;
use solana_sdk::signature::{Keypair, Signer};
use solana_sdk_ids::system_program;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;

use super::{ok, Programs};
use crate::chain;
use crate::rpc::{self, Rpc};
use crate::squads;

// ── shared parsing ──────────────────────────────────────────────────────────

fn parse_keys(list: &str) -> Result<Vec<Pubkey>> {
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Pubkey::from_str(s).map_err(Into::into))
        .collect()
}

/// Validator addresses, rejecting two that would land in the same registry
/// slot (`slot = addr[0]`).
fn parse_validators(inline: &Option<String>, file: &Option<String>) -> Result<Vec<[u8; 20]>> {
    let hexes: Vec<String> = match (inline, file) {
        (Some(list), _) => list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        (None, Some(path)) => {
            let raw = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
            let parsed: serde_json::Value = serde_json::from_str(&raw)?;
            parsed["validators"]
                .as_array()
                .context("expected a `validators` array")?
                .iter()
                .map(|v| v["address"].as_str().unwrap_or_default().to_string())
                .collect()
        }
        (None, None) => bail!("pass --validators or --validators-file"),
    };

    let mut out = vec![];
    for h in &hexes {
        let bytes = decode_hex(h.trim_start_matches("0x"))?;
        if bytes.len() != 20 {
            bail!("validator {h} is not 20 bytes");
        }
        out.push(<[u8; 20]>::try_from(&bytes[..])?);
    }
    let mut slots: Vec<u8> = out.iter().map(|v| v[0]).collect();
    slots.sort_unstable();
    slots.dedup();
    if slots.len() != out.len() {
        bail!("two validators share their first byte (slot = addr[0])");
    }
    Ok(out)
}

fn decode_hex(s: &str) -> Result<Vec<u8>> {
    if s.len() % 2 != 0 {
        bail!("odd-length hex string");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(Into::into))
        .collect()
}

// ── 1. the multisig ─────────────────────────────────────────────────────────

#[derive(Args)]
pub struct MultisigArgs {
    /// Comma-separated member pubkeys. The deployer is not added implicitly.
    #[arg(long, env = "MEMBERS")]
    members: String,
    /// Approvals required to execute.
    #[arg(long, default_value_t = 1)]
    threshold: u16,
    /// Seconds between approval and execution.
    #[arg(long, default_value_t = 0)]
    time_lock: u32,
}

/// Creates a Squads multisig and prints its vault — the address every role
/// and upgrade authority should point at.
pub fn multisig(rpc: &Rpc, payer: &Keypair, args: MultisigArgs) -> Result<()> {
    let members = parse_keys(&args.members)?;
    if members.is_empty() {
        bail!("--members must list at least one pubkey");
    }
    if args.threshold as usize > members.len() {
        bail!("threshold {} exceeds {} members", args.threshold, members.len());
    }

    let create_key = Keypair::new();
    let treasury = squads::parse_treasury(&rpc.account_data(&squads::program_config_pda())?)?;
    let address = squads::multisig_pda(&create_key.pubkey());

    rpc.send(
        &[squads::multisig_create_v2(
            &create_key.pubkey(),
            &payer.pubkey(),
            &treasury,
            &members,
            args.threshold,
            args.time_lock,
        )],
        payer,
        &[&create_key],
    )?;

    let vault = squads::vault_pda(&address, 0);
    ok(&format!(
        "multisig created ({}-of-{}, timelock {}s)",
        args.threshold,
        members.len(),
        args.time_lock
    ));
    println!("  multisig  {address}");
    println!("  vault     {vault}   <- use this as owner / upgrade authority");
    println!("  createKey {}", create_key.pubkey());
    Ok(())
}

// ── 2. the verifier ─────────────────────────────────────────────────────────

#[derive(Args)]
pub struct VerifierArgs {
    /// Signature threshold for a valid poke.
    #[arg(long, env = "BAR", default_value_t = 1)]
    bar: u8,
    /// Comma-separated 0x… 20-byte validator addresses.
    #[arg(long, env = "VALIDATORS")]
    validators: Option<String>,
    /// A JSON file of `{ "validators": [{ "address": "0x…" }] }`.
    #[arg(long, env = "VALIDATORS_FILE")]
    validators_file: Option<String>,
}

/// `initialize` (owner = deployer) then `lift` the validator set. Hand the
/// owner role to the vault afterwards with `set-owner`.
pub fn verifier(rpc: &Rpc, payer: &Keypair, args: VerifierArgs) -> Result<()> {
    let programs = Programs::load()?;
    let validators = parse_validators(&args.validators, &args.validators_file)?;
    let config = chain::verifier_config(&programs.verifier);

    if rpc.exists(&config) {
        ok("verifier already initialized");
    } else {
        rpc.send(
            &[Instruction {
                program_id: programs.verifier,
                accounts: verifier::accounts::Initialize {
                    config,
                    payer: payer.pubkey(),
                    program: programs.verifier,
                    program_data: rpc::program_data_address(&programs.verifier),
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: verifier::instruction::Initialize {
                    owner: payer.pubkey(),
                    bar: args.bar,
                }
                .data(),
            }],
            payer,
            &[],
        )?;
        ok(&format!("verifier.initialize (owner = deployer, bar = {})", args.bar));
    }

    rpc.send(
        &[Instruction {
            program_id: programs.verifier,
            accounts: verifier::accounts::OwnerOnly { config, authority: payer.pubkey() }
                .to_account_metas(None),
            data: verifier::instruction::Lift { validators: validators.clone() }.data(),
        }],
        payer,
        &[],
    )?;
    ok(&format!("verifier.lift ({} validators)", validators.len()));
    println!("  config    {config}");
    Ok(())
}

// ── 3. the consumer factory ─────────────────────────────────────────────────

/// `init_factory`, binding the consumer to the deployed verifier. Owner starts
/// as the deployer; hand it over with `set-owner`.
pub fn consumer(rpc: &Rpc, payer: &Keypair) -> Result<()> {
    let programs = Programs::load()?;
    let factory = chain::val_factory(&programs.val);
    if rpc.exists(&factory) {
        ok("consumer factory already initialized");
        println!("  factory   {factory}");
        return Ok(());
    }

    rpc.send(
        &[Instruction {
            program_id: programs.val,
            accounts: uscribe_single_val_consumer::accounts::InitFactory {
                factory,
                verifier_program: programs.verifier,
                verifier_config: chain::verifier_config(&programs.verifier),
                router_program: programs.router,
                payer: payer.pubkey(),
                program: programs.val,
                program_data: rpc::program_data_address(&programs.val),
                verifier_program_data: rpc::program_data_address(&programs.verifier),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_consumer::instruction::InitFactory {
                owner: payer.pubkey(),
            }
            .data(),
        }],
        payer,
        &[],
    )?;
    ok("val.init_factory (owner = deployer; minting is permissionless)");
    println!("  factory   {factory}");
    Ok(())
}

// ── 4. the router factory ───────────────────────────────────────────────────

/// `init_factory` for the router factory. Owner starts as the deployer; hand it
/// over with `set-owner`.
pub fn router(rpc: &Rpc, payer: &Keypair) -> Result<()> {
    let programs = Programs::load()?;
    let factory = chain::router_factory(&programs.router);
    if rpc.exists(&factory) {
        ok("router factory already initialized");
        println!("  factory   {factory}");
        return Ok(());
    }

    rpc.send(
        &[Instruction {
            program_id: programs.router,
            accounts: uscribe_single_val_router::accounts::InitFactory {
                factory,
                payer: payer.pubkey(),
                program: programs.router,
                program_data: rpc::program_data_address(&programs.router),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::InitFactory {
                owner: payer.pubkey(),
            }
            .data(),
        }],
        payer,
        &[],
    )?;
    ok("router.init_factory (owner = deployer; minting is permissionless)");
    println!("  factory   {factory}");
    Ok(())
}

// ── 5. ownership handover ───────────────────────────────────────────────────

#[derive(Args)]
pub struct SetOwnerArgs {
    /// verifier | consumer | router
    #[arg(long)]
    program: String,
    /// Usually a Squads vault.
    #[arg(long)]
    new_owner: String,
}

/// Hands a program's owner role over, signed by the *current* owner — a
/// deployment step, not a governed action. Once the vault owns it, further
/// changes go through Squads.
pub fn set_owner(rpc: &Rpc, payer: &Keypair, args: SetOwnerArgs) -> Result<()> {
    let programs = Programs::load()?;
    let new_owner = Pubkey::from_str(&args.new_owner)?;

    let ix = match args.program.as_str() {
        "verifier" => Instruction {
            program_id: programs.verifier,
            accounts: verifier::accounts::OwnerOnly {
                config: chain::verifier_config(&programs.verifier),
                authority: payer.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::SetOwner { new_owner }.data(),
        },
        "consumer" => Instruction {
            program_id: programs.val,
            accounts: uscribe_single_val_consumer::accounts::SetOwner {
                factory: chain::val_factory(&programs.val),
                authority: payer.pubkey(),
            }
            .to_account_metas(None),
            data: uscribe_single_val_consumer::instruction::SetOwner { new_owner }.data(),
        },
        "router" => Instruction {
            program_id: programs.router,
            accounts: uscribe_single_val_router::accounts::SetOwner {
                factory: chain::router_factory(&programs.router),
                authority: payer.pubkey(),
            }
            .to_account_metas(None),
            data: uscribe_single_val_router::instruction::SetOwner { new_owner }.data(),
        },
        other => bail!("unknown program {other} (expected verifier | consumer | router)"),
    };

    rpc.send(&[ix], payer, &[])?;
    ok(&format!("{} owner is now {new_owner}", args.program));
    Ok(())
}

// ── status ──────────────────────────────────────────────────────────────────

/// Prints what is deployed and who holds every role — the check to run after
/// the runbook, and before handing upgrade authority over.
pub fn status(rpc: &Rpc) -> Result<()> {
    let programs = Programs::load()?;
    println!("programs");
    for (name, id) in [
        ("verifier", programs.verifier),
        ("consumer", programs.val),
        ("router", programs.router),
    ] {
        let deployed = if rpc.exists(&id) { "deployed" } else { "MISSING" };
        let authority = rpc::upgrade_authority(rpc, &id)
            .map(|a| a.map_or("none (immutable)".to_string(), |k| k.to_string()))
            .unwrap_or_else(|_| "unknown".to_string());
        println!("  {name:<9} {id}  [{deployed}, upgrade authority {authority}]");
    }

    println!("\nroles");
    let config = chain::verifier_config(&programs.verifier);
    if rpc.exists(&config) {
        let data = rpc.account_data(&config)?;
        // zero-copy layout: discriminator ++ validators[256][20] ++ owner ++ bar ++ bump
        let at = 8 + 256 * 20;
        let owner = Pubkey::try_from(&data[at..at + 32])?;
        println!("  verifier owner      {owner}  (bar {})", data[at + 32]);
    } else {
        println!("  verifier            not initialized");
    }

    let factory = chain::val_factory(&programs.val);
    if rpc.exists(&factory) {
        let f: uscribe_single_val_consumer::Factory = rpc.fetch(&factory)?;
        println!("  consumer owner      {}", f.owner);
    } else {
        println!("  consumer factory    not initialized");
    }

    let router_factory = chain::router_factory(&programs.router);
    if rpc.exists(&router_factory) {
        let f: uscribe_single_val_router::Factory = rpc.fetch(&router_factory)?;
        println!("  router owner        {}", f.owner);
    } else {
        println!("  router factory      not initialized");
    }
    Ok(())
}

//------------------------------------------------------------------------------
// Program deployment

/// Deploys the three programs from `target/deploy`, signing as the resolved
/// deployer.
///
/// Shells out to `solana program deploy`: writing a buffer, chunking the ELF and
/// recovering from a partial upload is exactly the kind of thing not worth
/// reimplementing.
pub fn programs(rpc_url: &str, keypair: &str, repo: &Path) -> Result<()> {
    for name in ["verifier", "uscribe_single_val_consumer", "uscribe_single_val_router"] {
        println!("  deploying {name}");
        let status = Command::new("solana")
            .args(["program", "deploy"])
            .arg(repo.join(format!("target/deploy/{name}.so")))
            .arg("--program-id")
            .arg(repo.join(format!("target/deploy/{name}-keypair.json")))
            .args(["-u", rpc_url, "-k", keypair])
            .status()
            .context("running `solana program deploy` (is the CLI on PATH?)")?;
        if !status.success() {
            bail!("deploying {name} failed with {status}");
        }
    }
    ok("all three programs deployed");
    Ok(())
}

#[derive(Args)]
pub struct UpgradeAuthorityArgs {
    /// The new upgrade authority — the governance vault.
    #[arg(long)]
    new_authority: String,
}

/// Hands every program's upgrade authority over. Do this **last**: the
/// bootstrap instructions require the deployer to still hold it.
pub fn upgrade_authority(
    rpc_url: &str,
    keypair: &str,
    args: UpgradeAuthorityArgs,
) -> Result<()> {
    let new = Pubkey::from_str(&args.new_authority)?;
    for name in ["verifier", "uscribe_single_val_consumer", "uscribe_single_val_router"] {
        let id = rpc::program_id(name)?;
        println!("  {name} -> {new}");
        let status = Command::new("solana")
            .args(["program", "set-upgrade-authority"])
            .arg(id.to_string())
            .args(["--new-upgrade-authority", &new.to_string()])
            // The vault cannot sign, so the CLI's proof-of-ownership check has to
            // be waived; `status` is what verifies the authority landed.
            .arg("--skip-new-upgrade-authority-signer-check")
            .args(["-u", rpc_url, "-k", keypair])
            .status()
            .context("running `solana program set-upgrade-authority`")?;
        if !status.success() {
            bail!("transferring {name} upgrade authority failed with {status}");
        }
    }
    ok("upgrade authorities transferred");
    Ok(())
}
