//! `cargo xtask deploy single_val`

use std::path::Path;

use anyhow::Result;

use super::DeployArgs;

/// Deploys the single_val router and consumer.
pub fn run(repo: &Path, args: &DeployArgs) -> Result<()> {
    super::deploy(repo, args, &["single_val_router", "single_val_consumer"])
}
