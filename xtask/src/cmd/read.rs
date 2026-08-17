//! Reads a feed

use anyhow::{bail, Result};
use clap::Args as ClapArgs;
use solana_sdk::pubkey::Pubkey;
use uscribe_val_reader::parse;

use super::Programs;
use crate::chain;
use crate::rpc::Rpc;

#[derive(ClapArgs)]
pub struct Args {
    /// The route account to read.
    #[arg(long)]
    route: Pubkey,
}

pub fn run(rpc: &Rpc, args: Args) -> Result<()> {
    let programs = Programs::load()?;
    let route_key = args.route;

    // One account — the same read an on-chain consumer performs.
    let route_data = rpc.account_data(&route_key)?;
    let route = parse::route(&route_data, &programs.router)
        .map_err(|e| anyhow::anyhow!("parsing route {route_key}: {e:?}"))?;

    println!("route   {route_key} (creator {} nonce {})", route.creator, route.nonce);
    println!("wat     0x{}", hex(&route.wat));
    println!("val     {}", route.val);
    println!("age     {}", route.age);
    println!("scale   1e{}", uscribe_val_reader::VAL_DECIMALS);
    if route.age == 0 {
        println!("state   no value (never refreshed)");
    }

    // The binding behind the mirror, plus the consumer's own value, so a
    // lagging refresh is visible rather than silent.
    println!("\nconsumer {} (program {})", route.store, route.program);
    let store = rpc.client.get_account(&route.store)?;
    match parse::store(&store.data, &store.owner, &route.program) {
        Ok(v) if v.age != route.age => {
            println!("val     {}  age {}", v.val, v.age);
            bail!("mirror is behind the consumer by {} seconds", v.age - route.age);
        }
        Ok(v) => {
            println!("val     {}  age {}   (mirror up to date)", v.val, v.age);
            Ok(())
        }
        Err(e) => bail!("reading {}: {e:?}", route.store),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
