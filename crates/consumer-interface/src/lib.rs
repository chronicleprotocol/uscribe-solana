//! # uScribe consumer interface + helpers
//!
//! Shared between the verifier (the poke entrypoint) and any consumer:
//!
//! - `scheme_ecdsa` / `chronicle_signed_message`
//! - the `poke(wat, age, payload)` ABI (discriminator + CPI helper) the
//!   verifier drives pokes with.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::instruction::{AccountMeta, Instruction};
use anchor_lang::solana_program::keccak;
use anchor_lang::solana_program::program::invoke_signed;

/// Anchor discriminator for a consumer's `poke(wat, payload, proof_uri)`
/// instruction: `sha256("global:poke")[..8]`.
pub const POKE_DISCRIMINATOR: [u8; 8] = [46, 24, 16, 107, 212, 9, 17, 5];

/// Arguments of a consumer's `poke`, in Anchor instruction-argument order.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct PokeArgs {
    pub wat: [u8; 32],
    pub payload: Vec<u8>,
    pub proof_uri: String,
}

/// CPIs `poke` on `consumer_program`, signed by `authority` (the verifier's
/// config PDA). 
/// Account layout the consumer must expose:
///   0: authority (signer)  - the verifier PDA; checked by the consumer
///   1: store (writable)    - the per-wat store
///   2..: extra             - consumer-specific, forwarded verbatim
pub fn cpi_poke<'info>(
    consumer_program: AccountInfo<'info>,
    authority: AccountInfo<'info>,
    store: AccountInfo<'info>,
    extra: &[AccountInfo<'info>],
    args: PokeArgs,
    signer_seeds: &[&[&[u8]]],
) -> Result<()> {
    let mut data = POKE_DISCRIMINATOR.to_vec();
    args.serialize(&mut data)?;

    let mut metas = Vec::with_capacity(2 + extra.len());
    metas.push(AccountMeta::new_readonly(*authority.key, true));
    metas.push(AccountMeta::new(*store.key, false));

    let mut infos = Vec::with_capacity(3 + extra.len());
    infos.push(authority);
    infos.push(store);
    for acc in extra {
        metas.push(AccountMeta {
            pubkey: *acc.key,
            is_signer: acc.is_signer,
            is_writable: acc.is_writable,
        });
        infos.push(acc.clone());
    }

    let ix = Instruction { program_id: *consumer_program.key, accounts: metas, data };
    infos.push(consumer_program);
    invoke_signed(&ix, &infos, signer_seeds).map_err(Into::into)
}

/// The "ECDSA" scheme tag, right-padded to 32 bytes (Solidity `bytes32`).
pub fn scheme_ecdsa() -> [u8; 32] {
    let mut s = [0u8; 32];
    s[..5].copy_from_slice(b"ECDSA");
    s
}

/// `keccak256("\x19Chronicle Signed Message:\n32" ++ keccak256(scheme ++ wat ++
/// payload ++ proofURI))` — byte-identical to the EVM oracle.
pub fn chronicle_signed_message(
    scheme: &[u8; 32],
    wat: &[u8; 32],
    payload: &[u8],
    proof_uri: &str,
) -> [u8; 32] {
    let mut inner = Vec::with_capacity(64 + payload.len() + proof_uri.len());
    inner.extend_from_slice(scheme);
    inner.extend_from_slice(wat);
    inner.extend_from_slice(payload);
    inner.extend_from_slice(proof_uri.as_bytes());
    let inner_hash = keccak::hash(&inner).to_bytes();

    let mut outer = Vec::with_capacity(29 + 32);
    outer.extend_from_slice(b"\x19Chronicle Signed Message:\n32");
    outer.extend_from_slice(&inner_hash);
    keccak::hash(&outer).to_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::solana_program::hash::hash;

    #[test]
    fn poke_discriminator_matches_anchor_preimage() {
        assert_eq!(POKE_DISCRIMINATOR, hash(b"global:poke").to_bytes()[..8]);
    }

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
        // ++ payload ++ proofURI)).
        let mut inner = Vec::new();
        inner.extend_from_slice(&scheme);
        inner.extend_from_slice(&wat);
        inner.extend_from_slice(payload);
        inner.extend_from_slice(proof_uri.as_bytes());
        let mut outer = b"\x19Chronicle Signed Message:\n32".to_vec();
        outer.extend_from_slice(&keccak::hash(&inner).to_bytes());
        assert_eq!(msg_hash, keccak::hash(&outer).to_bytes());

        // Golden vector: any change to the construction breaks EVM
        // compatibility, so freeze the expected digest.
        assert_eq!(
            msg_hash,
            [
                15, 120, 170, 133, 35, 251, 223, 118, 229, 51, 220, 43, 154, 184, 249, 58, 38, 222, 41, 9, 24, 217, 109, 35, 81, 187, 113, 125, 28, 225, 173, 176
            ]
        );
    }
}

// Property tests over the wire format shared with EVM uScribe: the digest
// must depend on every input, and `PokeArgs` must survive Borsh unchanged.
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

        /// **The payload/proofURI boundary is not bound by the digest.** The
        /// preimage is `scheme ‖ wat ‖ payload ‖ proofURI` with no length
        /// delimiters (byte-identical to EVM uScribe), so moving bytes across
        /// that boundary keeps the signatures valid — a relayer can re-split
        /// `(payload, proofURI)` freely.
        ///
        /// This is safe **only because consumers pin their payload length**:
        /// the val consumer requires exactly 64 bytes, so every re-split is
        /// rejected. A consumer accepting variable-length payloads must
        /// disambiguate some other way, or a relayer could shift proofURI
        /// bytes into the value. This test pins the property so the
        /// requirement can't be forgotten.
        #[test]
        fn digest_does_not_bind_the_payload_uri_boundary(
            wat: [u8; 32],
            a in "[a-z]{1,16}",
            b in "[a-z]{1,16}",
        ) {
            let split = digest(&wat, a.as_bytes(), &b);
            let joined = digest(&wat, format!("{a}{b}").as_bytes(), "");
            prop_assert_eq!(split, joined, "the concatenation is delimiter-free by design");
        }

        /// `PokeArgs` is the sender/receiver ABI: it must round-trip exactly.
        #[test]
        fn poke_args_round_trip(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..128),
            proof_uri in ".{0,64}",
        ) {
            let args = PokeArgs { wat, payload: payload.clone(), proof_uri: proof_uri.clone() };
            let mut bytes = vec![];
            args.serialize(&mut bytes).unwrap();
            let back = PokeArgs::deserialize(&mut bytes.as_slice()).unwrap();
            prop_assert_eq!(back.wat, wat);
            prop_assert_eq!(back.payload, payload);
            prop_assert_eq!(back.proof_uri, proof_uri);
        }

        /// Borsh writes a struct as its fields back-to-back, which is why the
        /// consumer can take `PokeArgs` where the CPI serializes the fields.
        #[test]
        fn poke_args_encodes_as_its_fields(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..64),
            proof_uri in ".{0,32}",
        ) {
            let mut as_struct = vec![];
            PokeArgs { wat, payload: payload.clone(), proof_uri: proof_uri.clone() }
                .serialize(&mut as_struct)
                .unwrap();

            let mut as_fields = vec![];
            wat.serialize(&mut as_fields).unwrap();
            payload.serialize(&mut as_fields).unwrap();
            proof_uri.serialize(&mut as_fields).unwrap();

            prop_assert_eq!(as_struct, as_fields);
        }
    }
}
