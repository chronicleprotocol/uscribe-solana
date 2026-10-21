//! `cargo xtask status`

use std::path::Path;

use anchor_lang::prelude::Pubkey;
use anchor_lang::AnchorDeserialize;
use anyhow::{Context, Result};
use solana_client::rpc_client::RpcClient;
use solana_commitment_config::CommitmentConfig;
use solana_loader_v3_interface::state::UpgradeableLoaderState;
use solana_sdk_ids::bpf_loader_upgradeable;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_router as router;
use uscribe_verifier::VerifierConfig;

use crate::manifest;

/// The column every name is padded to.
const W: usize = 20;

/// Prints a cluster's current deployment and configuration status.
///
/// Arguments:
/// * `url` - The cluster to ask
///
/// Fails if:
/// * The repository is not set up for the pinned toolchain
/// * The cluster cannot be reached
pub fn run(repo: &Path, url: &str) -> Result<()> {
    let manifest = manifest::load(repo)?;
    let rpc = RpcClient::new(url.to_string());

    let mut programs = Vec::new();
    for entry in &manifest.programs {
        let id: Pubkey = entry
            .id
            .parse()
            .context("a manifest id is not an address")?;
        let deployed = account(&rpc, &id)?.is_some();
        let authority = if deployed {
            upgrade_authority(&rpc, &id)?
        } else {
            None
        };
        programs.push((&entry.name, id, deployed, authority));
    }

    println!("programs");
    for (name, id, deployed, _) in &programs {
        let state = if *deployed {
            "deployed"
        } else {
            "not deployed"
        };
        println!("  {name:<W$} {id}  {state}");
    }

    println!("\nupgrade authorities");
    for (name, _, deployed, authority) in &programs {
        let holder = match (deployed, authority) {
            (false, _) => "not deployed".to_string(),
            (true, None) => "frozen".to_string(),
            (true, Some(key)) => key.to_string(),
        };
        println!("  {name:<W$} {holder}");
    }

    println!("\nverifier configuration");
    match account(&rpc, &VerifierConfig::find_pda().0)? {
        Some(data) => {
            let config: VerifierConfig = *bytemuck::from_bytes(&data[8..]);
            let lifted = config
                .validators
                .iter()
                .filter(|v| **v != [0u8; 20])
                .count();
            println!("  {:<W$} {}", "authority", config.authority);
            println!("  {:<W$} {} of {lifted}", "security", config.bar);
        }
        None => println!("  not initialized"),
    }

    println!("\nsingle_val consumer factory");
    match account(&rpc, &consumer::ConsumerFactory::find_pda().0)? {
        Some(_) => println!("  initialized"),
        None => println!("  not initialized"),
    }

    println!("\nsingle_val router factory");
    match account(&rpc, &router::RouterFactory::find_pda().0)? {
        Some(data) => {
            let factory = router::RouterFactory::deserialize(&mut &data[8..])?;
            println!("  {:<W$} {}", "authority", factory.authority);
        }
        None => println!("  not initialized"),
    }
    Ok(())
}

/// The data of `key`, or nothing when the cluster does not hold it.
///
/// A cluster that cannot be reached is an error rather than nothing, or the
/// report would read the same as one where nothing is deployed.
fn account(rpc: &RpcClient, key: &Pubkey) -> Result<Option<Vec<u8>>> {
    let response = rpc
        .get_account_with_commitment(key, CommitmentConfig::confirmed())
        .with_context(|| format!("asking the cluster for {key}"))?;
    Ok(response.value.map(|account| account.data))
}

/// Who may upgrade `program`, or nothing when it is frozen.
fn upgrade_authority(rpc: &RpcClient, program: &Pubkey) -> Result<Option<Pubkey>> {
    let (data_address, _bump) =
        Pubkey::find_program_address(&[program.as_ref()], &bpf_loader_upgradeable::ID);
    let Some(data) = account(rpc, &data_address)? else {
        return Ok(None);
    };
    let state: UpgradeableLoaderState =
        bincode::deserialize(&data).context("reading a ProgramData account")?;
    match state {
        UpgradeableLoaderState::ProgramData {
            upgrade_authority_address,
            ..
        } => Ok(upgrade_authority_address.map(|key| Pubkey::new_from_array(key.to_bytes()))),
        _ => Ok(None),
    }
}
