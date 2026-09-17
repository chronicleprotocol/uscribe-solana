pub mod deploy;
pub mod e2e;
pub mod verify;

/// The three program ids, as the program crates declare them.
///
/// These are compile-time constants, not a lookup: xtask builds and deploys
/// the programs in this repository. A command that must reach a cluster
/// running other ids would read them from a deployment record instead.
pub struct Programs {
    pub verifier: solana_sdk::pubkey::Pubkey,
    pub consumer: solana_sdk::pubkey::Pubkey,
    pub router: solana_sdk::pubkey::Pubkey,
}

impl Programs {
    pub const fn declared() -> Self {
        Self {
            verifier: verifier::ID,
            consumer: uscribe_single_val_consumer::ID,
            router: uscribe_single_val_router::ID,
        }
    }

    /// The three, in the order they build and deploy, with the file-stem each
    /// one has in `target/deploy`.
    pub fn named(&self) -> [(&'static str, solana_sdk::pubkey::Pubkey); 3] {
        [
            ("verifier", self.verifier),
            ("uscribe_single_val_consumer", self.consumer),
            ("uscribe_single_val_router", self.router),
        ]
    }
}

impl Default for Programs {
    fn default() -> Self {
        Self::declared()
    }
}

pub fn ok(msg: &str) {
    println!("  ✓ {msg}");
}
