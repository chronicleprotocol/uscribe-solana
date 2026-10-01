pub mod deploy;
pub mod e2e;
pub mod verify;

/// The three program ids, as the crates declare them.
pub struct Programs {
    pub verifier: solana_sdk::pubkey::Pubkey,
    pub consumer: solana_sdk::pubkey::Pubkey,
    pub router: solana_sdk::pubkey::Pubkey,
}

impl Programs {
    pub const fn declared() -> Self {
        Self {
            verifier: uscribe_verifier::ID,
            consumer: uscribe_single_val_consumer::ID,
            router: uscribe_single_val_router::ID,
        }
    }

    /// The three, in the order they build and deploy, with the file-stem each
    /// one has in `target/deploy`.
    pub fn named(&self) -> [(&'static str, solana_sdk::pubkey::Pubkey); 3] {
        [
            ("uscribe_verifier", self.verifier),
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
    println!("{}", ok_line(msg));
}

pub fn ok_line(msg: &str) -> String {
    format!("  ✓ {msg}")
}
