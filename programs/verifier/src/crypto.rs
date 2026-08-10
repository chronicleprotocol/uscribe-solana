//! Byte compatible signature verification with the EVM uScribe.
//! 
use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::secp256k1_recover::secp256k1_recover;

use crate::{ VerifierConfig, VerifierError };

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

/// Recovers `sig`'s signer over `message` and returns its registry id
/// errors unless the signer is the validator registered in its `addr[0]`
/// slot. Shared by one-shot verification and scratch accumulation.
pub fn recover_validator_id(
    cfg: &VerifierConfig,
    message: &[u8; 32],
    sig: &EcdsaData
) -> Result<usize> {
    // EVM `v` is 27/28; `secp256k1_recover` wants recovery_id 0/1.
    let recovery_id = sig.v
        .checked_sub(27)
        .filter(|&id| id <= 1)
        .ok_or(VerifierError::SignatureInvalid)?;

    let mut sig_bytes = [0u8; 64];
    sig_bytes[..32].copy_from_slice(&sig.r);
    sig_bytes[32..].copy_from_slice(&sig.s);

    // Recover the signer (the `ecrecover` analogue).
    let pubkey = secp256k1_recover(message, recovery_id, &sig_bytes).map_err(
        |_| VerifierError::SignatureInvalid
    )?;
    let addr = pubkey_to_address(&pubkey.to_bytes());

    // The signer must be the validator registered in its `addr[0]` slot.
    // A zero recovered address can never pass: `lift` rejects zero
    // validators, so `stored == addr` requires a non-zero match.
    let id = addr[0] as usize;
    let stored = cfg.validators[id];
    require!(stored != [0u8; 20] && stored == addr, VerifierError::SignatureInvalid);
    Ok(id)
}

/// The "ECDSA" scheme tag, right-padded to 32 bytes (Solidity `bytes32`).
pub fn scheme_ecdsa() -> [u8; 32] {
    let mut s = [0u8; 32];
    s[..5].copy_from_slice(b"ECDSA");
    s
}
/// `keccak256("\x19Chronicle Signed Message:\n32" ++ keccak256(scheme ++ wat ++
/// keccak256(payload) ++ keccak256(proofURI)))`
pub fn chronicle_signed_message(
    scheme: &[u8; 32],
    wat: &[u8; 32],
    payload: &[u8],
    proof_uri: &str,
) -> [u8; 32] {
    let mut inner = [0u8; 128];
    inner[..32].copy_from_slice(scheme);
    inner[32..64].copy_from_slice(wat);
    inner[64..96].copy_from_slice(&keccak::hash(payload).to_bytes());
    inner[96..].copy_from_slice(&keccak::hash(proof_uri.as_bytes()).to_bytes());
    let inner_hash = keccak::hash(&inner).to_bytes();

    let mut outer = Vec::with_capacity(29 + 32);
    outer.extend_from_slice(b"\x19Chronicle Signed Message:\n32");
    outer.extend_from_slice(&inner_hash);
    keccak::hash(&outer).to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scheme_ecdsa() {
        let scheme = scheme_ecdsa();
        assert_eq!(&scheme[..5], b"ECDSA");
        assert_eq!(&scheme[5..], &[0u8; 27]);
    }

    #[test]
    fn test_chronicle_signed_message() {
        let scheme = scheme_ecdsa();
        let wat = [1u8; 32];
        let payload = b"test payload";
        let proof_uri = "ipfs://test";
        let msg_hash = chronicle_signed_message(&scheme, &wat, payload, proof_uri);

        // Recompute the spec formula independently of the implementation:
        // keccak("\x19Chronicle Signed Message:\n32" ++ keccak(scheme ++ wat
        // ++ keccak(payload) ++ keccak(proofURI))).
        let mut inner = Vec::new();
        inner.extend_from_slice(&scheme);
        inner.extend_from_slice(&wat);
        inner.extend_from_slice(&keccak::hash(payload).to_bytes());
        inner.extend_from_slice(&keccak::hash(proof_uri.as_bytes()).to_bytes());
        let mut outer = b"\x19Chronicle Signed Message:\n32".to_vec();
        outer.extend_from_slice(&keccak::hash(&inner).to_bytes());
        assert_eq!(msg_hash, keccak::hash(&outer).to_bytes());

        // Golden vector computed from EVM uScribe's own formula with
        // `cast keccak`, not from this implementation — so it catches a change
        // here rather than blessing one.
        assert_eq!(
            msg_hash,
            [
                177, 1, 7, 155, 153, 105, 23, 120, 112, 127, 64, 108, 24, 167, 218, 18, 49, 64,
                80, 160, 137, 57, 106, 130, 243, 168, 17, 249, 205, 218, 85, 15
            ]
        );
    }
}

// The digest is the contract with EVM uScribe and with the validators signing
// off-chain: every field must be bound into it, and nothing may be re-framed
// without changing it.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    fn digest(wat: &[u8; 32], payload: &[u8], uri: &str) -> [u8; 32] {
        chronicle_signed_message(&scheme_ecdsa(), wat, payload, uri)
    }

    proptest! {
        /// Deterministic: the same message always yields the same digest, so
        /// validators signing off-chain and the verifier recomputing on-chain
        /// agree.
        #[test]
        fn digest_is_deterministic(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..128),
            uri in ".{0,64}",
        ) {
            prop_assert_eq!(digest(&wat, &payload, &uri), digest(&wat, &payload, &uri));
        }

        /// Every field is bound into the digest: changing the wat, the payload
        /// or the proof URI changes it, so a signature can't be replayed onto
        /// a different feed, value, or proof.
        #[test]
        fn digest_binds_every_field(
            wat: [u8; 32],
            other_wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..128),
            extra: u8,
            uri in ".{0,32}",
            other_uri in ".{0,32}",
        ) {
            let base = digest(&wat, &payload, &uri);

            if wat != other_wat {
                prop_assert_ne!(base, digest(&other_wat, &payload, &uri));
            }
            if uri != other_uri {
                prop_assert_ne!(base, digest(&wat, &payload, &other_uri));
            }
            let mut longer = payload.clone();
            longer.push(extra);
            prop_assert_ne!(base, digest(&wat, &longer, &uri));
        }

        #[test]
        fn digest_binds_the_payload_uri_boundary(
            wat: [u8; 32],
            a in "[a-z]{1,16}",
            b in "[a-z]{1,16}",
        ) {
            let split = digest(&wat, a.as_bytes(), &b);
            let joined = digest(&wat, format!("{a}{b}").as_bytes(), "");
            prop_assert_ne!(split, joined, "re-splitting the pair must change the digest");
        }
    }
}
