//! `cargo xtask toolchain`

use std::path::Path;

use anyhow::Result;

use crate::manifest;

/// Prints the pinned versions, one `KEY=VALUE` per line.
///
/// That is the format GitHub reads from `GITHUB_ENV`, so a workflow installs
/// and keys its caches off the same values the repository pins rather than
/// repeating them.
///
/// Fails if:
/// * The repository is not set up for the pinned toolchain
pub fn run(repo: &Path) -> Result<()> {
    let t = manifest::load(repo)?.toolchain;
    println!("RUST={}", t.rust);
    println!("AGAVE={}", t.agave);
    println!("BUILD_SBF={}", t.build_sbf);
    println!("PLATFORM_TOOLS={}", t.platform_tools);
    println!("ANCHOR={}", t.anchor);
    println!("SOLANA_VERIFY={}", t.solana_verify);
    println!("SBPF_ARCH={}", t.sbpf_arch);
    Ok(())
}
