//! `cargo xtask idl`

use std::path::Path;

use anyhow::Result;

use crate::manifest::{self, Tool};
use crate::programs;

/// Builds an IDL for each onchain program.
///
/// Fails if:
/// * The repository or this machine is not set up for the pinned toolchain
/// * Anchor cannot build an IDL for a program
pub fn run(repo: &Path) -> Result<()> {
    let manifest = manifest::load(repo)?;
    manifest
        .toolchain
        .check_machine_setup(&[Tool::Rust, Tool::Agave, Tool::Anchor])?;

    for program in programs::all(repo)?.iter().filter(|p| p.onchain) {
        program.build_idl(repo)?;
    }
    Ok(())
}
