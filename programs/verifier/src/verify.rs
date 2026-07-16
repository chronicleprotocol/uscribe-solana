use anchor_lang::prelude::*;
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::secp256k1_recover::secp256k1_recover;

use crate::errors::VerifierError;
use crate::state::VerifierConfig;

/// A single ECDSA signature, EVM-style (`v` is 27 or 28).
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct EcdsaData {
    pub v: u8,
    pub r: [u8; 32],
    pub s: [u8; 32],
}

/// Recovers the 20-byte Ethereum-style address from a recovered secp256k1
/// public key: `keccak256(pubkey)[12..]`.
fn pubkey_to_address(pubkey64: &[u8; 64]) -> [u8; 20] {
    let hash = keccak::hash(pubkey64).to_bytes();
    let mut addr = [0u8; 20];
    addr.copy_from_slice(&hash[12..]);
    addr
}

/// Stateless ECDSA multisig verification against the global validator set.
///
/// Requires exactly `bar` signatures, each recovering to a registered
/// validator, with no validator signing twice (256-bit bloom over ids).
pub fn verify_ecdsa(
    cfg: &VerifierConfig,
    message: &[u8; 32],
    sigs: &[EcdsaData],
) -> Result<()> {
    require!(
        sigs.len() == cfg.bar as usize,
        VerifierError::BarNotReached
    );

    // 256-bit bloom filter guaranteeing signer uniqueness.
    let mut bloom: [u64; 4] = [0; 4];

    for sig in sigs {
        // EVM `v` is 27/28; `secp256k1_recover` wants recovery_id 0/1.
        let recovery_id = sig
            .v
            .checked_sub(27)
            .filter(|&id| id <= 1)
            .ok_or(VerifierError::SignatureInvalid)?;

        let mut sig_bytes = [0u8; 64];
        sig_bytes[..32].copy_from_slice(&sig.r);
        sig_bytes[32..].copy_from_slice(&sig.s);

        // Recover the signer (analogue of `ecrecover`).
        let pubkey = secp256k1_recover(message, recovery_id, &sig_bytes)
            .map_err(|_| VerifierError::SignatureInvalid)?;
        let addr = pubkey_to_address(&pubkey.to_bytes());

        // Derive id (the EVM `uint160(addr) >> 152` top byte == `addr[0]`).
        let id = addr[0] as usize;
        let stored = cfg.validators[id];

        // Fail if signer is not the validator registered in its slot.
        require!(
            stored != [0u8; 20] && stored == addr,
            VerifierError::SignatureInvalid
        );

        // Fail if double signing attempted, else mark the id as seen.
        let (word, bit) = (id >> 6, id & 63);
        let mask = 1u64 << bit;
        require!(bloom[word] & mask == 0, VerifierError::DoubleSigningAttempted);
        bloom[word] |= mask;
    }

    Ok(())
}
