//! Running the commands xtask shells out to.

use std::process::Command;

use anyhow::{bail, Context, Result};

/// Env vars exported by Cargo when running xtask. These need to be removed so
/// buidl-sbf resolves its own toolchain.
const INHERITED_CARGO_VARS: [&str; 6] = [
    "RUSTUP_TOOLCHAIN",
    "RUSTC",
    "RUSTDOC",
    "RUSTC_WRAPPER",
    "CARGO",
    "CARGO_MAKEFLAGS",
];

/// Runs `cmd` to completion, with this process's cargo environment removed.
pub fn run(cmd: &mut Command) -> Result<()> {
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

/// Announces what the command is about to do.
pub fn step(msg: &str) {
    println!(">> {msg}");
}
