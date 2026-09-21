use anchor_lang::prelude::*;
use solana_program::keccak;
use solana_program::secp256k1_recover::secp256k1_recover;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    SignatureInvalid,
}

pub type CryptoResult<T> = core::result::Result<T, CryptoError>;

/// An ECDSA signature in the EVM format.
///
/// - A compact signature (EIP-2098) is not permitted.
/// - `v` must be 27 or 28.
/// - `s` is not checked for a low value. Solana's `secp256k1_recover` accepts
///   a high `s`, as EVM `ecrecover` does. A malleated `(r, n - s, v')` pair
///   recovers to the same address, and the scratch rejects a repeated
///   signer. Thus malleability cannot raise the signer count.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signature {
    pub v: u8,
    pub r: [u8; 32],
    pub s: [u8; 32],
}

/// Makes the EVM address of a public key.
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

    // The prefix and the inner hash fit on the stack. Thus the heap is not
    // necessary.
    let mut outer = [0u8; CHRONICLE_PREFIX.len() + 32];
    outer[..CHRONICLE_PREFIX.len()].copy_from_slice(CHRONICLE_PREFIX);
    outer[CHRONICLE_PREFIX.len()..].copy_from_slice(&inner_hash);
    keccak::hash(&outer).to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scheme_ecdsa() {
        assert_eq!(&SCHEME_ECDSA[..5], b"ECDSA");
        assert_eq!(&SCHEME_ECDSA[5..], &[0u8; 27]);
    }

    #[test]
    fn test_chronicle_signed_message() {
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
}

#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    fn digest(wat: &[u8; 32], payload: &[u8], uri: &str) -> [u8; 32] {
        chronicle_signed_message(&SCHEME_ECDSA, wat, payload, uri)
    }

    proptest! {
        /// The digest of the same inputs does not change.
        #[test]
        fn digest_is_deterministic(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..128),
            uri in ".{0,64}",
        ) {
            prop_assert_eq!(digest(&wat, &payload, &uri), digest(&wat, &payload, &uri));
        }

        /// A change to any input changes the digest.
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

        /// A move of the boundary between the payload and the URI changes
        /// the digest.
        #[test]
        fn digest_binds_the_payload_uri_boundary(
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
