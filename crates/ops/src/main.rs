//! uScribe Solana deployment tooling.
//!
//! Deployment only: create a multisig, initialize each program, hand the
//! owner roles over. Ongoing management (retargeting routes, rotating roles,
//! upgrading programs) runs through Squads against the vault, so it has no
//! code here. `docs/Deployment.md` walks through the steps in order.

use anyhow::Result;
use clap::{Parser, Subcommand};

mod chain;
mod cmd;
mod rpc;
mod squads;

#[derive(Parser)]
#[command(name = "uscribe-ops", about, version)]
struct Cli {
    /// Cluster RPC endpoint.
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
    /// Create a Squads multisig; prints the vault to use as owner.
    DeployMultisig(cmd::deploy::MultisigArgs),
    /// Initialize the verifier and lift its validator set.
    InitVerifier(cmd::deploy::VerifierArgs),
    /// Initialize the consumer factory, binding it to the verifier.
    InitConsumer(cmd::deploy::ConsumerArgs),
    /// Initialize the router factory.
    InitRouter(cmd::deploy::RouterArgs),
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
    let rpc = rpc::Rpc::new(&cli.rpc_url);
    let keypair_path = cli.keypair.unwrap_or_else(rpc::default_keypair_path);
    let payer = rpc::load_keypair(&keypair_path)?;

    match cli.command {
        Command::DeployMultisig(args) => cmd::deploy::multisig(&rpc, &payer, args),
        Command::InitVerifier(args) => cmd::deploy::verifier(&rpc, &payer, args),
        Command::InitConsumer(args) => cmd::deploy::consumer(&rpc, &payer, args),
        Command::InitRouter(args) => cmd::deploy::router(&rpc, &payer, args),
        Command::SetOwner(args) => cmd::deploy::set_owner(&rpc, &payer, args),
        Command::Status => cmd::deploy::status(&rpc),
        Command::E2e(args) => cmd::e2e::run(&rpc, &payer, args),
        Command::Read(args) => cmd::read::run(&rpc, args),
    }
}
