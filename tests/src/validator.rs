//! The validator set the tests sign with.
//!
//! A validator's id is the first byte of its EVM address, so the table below
//! holds a key whose address lands in each slot.

use k256::ecdsa::{RecoveryId, SigningKey};
use solana_program::keccak;
use uscribe_verifier::crypto::Signature;

/// A validator of the test set.
pub struct Validator {
    sk: SigningKey,
    /// The EVM address, `keccak256(pubkey)[12..]`.
    pub addr: [u8; 20],
}

impl Validator {
    /// The slot this validator takes in the validator set, which is `addr[0]`.
    pub fn id(&self) -> u8 {
        self.addr[0]
    }

    /// Signs `digest` as the EVM does, with a low `s` and a `v` of 27 or 28.
    pub fn sign(&self, digest: &[u8; 32]) -> Signature {
        let (mut sig, mut recovery_id) = self.sk.sign_prehash_recoverable(digest).unwrap();
        if let Some(low) = sig.normalize_s() {
            sig = low;
            recovery_id = RecoveryId::from_byte(recovery_id.to_byte() ^ 1).unwrap();
        }
        Signature {
            v: 27 + recovery_id.to_byte(),
            r: sig.r().to_bytes().into(),
            s: sig.s().to_bytes().into(),
        }
    }
}

/// The validator in slot `id`.
pub fn validator(id: u8) -> Validator {
    from_key(KEYS[id as usize])
}

/// A second validator contending for slot `id`.
pub fn colliding_validator(id: u8) -> Validator {
    (2u64..)
        .map(from_key)
        .filter(|v| v.id() == id)
        .nth(1)
        .expect("a slot holds more than one key")
}

/// The validator of the private key `key`.
fn from_key(key: u64) -> Validator {
    let mut scalar = [0u8; 32];
    scalar[24..].copy_from_slice(&key.to_be_bytes());
    let sk = SigningKey::from_slice(&scalar).unwrap();

    let point = sk.verifying_key().to_encoded_point(false);
    // Drop the leading tag byte of the uncompressed point, then keep the last
    // 20 bytes of the hash, as the EVM does.
    let addr = keccak::hash(&point.as_bytes()[1..]).to_bytes()[12..]
        .try_into()
        .unwrap();
    Validator { sk, addr }
}

/// The list of validator private key's per slot.
#[rustfmt::skip]
const KEYS: [u64; 256] = [
    130, 296, 536, 254, 104, 111, 512, 171,
    372, 33, 193, 80, 105, 133, 113, 671,
    400, 227, 79, 34, 263, 21, 230, 118,
    160, 638, 76, 338, 211, 27, 4, 1028,
    157, 143, 270, 353, 99, 17, 212, 150,
    89, 336, 117, 2, 307, 348, 191, 334,
    844, 186, 32, 452, 500, 301, 59, 22,
    204, 967, 287, 23, 190, 11, 406, 216,
    365, 106, 175, 916, 97, 205, 385, 291,
    538, 836, 29, 19, 10, 67, 288, 234,
    255, 173, 625, 200, 491, 197, 357, 292,
    119, 207, 14, 373, 85, 343, 322, 148,
    225, 115, 549, 28, 146, 1011, 1133, 48,
    3, 135, 825, 31, 45, 308, 326, 66,
    269, 273, 103, 237, 241, 65, 647, 670,
    390, 18, 71, 91, 217, 35, 154, 279,
    90, 20, 903, 139, 86, 73, 243, 15,
    78, 702, 320, 412, 432, 112, 184, 487,
    252, 878, 108, 36, 174, 540, 865, 1238,
    496, 95, 25, 136, 819, 657, 44, 790,
    121, 55, 137, 56, 141, 30, 823, 93,
    249, 72, 379, 570, 83, 299, 42, 81,
    68, 74, 606, 127, 572, 38, 394, 309,
    46, 110, 235, 476, 321, 313, 679, 488,
    242, 297, 77, 26, 219, 490, 128, 419,
    374, 691, 483, 813, 608, 192, 415, 94,
    129, 413, 161, 305, 7, 203, 107, 319,
    37, 100, 293, 12, 654, 151, 134, 315,
    64, 5, 168, 637, 947, 6, 53, 448,
    125, 1240, 364, 43, 1216, 595, 156, 437,
    224, 8, 41, 155, 24, 131, 39, 9,
    386, 57, 16, 114, 220, 271, 84, 75,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validators_fill_every_slot() {
        for id in 0..=u8::MAX {
            assert_eq!(validator(id).id(), id, "slot 0x{id:02x}");
        }
    }

    /// The collider must take the same slot with a different address, or the
    /// contention test would prove nothing.
    #[test]
    fn colliding_validator_shares_slot() {
        for id in [0x00, 0x07, 0x80, 0xff] {
            let (first, second) = (validator(id), colliding_validator(id));
            assert_eq!(second.id(), id, "slot 0x{id:02x}");
            assert_ne!(first.addr, second.addr, "slot 0x{id:02x}");
        }
    }

    #[test]
    fn sign_recovers_signer_address() {
        use uscribe_verifier::crypto::{chronicle_signed_message, SCHEME_ECDSA};
        let digest =
            chronicle_signed_message(&SCHEME_ECDSA, &[0xab; 32], b"payload", "ipfs://proof");
        for id in [0x00, 0x07, 0x80, 0xff] {
            let v = validator(id);
            let recovered =
                uscribe_verifier::crypto::recover_evm_address(&digest, &v.sign(&digest)).unwrap();
            assert_eq!(recovered, v.addr, "slot 0x{id:02x}");
        }
    }
}
