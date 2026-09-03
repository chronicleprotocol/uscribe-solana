//! Reads a consumer through its router.

use anyhow::{bail, Result};
use clap::Args as ClapArgs;
use solana_sdk::pubkey::Pubkey;
use uscribe_val_reader::parse;

use super::Programs;
use crate::rpc::Rpc;

#[derive(ClapArgs)]
pub struct Args {
    /// The router account to read.
    #[arg(long)]
    router: Pubkey,
}

pub fn run(rpc: &Rpc, args: Args) -> Result<()> {
    let programs = Programs::load()?;
    let router_key = args.router;

    // One account. This is the read a program does on chain.
    let router_data = rpc.account_data(&router_key)?;
    let router = parse::router(&router_data, &programs.router)
        .map_err(|e| anyhow::anyhow!("parsing router {router_key}: {e:?}"))?;

    println!(
        "router   {router_key} (creator {} nonce {})",
        router.creator, router.nonce
    );
    println!("wat     0x{}", hex(&router.wat));
    println!("val     {}", router.val);
    println!("age     {}", router.age);
    println!("scale   1e{}", uscribe_val_reader::VAL_DECIMALS);
    if router.age == 0 {
        println!("state   no value (never refreshed)");
    }

    // The consumer behind the router, and its value. Thus a router that is
    // behind is visible.
    println!(
        "\nconsumer {} (program {})",
        router.consumer, router.consumer_program
    );
    let store = rpc.client.get_account(&router.consumer)?;
    match parse::store(&store.data, &store.owner, &router.consumer_program) {
        Ok(v) if v.age != router.age => {
            println!("val     {}  age {}", v.val, v.age);
            bail!(
                "mirror is behind the consumer by {} seconds",
                v.age - router.age
            );
        }
        Ok(v) => {
            println!("val     {}  age {}   (mirror up to date)", v.val, v.age);
            Ok(())
        }
        Err(e) => bail!("reading {}: {e:?}", router.consumer),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
