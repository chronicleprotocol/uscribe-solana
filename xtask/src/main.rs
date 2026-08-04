//! Everything you run against this repo: building the programs, running the
//! tests, and deploying.
//!
//! Invoked through the alias in `.cargo/config.toml`, so no separate binary to
//! install:
//!
//! ```text
//! # development
//! cargo xtask build            # SBPF v3 -> target/deploy (what validators accept)
//! cargo xtask build --arch v0  # SBPF v0 -> target/litesvm-deploy (what LiteSVM loads)
//! cargo xtask test             # v0 artifacts, then the whole test suite
//! cargo xtask idl              # IDLs, which also type-check the idl-build path
//! cargo xtask localnet         # throwaway validator + deploy + end-to-end
//!
//! # deployment — see docs/Deployment.md for the order
//! cargo xtask deploy-multisig --members <K1>,<K2> --threshold 1 --time-lock 0
//! cargo xtask init-verifier --bar 13 --validators 0x…,0x…
//! cargo xtask init-consumer
//! cargo xtask init-router
//! cargo xtask set-owner --program verifier --new-owner <VAULT>
//! cargo xtask status
//! ```
//!
//! Deployment covers bring-up only. Everything after it — creating feeds and
//! routes, retargeting, rotating roles, upgrading programs — is a governance
//! action executed through Squads against the vault, so it has no code here.

use anyhow::Result;
use clap::{Parser, Subcommand};

mod chain;
mod cmd;
mod dev;
mod rpc;
mod squads;

#[derive(Parser)]
#[command(name = "xtask", about = "Build, test and deploy uscribe-solana", version)]
struct Cli {
    /// Cluster RPC endpoint. Only used by the deployment commands.
    #[arg(long, env = "RPC_URL", default_value = "http://127.0.0.1:8899", global = true)]
    rpc_url: String,

    /// Payer / deployer keypair (defaults to the Solana CLI wallet).
    #[arg(long, env = "DEPLOYER_KEYPAIR", global = true)]
    keypair: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    // ── development ─────────────────────────────────────────────────────────
    /// Build the programs' SBPF artifacts.
    Build {
        #[arg(long, value_enum, default_value_t = dev::Arch::V3)]
        arch: dev::Arch,
    },
    /// Build v0 artifacts, then run the whole test suite against them.
    Test {
        /// Reuse whatever is already in target/litesvm-deploy.
        #[arg(long)]
        skip_build: bool,
    },
    /// Build the IDLs. Also the only thing that type-checks the `idl-build`
    /// feature path, which can break independently of a normal build.
    Idl,
    /// Boot a throwaway validator, deploy, and run the end-to-end test.
    Localnet {
        #[arg(long)]
        skip_build: bool,
    },

    // ── deployment ──────────────────────────────────────────────────────────
    /// Create a Squads multisig; prints the vault to use as owner.
    DeployMultisig(cmd::deploy::MultisigArgs),
    /// Initialize the verifier and lift its validator set.
    InitVerifier(cmd::deploy::VerifierArgs),
    /// Initialize the consumer factory, binding it to the verifier.
    InitConsumer,
    /// Initialize the router factory.
    InitRouter,
    /// Hand a program's owner role over (signed by the current owner).
    SetOwner(cmd::deploy::SetOwnerArgs),
    /// Show what is deployed and who holds every role.
    Status,
    /// Smoke test against a running validator: feed, poke, read, offboard.
    E2e(cmd::e2e::Args),
    /// Read a feed through its route, with no program call.
    Read(cmd::read::Args),
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let repo = dev::repo_root()?;
    std::env::set_current_dir(&repo)?;

    // Development commands touch no cluster, so they must not require a wallet.
    match cli.command {
        Command::Build { arch } => return dev::build(&repo, arch),
        Command::Test { skip_build } => return dev::test(&repo, skip_build),
        Command::Idl => return dev::idl(&repo),
        Command::Localnet { skip_build } => return dev::localnet(&repo, skip_build),
        _ => {}
    }

    let rpc = rpc::Rpc::new(&cli.rpc_url);
    let payer = rpc::load_keypair(&cli.keypair.unwrap_or_else(rpc::default_keypair_path))?;

    match cli.command {
        Command::DeployMultisig(args) => cmd::deploy::multisig(&rpc, &payer, args),
        Command::InitVerifier(args) => cmd::deploy::verifier(&rpc, &payer, args),
        Command::InitConsumer => cmd::deploy::consumer(&rpc, &payer),
        Command::InitRouter => cmd::deploy::router(&rpc, &payer),
        Command::SetOwner(args) => cmd::deploy::set_owner(&rpc, &payer, args),
        Command::Status => cmd::deploy::status(&rpc),
        Command::E2e(args) => cmd::e2e::run(&rpc, &payer, args),
        Command::Read(args) => cmd::read::run(&rpc, args),
        // Handled above; listed so a new development command cannot be
        // forgotten here.
        Command::Build { .. } | Command::Test { .. } | Command::Idl | Command::Localnet { .. } => {
            unreachable!("development commands return early")
        }
    }
}
