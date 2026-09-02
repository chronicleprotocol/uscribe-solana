pub mod deploy;
pub mod e2e;
pub mod read;
pub mod verify;

/// The three deployed program ids, read from `target/deploy/*-keypair.json`.
pub struct Programs {
    pub verifier: solana_sdk::pubkey::Pubkey,
    pub val: solana_sdk::pubkey::Pubkey,
    pub router: solana_sdk::pubkey::Pubkey,
}

impl Programs {
    pub fn load() -> anyhow::Result<Self> {
        Ok(Self {
            verifier: crate::rpc::program_id("verifier")?,
            val: crate::rpc::program_id("uscribe_single_val_consumer")?,
            router: crate::rpc::program_id("uscribe_single_val_router")?,
        })
    }

    /// The three programs' ids, read straight from each crate's
    /// `declare_id!(...)`. Unlike [`Programs::load`], this needs no prior
    /// build, so it also works on a fresh checkout — which is what `verify`
    /// runs against.
    pub fn declared(repo: &std::path::Path) -> anyhow::Result<Self> {
        Ok(Self {
            verifier: crate::rpc::declared_id(repo, "programs/verifier")?,
            val: crate::rpc::declared_id(repo, "programs/uscribes/single_val/consumer")?,
            router: crate::rpc::declared_id(repo, "programs/uscribes/single_val/router")?,
        })
    }
}

pub fn ok(msg: &str) {
    println!("  ✓ {msg}");
}
