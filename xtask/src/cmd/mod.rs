pub mod deploy;
pub mod e2e;
pub mod integration;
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
}

pub fn ok(msg: &str) {
    println!("  ✓ {msg}");
}
