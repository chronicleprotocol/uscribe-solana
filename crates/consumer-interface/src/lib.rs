//! # uScribe consumer interface
//!
//! The verifier and each consumer share this crate. It holds the `poke` ABI:
//! the discriminator, the arguments, and the CPI helper.

use anchor_lang::prelude::*;
use solana_program::instruction::{AccountMeta, Instruction};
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

/// Calls `poke` on `consumer_program`. The `authority` signs. It is the
/// verifier's config PDA.
///
/// Each consumer must show these accounts:
///   0: authority (signer)   - the verifier PDA. The consumer checks it.
///   1: consumer (writable)  - the account that keeps the value.
///   2..: extra              - passed on without a change.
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
    // Read-only. The authority only proves who pokes. Nothing writes it.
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
    invoke_signed(&ix, &infos, signer_seeds).map_err(Into::into)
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
