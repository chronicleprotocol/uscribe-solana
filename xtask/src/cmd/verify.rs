//! `cargo xtask verify`

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::manifest::{self, Tool};
use crate::process;
use crate::programs;

/// Builds each onchain program and prints its hash.
///
/// A program built on a developer's machine carries that machine's paths and
/// toolchain, so its bytes are correct but cannot be compared with anyone
/// else's. `solana-verify` builds in an image pinned by digest, which makes
/// the bytes the same everywhere and the hash worth publishing.
///
///
/// Fails if:
/// * The repository or this machine is not set up for the pinned toolchain
/// * A program fails to build
pub fn run(repo: &Path, store_hashes: Option<PathBuf>) -> Result<()> {
    let manifest = manifest::load(repo)?;
    manifest
        .toolchain
        .check_machine_setup(&[Tool::Rust, Tool::Agave, Tool::SolanaVerify])?;

    let mut lines = Vec::new();
    for entry in &manifest.programs {
        process::run(
            Command::new("solana-verify").current_dir(repo).args([
                "build",
                "--library-name",
                entry.lib(),
                "--arch",
                &manifest.toolchain.sbpf_arch,
            ]),
            &format!("verifying {}", entry.name),
        )?;

        let artifact = programs::artifacts_dir(repo).join(&entry.artifact);
        let line = format!("{} {} {}", entry.name, entry.id, hash(&artifact)?);
        println!("{line}");
        lines.push(line);
    }

    if let Some(path) = store_hashes {
        lines.push(String::new());
        std::fs::write(&path, lines.join("\n"))
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// The hash of the program's artifact.
fn hash(artifact: &Path) -> Result<String> {
    let bytes =
        std::fs::read(artifact).with_context(|| format!("reading {}", artifact.display()))?;
    let end = bytes.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    Ok(format!("{:x}", Sha256::digest(&bytes[..end])))
}
