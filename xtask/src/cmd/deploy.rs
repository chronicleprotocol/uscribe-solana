//! Deployment steps
//!
//! A command is safe to repeat where it can be. The programs refuse a second
//! start, and `set-owner` does nothing when the owner is already set.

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

//------------------------------------------------------------------------------
// Shared Parsing

fn parse_keys(list: &str) -> Result<Vec<Pubkey>> {
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Pubkey::from_str(s).map_err(Into::into))
        .collect()
}

/// Validator addresses from a list with commas between. Two addresses in the
/// same registry slot fail. The slot is `addr[0]`.
fn parse_validators(list: &str) -> Result<Vec<[u8; 20]>> {
    let hexes: Vec<String> = list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if hexes.is_empty() {
        bail!("--validators is empty");
    }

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
    if !s.len().is_multiple_of(2) {
        bail!("odd-length hex string");
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(Into::into))
        .collect()
}

//------------------------------------------------------------------------------
// 1. The Multisig

#[derive(Args)]
pub struct MultisigArgs {
    /// The member keys, with commas between. The deployer is not a member.
    #[arg(long, env = "MEMBERS")]
    pub members: String,
    /// The number of approvals an execution needs.
    #[arg(long, env = "THRESHOLD", default_value_t = 1)]
    pub threshold: u16,
    /// The seconds between an approval and an execution.
    #[arg(long, env = "TIME_LOCK", default_value_t = 0)]
    pub time_lock: u32,
}

/// Makes a Squads multisig and prints its vault. Each role and each upgrade
/// authority must point to that address.
pub fn multisig(rpc: &Rpc, payer: &Keypair, args: MultisigArgs) -> Result<Pubkey> {
    let members = parse_keys(&args.members)?;
    if members.is_empty() {
        bail!("--members must list at least one pubkey");
    }
    if args.threshold as usize > members.len() {
        bail!(
            "threshold {} exceeds {} members",
            args.threshold,
            members.len()
        );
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
    println!("  vault     {vault}   <- use this as owner and upgrade authority");
    println!("  createKey {}", create_key.pubkey());
    Ok(vault)
}

//------------------------------------------------------------------------------
// 2. The Verifier

#[derive(Args)]
pub struct VerifierArgs {
    /// The number of signatures a poke needs.
    #[arg(long, env = "BAR", default_value_t = 1)]
    pub bar: u8,
    /// The validator addresses, 20 bytes each, in hex, with commas between.
    #[arg(long, env = "VALIDATORS")]
    pub validators: String,
}

/// Calls `initialize` with the deployer as owner, then `lift`. Give the owner
/// role to the vault after that, with `set-owner`.
pub fn verifier(rpc: &Rpc, payer: &Keypair, args: VerifierArgs) -> Result<()> {
    let programs = Programs::load()?;
    let validators = parse_validators(&args.validators)?;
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
        ok(&format!(
            "verifier.initialize (owner = deployer, bar = {})",
            args.bar
        ));
    }

    rpc.send(
        &[Instruction {
            program_id: programs.verifier,
            accounts: verifier::accounts::OwnerOnly {
                config,
                authority: payer.pubkey(),
            }
            .to_account_metas(None),
            data: verifier::instruction::Lift {
                validators: validators.clone(),
            }
            .data(),
        }],
        payer,
        &[],
    )?;
    ok(&format!("verifier.lift ({} validators)", validators.len()));
    println!("  config    {config}");
    Ok(())
}

//------------------------------------------------------------------------------
// 3. The Consumer Factory
/// Calls `init_factory` and binds the consumer to the verifier. The deployer
/// is the first owner. Give the role away with `set-owner`.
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

//------------------------------------------------------------------------------
// 4. The Router Factory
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

//------------------------------------------------------------------------------
// 5. Ownership Handover

#[derive(Args)]
pub struct SetOwnerArgs {
    /// One of: verifier, consumer, router.
    #[arg(long)]
    pub program: String,
    /// The new owner. Use a Squads vault.
    #[arg(long)]
    pub new_owner: String,
}

/// Gives a program's owner role away. The current owner signs. This is a
/// deployment step, not a governed action. After the vault holds the role,
/// each change goes through Squads.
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

//------------------------------------------------------------------------------
// Status
/// What `status` found. It prints this and returns it, thus a test can make
/// assertions on the data a user reads.
#[derive(Debug)]
pub struct Status {
    pub verifier_owner: Option<Pubkey>,
    pub bar: Option<u8>,
    pub consumer_owner: Option<Pubkey>,
    pub router_owner: Option<Pubkey>,
    pub upgrade_authorities: Vec<(String, Option<Pubkey>)>,
}

/// Prints what is on chain and who holds each role. Run it after the runbook,
/// and before you give the upgrade authority away.
pub fn status(rpc: &Rpc) -> Result<Status> {
    let programs = Programs::load()?;
    let mut out = Status {
        verifier_owner: None,
        bar: None,
        consumer_owner: None,
        router_owner: None,
        upgrade_authorities: vec![],
    };
    println!("programs");
    for (name, id) in [
        ("verifier", programs.verifier),
        ("consumer", programs.val),
        ("router", programs.router),
    ] {
        let deployed = if rpc.exists(&id) {
            "deployed"
        } else {
            "MISSING"
        };
        let found = rpc::upgrade_authority(rpc, &id).unwrap_or(None);
        out.upgrade_authorities.push((name.to_string(), found));
        let authority = found.map_or("none (immutable)".to_string(), |k| k.to_string());
        println!("  {name:<9} {id}  [{deployed}, upgrade authority {authority}]");
    }

    println!("\nroles");
    let config = chain::verifier_config(&programs.verifier);
    if rpc.exists(&config) {
        let data = rpc.account_data(&config)?;
        // zero-copy layout: discriminator ++ validators[256][20] ++ owner ++ bar ++ bump
        let at = 8 + 256 * 20;
        let owner = Pubkey::try_from(&data[at..at + 32])?;
        out.verifier_owner = Some(owner);
        out.bar = Some(data[at + 32]);
        println!("  verifier owner      {owner}  (bar {})", data[at + 32]);
    } else {
        println!("  verifier            not initialized");
    }

    let factory = chain::val_factory(&programs.val);
    if rpc.exists(&factory) {
        let f: uscribe_single_val_consumer::Factory = rpc.fetch(&factory)?;
        out.consumer_owner = Some(f.owner);
        println!("  consumer owner      {}", f.owner);
    } else {
        println!("  consumer factory    not initialized");
    }

    let router_factory = chain::router_factory(&programs.router);
    if rpc.exists(&router_factory) {
        let f: uscribe_single_val_router::Factory = rpc.fetch(&router_factory)?;
        out.router_owner = Some(f.owner);
        println!("  router owner        {}", f.owner);
    } else {
        println!("  router factory      not initialized");
    }
    Ok(out)
}

//------------------------------------------------------------------------------
// Program Deployment

/// Deploys the three programs from `target/deploy`, signing as the resolved
/// deployer.
///
/// Shells out to `solana program deploy`: writing a buffer, chunking the ELF and
/// recovering from a partial upload is exactly the kind of thing not worth
/// reimplementing.
pub fn programs(rpc_url: &str, keypair: &str, repo: &Path) -> Result<()> {
    let declared = Programs::declared(repo)?;
    for (name, expected_id) in [
        ("verifier", declared.verifier),
        ("uscribe_single_val_consumer", declared.val),
        ("uscribe_single_val_router", declared.router),
    ] {
        let keypair_id = rpc::program_id(name)?;
        if keypair_id != expected_id {
            bail!(
                "target/deploy/{name}-keypair.json has id {keypair_id}, but the program declares \
                 {expected_id}; use the matching deployment keypair"
            );
        }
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
    /// The new upgrade authority. Use the governance vault.
    #[arg(long)]
    new_authority: String,
}

/// Hands every program's upgrade authority over. Do this **last**: the
/// bootstrap instructions require the deployer to still hold it.
pub fn upgrade_authority(rpc_url: &str, keypair: &str, args: UpgradeAuthorityArgs) -> Result<()> {
    let new = Pubkey::from_str(&args.new_authority)?;
    let programs = Programs::load()?;
    for (name, id) in [
        ("verifier", programs.verifier),
        ("uscribe_single_val_consumer", programs.val),
        ("uscribe_single_val_router", programs.router),
    ] {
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
