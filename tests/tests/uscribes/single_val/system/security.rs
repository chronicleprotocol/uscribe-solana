//! Security properties.

use anchor_lang::{InstructionData, ToAccountMetas};
use consumer_interface::PokeArgs;
use solana_sdk::instruction::Instruction;
use solana_sdk::signature::Signer;
use uscribe_single_val_consumer as consumer;
use uscribe_single_val_consumer::encode_poke_payload;
use uscribe_tests::setup::single_val as sv;
use uscribe_tests::*;

/// A consumer only trusts the verifier its factory bound. The rogue-verifier
/// signs the same digest with the same seeds. However, it does so under its
/// own id, so the program behind the signature is not trusted by consumers.
#[test]
fn rogue_verifier_cannot_poke_consumer() {
    let mut env = sv::wired();
    sv::join(&mut env);
    env.install(rogue_verifier::ID, "rogue_verifier", env.payer.pubkey());

    let args = PokeArgs {
        wat: sv::wat(sv::NAME),
        payload: encode_poke_payload(sv::VAL, sv::AGE).unwrap(),
        proof_uri: sv::PROOF_URI.to_string(),
    };
    let (poke_signer, _bump) = args.find_signer(&rogue_verifier::ID);

    let mut accounts = rogue_verifier::accounts::Poke {
        poke_signer,
        consumer_program: consumer::ID,
        consumer: sv::consumer_pda(&env),
    }
    .to_account_metas(None);
    accounts.extend(sv::router_metas(&env));

    let ix = Instruction {
        program_id: rogue_verifier::ID,
        accounts,
        data: rogue_verifier::instruction::Poke { args }.data(),
    };
    assert_err(env.send(ix, &[]), "NotVerifier");
    assert_eq!(sv::consumer(&env).val, 0, "nothing was written");
}
