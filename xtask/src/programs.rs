//! Finding the programs in the workspace.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// A program this repository builds.
pub struct Program {
    /// The directory holding its manifest, relative to the repository root.
    pub dir: PathBuf,
    /// The `[lib]` name, which is also the `.so` stem.
    pub lib: String,
    /// Whether it goes onchain, or is only built for the test suite.
    pub onchain: bool,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    crate_types: Vec<String>,
}

/// Every workspace member that builds a loadable program.
///
/// A program under `programs/` goes onchain. One anywhere else, which in
/// practice means `tests/`, is built for the test suite alone.
pub fn all(repo: &Path) -> Result<Vec<Program>> {
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(repo)
        .output()
        .context("running cargo metadata")?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed, {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let metadata: Metadata =
        serde_json::from_slice(&out.stdout).context("parsing cargo metadata")?;

    let mut found: Vec<Program> = metadata
        .packages
        .iter()
        .filter_map(|package| {
            let target = package
                .targets
                .iter()
                .find(|t| t.crate_types.iter().any(|c| c == "cdylib"))?;
            let dir = package
                .manifest_path
                .parent()?
                .strip_prefix(&metadata.workspace_root)
                .ok()?
                .to_path_buf();
            Some(Program {
                onchain: dir.starts_with("programs"),
                lib: target.name.clone(),
                dir,
            })
        })
        .collect();

    found.sort_by(|a, b| (!a.onchain, &a.dir).cmp(&(!b.onchain, &b.dir)));
    Ok(found)
}
