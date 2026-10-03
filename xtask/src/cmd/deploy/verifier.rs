//! `cargo xtask deploy verifier`

use std::path::Path;

use anyhow::Result;

use super::DeployArgs;

/// Deploys the verifier.
pub fn run(repo: &Path, args: &DeployArgs) -> Result<()> {
    super::deploy(repo, args, &["verifier"])
}
