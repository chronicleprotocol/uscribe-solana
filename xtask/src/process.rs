//! Running the commands xtask shells out to, and announcing each one.
//!
//! Progress goes to stderr and a command's result goes to stdout, so a result
//! can be redirected on its own.

use std::process::Command;

use anyhow::{bail, Context, Result};

/// Env vars exported by Cargo when running xtask. These need to be removed so
/// build-sbf resolves its own toolchain.
const INHERITED_CARGO_VARS: [&str; 6] = [
    "RUSTUP_TOOLCHAIN",
    "RUSTC",
    "RUSTDOC",
    "RUSTC_WRAPPER",
    "CARGO",
    "CARGO_MAKEFLAGS",
];

/// Announces `doing`, then runs `cmd` to completion with this process's
/// cargo environment removed.
///
/// Every command xtask shells out to goes through here, so none of them runs
/// unannounced. A probe that only reads a version calls [`Command::output`]
/// itself and stays quiet.
pub fn run(cmd: &mut Command, doing: &str) -> Result<()> {
    step(doing);
    for var in INHERITED_CARGO_VARS {
        cmd.env_remove(var);
    }
    let status = cmd
        .status()
        .with_context(|| format!("running {:?}", cmd.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        bail!("{:?} failed with {status}", cmd.get_program())
    }
}

/// Announces a step that runs no command of its own.
pub fn step(doing: &str) {
    eprintln!(">> {doing}");
}
