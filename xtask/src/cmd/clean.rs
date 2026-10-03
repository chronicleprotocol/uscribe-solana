//! `cargo xtask clean`

use std::path::Path;

use anyhow::{Context, Result};

use crate::process::step;

/// What `build` writes, which is everything `clean` removes.
const BUILT: [&str; 2] = ["target/deploy", "target/sbf"];

/// Removes what `build` wrote, leaving the rest of `target` alone.
///
/// `cargo clean` takes the host-side cache with it, which is slow to rebuild.
/// This takes only the SBF artifacts, so the next build starts fresh without
/// paying for that.
///
/// Fails if:
/// * A directory is there but cannot be removed
pub fn run(repo: &Path) -> Result<()> {
    for dir in BUILT {
        let path = repo.join(dir);
        if !path.exists() {
            continue;
        }
        step(&format!("removing {dir}"));
        std::fs::remove_dir_all(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}
