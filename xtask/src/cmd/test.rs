//! `cargo xtask test`

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::cmd::build;
use crate::process;

/// Builds the programs, then runs the whole suite against what it built.
///
/// The suite loads the artifacts from `target/deploy`, so a build has to come
/// first or the tests run against whatever was left there.
///
/// Arguments:
/// * `skip_build` - Reuse what is in `target/deploy` already.
/// * `forwarded` - Handed to the test harness after a `--`.
///
/// Fails if:
/// * The build fails
/// * Any test fails
pub fn run(repo: &Path, skip_build: bool, forwarded: &[String]) -> Result<()> {
    if !skip_build {
        build::run(repo)?;
    }

    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(repo)
        .args(["test", "--workspace", "--no-fail-fast"]);
    if !forwarded.is_empty() {
        cargo.arg("--").args(forwarded);
    }
    process::run(&mut cargo, "running the test suite")
}
