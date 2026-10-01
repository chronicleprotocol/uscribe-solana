//! EVM-compatible signature verification.
//!
//! The digests this builds agree byte for byte with the EVM uScribe, so one
//! signed message is valid on both chains.

use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::secp256k1_recover::secp256k1_recover;

/// An ECDSA signature in the EVM format.
///
/// Notes:
/// * A compact signature (EIP-2098) is not permitted.
/// * `v` must be 27 or 28.
/// * `s` is not checked for a low value. Solana's `secp256k1_recover` accepts
///   a high `s`, as EVM `ecrecover` does. A malleated `(r, n - s, v')` pair
///   recovers to the same address, and the scratch rejects a repeated
///   signer. Thus malleability cannot raise the signer count.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signature {
    /// The recovery byte, 27 or 28, as on the EVM.
    pub v: u8,
    /// The `r` component.
    pub r: [u8; 32],
    /// The `s` component. A high value is permitted, as above.
    pub s: [u8; 32],
}

/// Returns the EVM address of `pubkey`.
fn pubkey_to_address(pubkey: &[u8; 64]) -> [u8; 20] {
    let hash = keccak::hash(pubkey).to_bytes();
    let mut addr = [0u8; 20];
    addr.copy_from_slice(&hash[12..]);
    addr
}

/// Returns the EVM address that signed `message`.
pub fn recover_evm_address(message: &[u8; 32], sig: &Signature) -> CryptoResult<[u8; 20]> {
    // The EVM `v` is 27 or 28. The syscall needs a recovery id of 0 or 1.
    let recovery_id = sig
        .v
        .checked_sub(27)
        .filter(|&id| id <= 1)
        .ok_or(CryptoError::SignatureInvalid)?;

    let mut sig_bytes = [0u8; 64];
    sig_bytes[..32].copy_from_slice(&sig.r);
    sig_bytes[32..].copy_from_slice(&sig.s);

    // Recover the signer. This does the same as the EVM `ecrecover` opcode.
    let pubkey = secp256k1_recover(message, recovery_id, &sig_bytes)
        .map_err(|_| CryptoError::SignatureInvalid)?;
    Ok(pubkey_to_address(&pubkey.to_bytes()))
}

/// The 32-byte scheme tag. It is `b"ECDSA"` with zeroes to the right.
pub const SCHEME_ECDSA: [u8; 32] = {
    let mut s = [0u8; 32];
    s[0] = b'E';
    s[1] = b'C';
    s[2] = b'D';
    s[3] = b'S';
    s[4] = b'A';
    s
};

/// The prefix of the Chronicle Signed Message digest. It follows EIP-191.
const CHRONICLE_PREFIX: &[u8] = b"\x19Chronicle Signed Message:\n32";

/// Returns the Chronicle Signed Message digest.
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

    let mut outer = [0u8; CHRONICLE_PREFIX.len() + 32];
    outer[..CHRONICLE_PREFIX.len()].copy_from_slice(CHRONICLE_PREFIX);
    outer[CHRONICLE_PREFIX.len()..].copy_from_slice(&inner_hash);
    keccak::hash(&outer).to_bytes()
}

/// Why a signature did not recover an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    /// The recovery byte is out of range, or the curve rejected the pair.
    SignatureInvalid,
}

impl core::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            CryptoError::SignatureInvalid => "invalid signature",
        })
    }
}

impl std::error::Error for CryptoError {}

/// The result of a recovery, which fails only with a [`CryptoError`].
pub type CryptoResult<T> = core::result::Result<T, CryptoError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_ecdsa_is_padded_ascii() {
        assert_eq!(&SCHEME_ECDSA[..5], b"ECDSA");
        assert_eq!(&SCHEME_ECDSA[5..], &[0u8; 27]);
    }

    #[test]
    fn chronicle_signed_message_matches_evm() {
        let scheme = SCHEME_ECDSA;
        let wat = [1u8; 32];
        let payload = b"test payload";
        let proof_uri = "ipfs://test";
        let msg_hash = chronicle_signed_message(&scheme, &wat, payload, proof_uri);

        // Compare with a digest built by hand.
        let mut inner = Vec::new();
        inner.extend_from_slice(&scheme);
        inner.extend_from_slice(&wat);
        inner.extend_from_slice(&keccak::hash(payload).to_bytes());
        inner.extend_from_slice(&keccak::hash(proof_uri.as_bytes()).to_bytes());
        let mut outer = b"\x19Chronicle Signed Message:\n32".to_vec();
        outer.extend_from_slice(&keccak::hash(&inner).to_bytes());
        assert_eq!(msg_hash, keccak::hash(&outer).to_bytes());

        // Compare with a known value from `cast keccak`.
        assert_eq!(
            msg_hash,
            [
                177, 1, 7, 155, 153, 105, 23, 120, 112, 127, 64, 108, 24, 167, 218, 18, 49, 64, 80,
                160, 137, 57, 106, 130, 243, 168, 17, 249, 205, 218, 85, 15
            ]
        );
    }

    use k256::ecdsa::{RecoveryId, SigningKey};

    fn sign(sk: &SigningKey, digest: &[u8; 32]) -> Signature {
        let (mut sig, mut recid) = sk.sign_prehash_recoverable(digest).unwrap();
        if let Some(low) = sig.normalize_s() {
            sig = low;
            recid = RecoveryId::from_byte(recid.to_byte() ^ 1).unwrap();
        }
        Signature {
            v: 27 + recid.to_byte(),
            r: sig.r().to_bytes().into(),
            s: sig.s().to_bytes().into(),
        }
    }

    fn address(sk: &SigningKey) -> [u8; 20] {
        let point = sk.verifying_key().to_encoded_point(false);
        keccak::hash(&point.as_bytes()[1..]).to_bytes()[12..]
            .try_into()
            .unwrap()
    }

    #[test]
    fn recover_evm_address_matches_signing_key() {
        for seed in 1u8..=8 {
            let sk = SigningKey::from_slice(&[seed; 32]).unwrap();
            let digest = keccak::hash(&[seed]).to_bytes();
            let sig = sign(&sk, &digest);
            assert!(sig.v == 27 || sig.v == 28);
            assert_eq!(recover_evm_address(&digest, &sig).unwrap(), address(&sk));
            let other = Signature {
                v: 55 - sig.v,
                ..sig
            };
            assert_ne!(
                recover_evm_address(&digest, &other).ok(),
                Some(address(&sk))
            );
        }
    }

    #[test]
    fn recover_evm_address_rejects_bad_v() {
        let digest = [1u8; 32];
        let sig = sign(&SigningKey::from_slice(&[2u8; 32]).unwrap(), &digest);
        for v in [0, 1, 26, 29] {
            assert_eq!(
                recover_evm_address(&digest, &Signature { v, ..sig }),
                Err(CryptoError::SignatureInvalid)
            );
        }
    }

    /// Key 1 over `keccak("uscribe")` by RFC 6979. The address is key 1's.
    #[test]
    fn recover_evm_address_matches_known_vector() {
        let digest = keccak::hash(b"uscribe").to_bytes();
        assert_eq!(
            digest,
            [
                0xc0, 0xbc, 0x67, 0x74, 0xe7, 0xf3, 0xe2, 0xee, 0xa6, 0x95, 0xbd, 0x28, 0xb5, 0xfe,
                0xf3, 0x84, 0x91, 0x98, 0xef, 0x41, 0x00, 0x4f, 0x99, 0xab, 0x97, 0xb9, 0xfc, 0x31,
                0x8b, 0x84, 0x6b, 0x06
            ]
        );
        let sig = Signature {
            v: 28,
            r: [
                0x62, 0xc2, 0xd8, 0x89, 0x5c, 0x02, 0xae, 0x28, 0xf9, 0xe2, 0x18, 0x8d, 0x66, 0xf9,
                0xe8, 0x0c, 0xc8, 0xbb, 0x81, 0x5e, 0x30, 0xc9, 0xc1, 0x5c, 0x96, 0xed, 0x54, 0x59,
                0x97, 0xdd, 0x10, 0x2f,
            ],
            s: [
                0x2d, 0x6b, 0x89, 0xf9, 0xdc, 0xe1, 0xae, 0xe6, 0xe6, 0x44, 0xbb, 0x62, 0xf3, 0x43,
                0x7b, 0xa7, 0x49, 0x7f, 0x2d, 0x7f, 0xf5, 0xb4, 0xda, 0xee, 0xd4, 0x22, 0x48, 0x48,
                0x6a, 0xe8, 0x42, 0xdb,
            ],
        };
        assert_eq!(
            recover_evm_address(&digest, &sig).unwrap(),
            [
                0x7e, 0x5f, 0x45, 0x52, 0x09, 0x1a, 0x69, 0x12, 0x5d, 0x5d, 0xfc, 0xb7, 0xb8, 0xc2,
                0x65, 0x90, 0x29, 0x39, 0x5b, 0xdf
            ]
        );
    }

    use proptest::prelude::*;

    fn digest(wat: &[u8; 32], payload: &[u8], uri: &str) -> [u8; 32] {
        chronicle_signed_message(&SCHEME_ECDSA, wat, payload, uri)
    }

    proptest! {
        #[test]
        fn prop_digest_is_deterministic(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..128),
            uri in ".{0,64}",
        ) {
            prop_assert_eq!(digest(&wat, &payload, &uri), digest(&wat, &payload, &uri));
        }

        #[test]
        fn prop_digest_binds_every_field(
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
        fn prop_digest_binds_payload_uri_boundary(
            wat: [u8; 32],
            a in "[a-z]{1,16}",
            b in "[a-z]{1,16}",
        ) {
            let split = digest(&wat, a.as_bytes(), &b);
            let joined = digest(&wat, format!("{a}{b}").as_bytes(), "");
            prop_assert_ne!(split, joined, "a new split must change the digest");
        }
    }
}
