//! Reads a feed the way an off-chain integrator does: follow the route to the
//! active store and parse the val/age prefix — no program call.

use anyhow::{bail, Result};
use clap::Args as ClapArgs;
use uscribe_val_reader::{parse_route, read_val_age};

use super::Programs;
use crate::chain;
use crate::rpc::Rpc;

#[derive(ClapArgs)]
pub struct Args {
    /// The route's index under the router factory.
    #[arg(long, default_value_t = 0)]
    route_index: u64,
}

pub fn run(rpc: &Rpc, args: Args) -> Result<()> {
    let programs = Programs::load()?;
    let route_key = chain::route(&programs.router, args.route_index);

    let route_data = rpc.account_data(&route_key)?;
    let route = parse_route(&route_data, &programs.router)
        .map_err(|e| anyhow::anyhow!("parsing route {route_key}: {e:?}"))?;

    let store_account = rpc.client.get_account(&route.store)?;
    match read_val_age(&store_account.data, &store_account.owner, &route.program) {
        Ok(value) => {
            println!("route   {route_key} (index {})", route.index);
            println!("store   {} (program {})", route.store, route.program);
            println!("wat     0x{}", hex(&route.wat));
            println!("val     {}", value.val);
            println!("age     {}", value.age);
            Ok(())
        }
        Err(e) => bail!("reading {}: {e:?}", route.store),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
