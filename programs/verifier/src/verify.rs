use anchor_lang::prelude::*;
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::secp256k1_recover::secp256k1_recover;

use crate::{VerifierConfig, VerifierError};

/// A single ECDSA signature, EVM-style (`v` is 27 or 28).
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct EcdsaData {
    pub v: u8,
    pub r: [u8; 32],
    pub s: [u8; 32],
}

/// EVM-style address of a recovered secp256k1 pubkey: `keccak256(pubkey)[12..]`.
fn pubkey_to_address(pubkey64: &[u8; 64]) -> [u8; 20] {
    let hash = keccak::hash(pubkey64).to_bytes();
    let mut addr = [0u8; 20];
    addr.copy_from_slice(&hash[12..]);
    addr
}

/// Recovers `sig`'s signer over `message` and returns its registry id —
/// errors unless the signer is the validator registered in its `addr[0]`
/// slot. Shared by one-shot verification and scratch accumulation.
pub fn recover_validator_id(
    cfg: &VerifierConfig,
    message: &[u8; 32],
    sig: &EcdsaData,
) -> Result<usize> {
    // EVM `v` is 27/28; `secp256k1_recover` wants recovery_id 0/1.
    let recovery_id = sig
        .v
        .checked_sub(27)
        .filter(|&id| id <= 1)
        .ok_or(VerifierError::SignatureInvalid)?;

    let mut sig_bytes = [0u8; 64];
    sig_bytes[..32].copy_from_slice(&sig.r);
    sig_bytes[32..].copy_from_slice(&sig.s);

    // Recover the signer (the `ecrecover` analogue).
    let pubkey = secp256k1_recover(message, recovery_id, &sig_bytes)
        .map_err(|_| VerifierError::SignatureInvalid)?;
    let addr = pubkey_to_address(&pubkey.to_bytes());

    // The signer must be the validator registered in its `addr[0]` slot.
    // A zero recovered address can never pass: `lift` rejects zero
    // validators, so `stored == addr` requires a non-zero match.
    let id = addr[0] as usize;
    let stored = cfg.validators[id];
    require!(
        stored != [0u8; 20] && stored == addr,
        VerifierError::SignatureInvalid
    );
    Ok(id)
}
