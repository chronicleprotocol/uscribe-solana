pub mod deploy;
pub mod e2e;
pub mod integration;
pub mod read;
pub mod verify;

/// The three program ids declared by the program crates.
pub struct Programs {
    pub verifier: solana_sdk::pubkey::Pubkey,
    pub val: solana_sdk::pubkey::Pubkey,
    pub router: solana_sdk::pubkey::Pubkey,
}

impl Programs {
    pub fn load() -> anyhow::Result<Self> {
        Self::declared(std::path::Path::new("."))
    }

    /// Returns program ids directly from each crate's `ID`.
    pub fn declared(_repo: &std::path::Path) -> anyhow::Result<Self> {
        Ok(Self {
            verifier: verifier::ID,
            val: uscribe_single_val_consumer::ID,
            router: uscribe_single_val_router::ID,
        })
    }
}

pub fn ok(msg: &str) {
    println!("  ✓ {msg}");
}
