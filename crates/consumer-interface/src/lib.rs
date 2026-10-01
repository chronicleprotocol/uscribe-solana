//! # uScribe Consumer Interface
//!
//! The verifier and each consumer share this crate. It holds the `poke` ABI:
//! the discriminator, the arguments, the CPI helper, and the poke signer.
//!
//! ## The Poke Signer
//!
//! The verifier signs each `poke` CPI with a PDA of its own program at
//! `["poke", args.digest()]`, where [`PokeArgs::digest`] is a keccak over the
//! arguments. A consumer recomputes that digest from the arguments it
//! receives and requires the signer to be that PDA, see
//! [`PokeArgs::find_signer`].
//!
//! The seeds hold the arguments, thus the signer is not a standing role. It
//! is one address per message, and signing as it is the verifier's signature
//! over exactly those arguments.
//!
//! ---
//!
//! Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>
use anchor_lang::prelude::*;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::keccak;
use solana_program::program::invoke_signed;

/// Anchor discriminator of a consumer's `poke`:
/// `sha256("global:poke")[..8]`.
pub const POKE_DISCRIMINATOR: [u8; 8] = [46, 24, 16, 107, 212, 9, 17, 5];

/// The seed of the poke signer. The full seeds are
/// `["poke", args.digest()]`.
pub const POKE_SIGNER_SEED: &[u8] = b"poke";

/// The arguments of `poke`, in the order Anchor writes them.
#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct PokeArgs {
    pub wat: [u8; 32],
    pub payload: Vec<u8>,
    pub proof_uri: String,
}

impl PokeArgs {
    /// Returns a digest equal to the inner hash of the Chronicle Signed Message
    /// without the scheme tag.
    pub fn digest(&self) -> [u8; 32] {
        keccak::hashv(&[
            &self.wat,
            &keccak::hash(&self.payload).to_bytes(),
            &keccak::hash(self.proof_uri.as_bytes()).to_bytes(),
        ])
        .to_bytes()
    }

    /// Returns the poke signer that must sign a `poke` with these arguments.
    pub fn find_signer(&self, verifier_program: &Pubkey) -> Pubkey {
        self.find_signer_with_bump(verifier_program).0
    }

    /// Returns the poke signer that must sign a `poke` with these arguments,
    /// and its bump.
    pub fn find_signer_with_bump(&self, verifier_program: &Pubkey) -> (Pubkey, u8) {
        let digest = self.digest();
        Pubkey::find_program_address(&[POKE_SIGNER_SEED, &digest], verifier_program)
    }
}

#[error_code(offset = 7000)]
pub enum PokeError {
    #[msg("Poke signer is not the PDA for these poke arguments")]
    WrongPokeSigner,
}

/// Calls `poke` on `consumer_program`, signed by the poke signer that `args`
/// derives under `verifier_program`.
///
/// Account order, which every consumer must accept:
///   0: poke signer (signer)
///   1: consumer (writable)
///   2..: extra, passed on as given
pub fn cpi_poke<'info>(
    verifier_program: &Pubkey,
    consumer_program: AccountInfo<'info>,
    poke_signer: AccountInfo<'info>,
    consumer: AccountInfo<'info>,
    extra: &[AccountInfo<'info>],
    args: PokeArgs,
) -> Result<()> {
    // Fail early if given signer does not match actual one.
    let (actual_signer, bump) = args.find_signer_with_bump(verifier_program);
    require_keys_eq!(*poke_signer.key, actual_signer, PokeError::WrongPokeSigner);

    // Construct the ix call args.
    let mut data = POKE_DISCRIMINATOR.to_vec();
    args.serialize(&mut data)?;

    // Construct the ix call accounts.
    let mut metas = Vec::with_capacity(2 + extra.len());
    let mut infos = Vec::with_capacity(3 + extra.len());

    // Read-only. The poke signer only proves who pokes.
    metas.push(AccountMeta::new_readonly(*poke_signer.key, true));
    infos.push(poke_signer);

    metas.push(AccountMeta::new(*consumer.key, false));
    infos.push(consumer);

    for acc in extra {
        metas.push(AccountMeta {
            pubkey: *acc.key,
            is_signer: acc.is_signer,
            is_writable: acc.is_writable,
        });
        infos.push(acc.clone());
    }

    let program_id = *consumer_program.key;
    infos.push(consumer_program);

    // Construct ix and send poke with signer's seeds.
    let ix = Instruction {
        program_id,
        accounts: metas,
        data,
    };
    let seeds: &[&[u8]] = &[POKE_SIGNER_SEED, &args.digest(), &[bump]];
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

    #[test]
    fn poke_signer_seed_is_pinned() {
        assert_eq!(POKE_SIGNER_SEED, b"poke");
    }
}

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
            prop_assert_eq!(args.digest(), keccak::hash(&words).to_bytes());
        }

        /// A change to any argument changes the poke digest, and so the
        /// signer.
        #[test]
        fn poke_digest_binds_every_argument(
            wat: [u8; 32],
            payload in prop::collection::vec(any::<u8>(), 0..64),
            proof_uri in "[a-z]{0,16}",
            extra: u8,
        ) {
            let args = PokeArgs { wat, payload: payload.clone(), proof_uri: proof_uri.clone() };
            let base = args.digest();
            let mut other = args.clone();
            other.wat[0] ^= 1;
            prop_assert_ne!(base, other.digest());
            let mut other = args.clone();
            other.payload.push(extra);
            prop_assert_ne!(base, other.digest());
            let mut other = args.clone();
            other.proof_uri.push('x');
            prop_assert_ne!(base, other.digest());
            // A byte that moves from the payload to the URI changes it.
            if !payload.is_empty() {
                let mut moved = args.clone();
                let last = moved.payload.pop().unwrap();
                moved.proof_uri.insert(0, last as char);
                prop_assert_ne!(base, moved.digest());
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
