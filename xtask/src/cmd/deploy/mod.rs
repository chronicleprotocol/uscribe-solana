//! `cargo xtask deploy`

pub mod single_val;
pub mod verifier;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use clap::Subcommand;

use crate::manifest::{self, Entry, Manifest, Tool};
use crate::process;
use crate::programs;

/// What to deploy.
#[derive(Subcommand)]
pub enum Target {
    /// Deploy verifier.
    Verifier(DeployArgs),
    /// Deploy single_val router and consumer.
    #[command(name = "single_val")]
    SingleVal(DeployArgs),
}

/// The cluster a deploy goes to, and who pays for it.
#[derive(clap::Args)]
pub struct DeployArgs {
    /// The cluster to deploy to.
    #[arg(long, env = "RPC_URL", value_name = "URL")]
    rpc_url: String,
    /// The deploy wallet.
    #[arg(long, value_name = "PATH")]
    keypair: PathBuf,
}

/// Deploys the target.
pub fn run(repo: &Path, target: &Target) -> Result<()> {
    match target {
        Target::Verifier(args) => verifier::run(repo, args),
        Target::SingleVal(args) => single_val::run(repo, args),
    }
}

/// Deploys each of `names` after having verified their builds.
///
/// A program built on a developer's machine carries that machine's paths, so
/// building through [`Entry::build_verifiable`] is what makes the uploaded bytes
/// the ones an explorer can check.
///
/// Fails if:
/// * The repository or this machine is not set up for the pinned toolchain
/// * A deployment keypair is missing, or holds another address
/// * A program fails to build, or fails to upload
fn deploy(repo: &Path, args: &DeployArgs, names: &[&str]) -> Result<()> {
    let manifest = manifest::load(repo)?;
    manifest
        .toolchain
        .check_machine_setup(&[Tool::Rust, Tool::Agave, Tool::SolanaVerify])?;

    // Every keypair is checked before the first upload, so a target cannot go
    // up by halves.
    let mut planned = Vec::new();
    for entry in select(&manifest, names)? {
        planned.push((entry, deployment_keypair(repo, entry)?));
    }

    for (entry, program_keypair) in planned {
        let hash = entry.build_verifiable(repo, &manifest.toolchain)?;
        process::run(
            Command::new("solana")
                .current_dir(repo)
                .args(["program", "deploy"])
                .arg(programs::artifacts_dir(repo).join(&entry.artifact))
                .arg("--program-id")
                .arg(&program_keypair)
                .arg("--url")
                .arg(&args.rpc_url)
                .arg("--keypair")
                .arg(&args.keypair),
            &format!("deploying {} to {}", entry.name, args.rpc_url),
        )?;
        println!("{} {} {hash}", entry.name, entry.id);
    }
    Ok(())
}

/// The entries `names` asks for, in the order the manifest lists them.
fn select<'a>(manifest: &'a Manifest, names: &[&str]) -> Result<Vec<&'a Entry>> {
    let found: Vec<&Entry> = manifest
        .programs
        .iter()
        .filter(|entry| names.contains(&entry.name.as_str()))
        .collect();
    if found.len() != names.len() {
        bail!("manifest.toml does not name every program of this target");
    }
    Ok(found)
}

/// The keypair a program deploys from, once it holds the address the program
/// declares.
///
/// `cargo build-sbf` writes a fresh keypair whenever it finds none, which would
/// put the program at an address nothing references.
fn deployment_keypair(repo: &Path, entry: &Entry) -> Result<PathBuf> {
    let path = programs::artifacts_dir(repo).join(format!("{}-keypair.json", entry.lib()));
    if !path.exists() {
        bail!(
            "no deployment keypair for {} at {}",
            entry.name,
            path.display()
        );
    }

    let holds = pubkey_of(&path)?;
    if holds != entry.id {
        bail!(
            "{} holds {holds}, but {} is deployed at {}",
            path.display(),
            entry.name,
            entry.id
        );
    }
    Ok(path)
}

/// The address a keypair holds, as the Solana CLI reads it.
///
/// Asking the CLI keeps the key material out of this process, and takes
/// whichever keypair form it accepts.
fn pubkey_of(keypair: &Path) -> Result<String> {
    let out = Command::new("solana-keygen")
        .arg("pubkey")
        .arg(keypair)
        .output()
        .context("running `solana-keygen` (is it on PATH?)")?;
    if !out.status.success() {
        bail!("solana-keygen could not read {}", keypair.display());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
