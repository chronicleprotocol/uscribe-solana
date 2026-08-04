//! A minimal Squads v4 client — just enough to *create* a multisig.
//!
//! Deployment needs nothing more: every later governance action (proposing,
//! approving and executing vault transactions) happens through Squads' own
//! tooling, so none of that machinery lives here.
//!
//! Squads' Rust SDK pins Solana 1.x, which can't coexist with this workspace's
//! 2.x stack, so the one instruction we need is mirrored from the official SDK:
//! an Anchor discriminator (`sha256("global:<name>")[..8]`) plus Borsh args.

use solana_program::hash::hash;
use anyhow::{bail, Result};
use solana_sdk::instruction::{AccountMeta, Instruction};
use solana_sdk::pubkey::Pubkey;
use solana_sdk_ids::system_program;

/// Squads v4 — the same address on mainnet, devnet and the local validator
/// (`cargo xtask localnet` clones it from mainnet).
pub const SQUADS_PROGRAM_ID: Pubkey =
    solana_sdk::pubkey!("SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf");

const SEED_PREFIX: &[u8] = b"multisig";
const SEED_PROGRAM_CONFIG: &[u8] = b"program_config";
const SEED_MULTISIG: &[u8] = b"multisig";
const SEED_VAULT: &[u8] = b"vault";

/// `sha256("global:<name>")[..8]`
fn discriminator(name: &str) -> [u8; 8] {
    hash(format!("global:{name}").as_bytes()).to_bytes()[..8]
        .try_into()
        .unwrap()
}

pub fn program_config_pda() -> Pubkey {
    Pubkey::find_program_address(&[SEED_PREFIX, SEED_PROGRAM_CONFIG], &SQUADS_PROGRAM_ID).0
}

pub fn multisig_pda(create_key: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(
        &[SEED_PREFIX, SEED_MULTISIG, create_key.as_ref()],
        &SQUADS_PROGRAM_ID,
    )
    .0
}

/// The vault that holds the roles and upgrade authorities — index 0 by
/// convention.
pub fn vault_pda(multisig: &Pubkey, index: u8) -> Pubkey {
    Pubkey::find_program_address(
        &[SEED_PREFIX, multisig.as_ref(), SEED_VAULT, &[index]],
        &SQUADS_PROGRAM_ID,
    )
    .0
}

/// `ProgramConfig.treasury`: discriminator ++ authority(32) ++ fee(8).
/// Multisig creation pays a fee to it.
pub fn parse_treasury(data: &[u8]) -> Result<Pubkey> {
    let at = 8 + 32 + 8;
    if data.len() < at + 32 {
        bail!("program config account too small");
    }
    Ok(Pubkey::try_from(&data[at..at + 32])?)
}

/// All permissions (initiate | vote | execute) for every member.
const PERMISSIONS_ALL: u8 = 7;

/// `multisig_create_v2(config_authority: None, threshold, members, time_lock,
/// rent_collector: None, memo: None)` — an autonomous multisig, so every later
/// config change goes through the members themselves.
pub fn multisig_create_v2(
    create_key: &Pubkey,
    creator: &Pubkey,
    treasury: &Pubkey,
    members: &[Pubkey],
    threshold: u16,
    time_lock: u32,
) -> Instruction {
    let mut data = discriminator("multisig_create_v2").to_vec();
    data.push(0); // config_authority: None -> autonomous
    data.extend_from_slice(&threshold.to_le_bytes());
    data.extend_from_slice(&(members.len() as u32).to_le_bytes());
    for m in members {
        data.extend_from_slice(m.as_ref());
        data.push(PERMISSIONS_ALL);
    }
    data.extend_from_slice(&time_lock.to_le_bytes());
    data.push(0); // rent_collector: None
    data.push(0); // memo: None

    Instruction {
        program_id: SQUADS_PROGRAM_ID,
        accounts: vec![
            AccountMeta::new_readonly(program_config_pda(), false),
            AccountMeta::new(*treasury, false),
            AccountMeta::new(multisig_pda(create_key), false),
            AccountMeta::new_readonly(*create_key, true),
            AccountMeta::new(*creator, true),
            AccountMeta::new_readonly(system_program::ID, false),
        ],
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The program-config PDA is a protocol constant — `cargo xtask localnet`
    /// hardcodes it to avoid needing a client just to start a validator, so
    /// pin the derivation against that value.
    #[test]
    fn program_config_pda_is_the_known_constant() {
        assert_eq!(
            program_config_pda().to_string(),
            "BSTq9w3kZwNwpBXJEvTZz2G9ZTNyKBvoSeXMvwb4cNZr"
        );
    }

    /// Anchor discriminators are name-derived; freeze the one instruction we
    /// build by hand.
    #[test]
    fn multisig_create_discriminator_is_stable() {
        assert_eq!(discriminator("multisig_create_v2").len(), 8);
        assert_eq!(
            discriminator("multisig_create_v2"),
            hash(b"global:multisig_create_v2").to_bytes()[..8]
        );
    }
}
