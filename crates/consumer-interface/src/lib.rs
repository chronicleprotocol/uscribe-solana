//! # uScribe consumer interface
//!
//! The verifier and each consumer share this crate. It holds the `poke` ABI:
//! the discriminator, the arguments, the CPI helper, and the poke authority.
//!
//! ## The poke authority
//!
//! The verifier signs each `poke` CPI with a PDA of its own program at
//! `["poke", poke_digest(args)]`, where [`poke_digest`] is a keccak over the
//! arguments. A consumer recomputes that digest from the arguments it
//! receives and requires the signer to be that PDA, see
//! [`expected_poke_authority`].
//!
//! The digest is not the message the validators signed. How the verifier
//! checks a message, with which scheme and which signing prefix, is its own
//! business. The consumer binds only what it received.
//!
//! Solana passes a signer flag on through CPI. Thus a program the verifier
//! pokes can pass the authority on to another program. A fixed authority
//! would then be a bearer token: any program could poke any consumer with
//! any payload. An authority derived from the arguments is worth nothing
//! away from them. A changed payload gives a different digest, thus a
//! different PDA, and the consumer refuses it.

use anchor_lang::prelude::*;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::keccak;
use solana_program::program::invoke_signed;

/// Anchor discriminator of a consumer's `poke`:
/// `sha256("global:poke")[..8]`.
pub const POKE_DISCRIMINATOR: [u8; 8] = [46, 24, 16, 107, 212, 9, 17, 5];

/// The arguments of `poke`, in the order Anchor writes them.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct PokeArgs {
    pub wat: [u8; 32],
    pub payload: Vec<u8>,
    pub proof_uri: String,
}

/// The seed of the poke authority. The full seeds are
/// `["poke", poke_digest(args)]`.
pub const POKE_AUTHORITY_SEED: &[u8] = b"poke";

/// The digest of `args`:
/// `keccak(wat ++ keccak(payload) ++ keccak(proof_uri))`.
///
/// Each part is one 32-byte word. Thus the layout is fixed, and the payload
/// and the URI cannot run into each other. It is the inner hash of the
/// Chronicle Signed Message without the scheme word.
pub fn poke_digest(args: &PokeArgs) -> [u8; 32] {
    keccak::hashv(&[
        &args.wat,
        &keccak::hash(&args.payload).to_bytes(),
        &keccak::hash(args.proof_uri.as_bytes()).to_bytes(),
    ])
    .to_bytes()
}

/// Returns the poke authority of `verifier_program` for a poke digest, and
/// its bump.
pub fn poke_authority(verifier_program: &Pubkey, digest: &[u8; 32]) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[POKE_AUTHORITY_SEED, digest], verifier_program)
}

/// Returns the poke authority that must sign a `poke` with `args`. A
/// consumer compares it with the signer it received.
pub fn expected_poke_authority(verifier_program: &Pubkey, args: &PokeArgs) -> Pubkey {
    poke_authority(verifier_program, &poke_digest(args)).0
}

#[error_code(offset = 7000)]
pub enum PokeError {
    #[msg("Poke authority is not the PDA for these poke arguments")]
    WrongPokeAuthority,
}

/// Calls `poke` on `consumer_program` from `verifier_program`. It derives
/// the poke authority for `args`, requires `authority` to be that account,
/// and signs with its seeds. Thus the caller cannot sign with anything but
/// the authority for the arguments it sends.
///
/// Each consumer must show these accounts:
///   0: authority (signer)   - the poke authority. The consumer checks it
///                             against [`expected_poke_authority`].
///   1: consumer (writable)  - the account that keeps the value.
///   2..: extra              - passed on without a change.
pub fn cpi_poke<'info>(
    verifier_program: &Pubkey,
    consumer_program: AccountInfo<'info>,
    authority: AccountInfo<'info>,
    store: AccountInfo<'info>,
    extra: &[AccountInfo<'info>],
    args: PokeArgs,
) -> Result<()> {
    let digest = poke_digest(&args);
    let (expected, bump) = poke_authority(verifier_program, &digest);
    require_keys_eq!(*authority.key, expected, PokeError::WrongPokeAuthority);
    let seeds: &[&[u8]] = &[POKE_AUTHORITY_SEED, &digest, &[bump]];

    let mut data = POKE_DISCRIMINATOR.to_vec();
    args.serialize(&mut data)?;

    let mut metas = Vec::with_capacity(2 + extra.len());
    // Read-only. The authority only proves who pokes.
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

    let ix = Instruction {
        program_id: *consumer_program.key,
        accounts: metas,
        data,
    };
    infos.push(consumer_program);
    invoke_signed(&ix, &infos, &[seeds]).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use solana_program::hash::hash;

    #[test]
    fn poke_discriminator_matches_anchor_preimage() {
        assert_eq!(POKE_DISCRIMINATOR, hash(b"global:poke").to_bytes()[..8]);
    }
}

// `PokeArgs` is the sender/receiver ABI, so it must survive Borsh unchanged.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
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

        /// The poke digest is three words hashed: the wat, the keccak of the
        /// payload, and the keccak of the URI.
        #[test]
        fn poke_digest_is_the_keccak_of_three_words(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..128),
            proof_uri in ".{0,64}",
        ) {
            let args = PokeArgs { wat, payload: payload.clone(), proof_uri: proof_uri.clone() };
            let mut words = wat.to_vec();
            words.extend_from_slice(&keccak::hash(&payload).to_bytes());
            words.extend_from_slice(&keccak::hash(proof_uri.as_bytes()).to_bytes());
            prop_assert_eq!(poke_digest(&args), keccak::hash(&words).to_bytes());
        }

        /// A change to any argument changes the poke digest, and so the
        /// authority.
        #[test]
        fn poke_digest_binds_every_argument(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..64),
            proof_uri in "[a-z]{0,16}",
            extra: u8,
        ) {
            let args = PokeArgs { wat, payload: payload.clone(), proof_uri: proof_uri.clone() };
            let base = poke_digest(&args);
            let mut other = args.clone();
            other.wat[0] ^= 1;
            prop_assert_ne!(base, poke_digest(&other));
            let mut other = args.clone();
            other.payload.push(extra);
            prop_assert_ne!(base, poke_digest(&other));
            let mut other = args.clone();
            other.proof_uri.push('x');
            prop_assert_ne!(base, poke_digest(&other));
            // A byte that moves from the payload to the URI changes it.
            if !payload.is_empty() {
                let mut moved = args.clone();
                let last = moved.payload.pop().unwrap();
                moved.proof_uri.insert(0, last as char);
                prop_assert_ne!(base, poke_digest(&moved));
            }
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
