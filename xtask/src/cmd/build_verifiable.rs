//! `cargo xtask build-verifiable`

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::manifest::{self, Tool};

/// Builds each onchain program repeatably and prints its hash.
///
/// Fails if:
/// * The repository or this machine is not set up for the pinned toolchain
/// * A program fails to build
pub fn run(repo: &Path, store_hashes: Option<PathBuf>) -> Result<()> {
    let manifest = manifest::load(repo)?;
    manifest
        .toolchain
        .check_machine_setup(&[Tool::Rust, Tool::SolanaVerify])?;

    let mut lines = Vec::new();
    for entry in &manifest.programs {
        let hash = entry.build_verifiable(repo, &manifest.toolchain)?;
        let line = format!("{} {} {hash}", entry.name, entry.id);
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
