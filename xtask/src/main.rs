//! Scripts for building, testing and deploying the uscribe-solana programs.
//!
//! See https://github.com/matklad/cargo-xtask.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod cmd;
mod manifest;
mod process;
mod programs;

#[derive(Parser)]
#[command(author, version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build the programs' SBPF artifacts into `target/deploy`.
    Build,
    /// Build the programs' SBPF artifacts into `target/deploy` in a reproducible way.
    BuildVerifiable {
        /// Store program hashes in file.
        #[arg(long, value_name = "PATH")]
        store_hashes: Option<PathBuf>,
    },
    /// Remove what `build` wrote, keeping the rest of `target`.
    Clean,
    /// Deploy programs to a cluster.
    Deploy {
        #[command(subcommand)]
        target: cmd::deploy::Target,
    },
    /// Build the IDL for each onchain program.
    Idl,
    /// Show a cluster's current deployment and configuration status.
    Status {
        /// The cluster to ask.
        #[arg(long, env = "RPC_URL", value_name = "URL")]
        rpc_url: String,
    },
    /// Print the pinned versions, one `KEY=VALUE` per line.
    Toolchain,
    /// Run the whole test suite against a fresh built.
    Test {
        /// Reuse what is in `target/deploy` already.
        #[arg(long)]
        skip_build: bool,
        /// Handed to the test harness, after a `--`.
        #[arg(last = true)]
        forwarded: Vec<String>,
    },
}

/// The repository root, which is the workspace this crate sits in.
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits in the workspace root")
        .to_path_buf()
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Build => cmd::build::run(&repo()),
        Command::Clean => cmd::clean::run(&repo()),
        Command::Deploy { target } => cmd::deploy::run(&repo(), &target),
        Command::Idl => cmd::idl::run(&repo()),
        Command::BuildVerifiable { store_hashes } => {
            cmd::build_verifiable::run(&repo(), store_hashes)
        }
        Command::Status { rpc_url } => cmd::status::run(&repo(), &rpc_url),
        Command::Toolchain => cmd::toolchain::run(&repo()),
        Command::Test {
            skip_build,
            forwarded,
        } => cmd::test::run(&repo(), skip_build, &forwarded),
    }
}
