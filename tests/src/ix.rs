//! Instruction builders, one module per program, grouped by uscribe.
//!
//! A builder is pure, so a test can alter what it gives back before sending
//! it. [`swap`] is the usual alteration.

use anchor_lang::prelude::Pubkey;
use solana_sdk::instruction::Instruction;

/// Points the account meta at `key` to `other` instead, so a test can hand an
/// instruction an account it must refuse.
///
/// Panics if the instruction carries no `key`.
#[track_caller]
pub fn swap(ix: &mut Instruction, key: Pubkey, other: Pubkey) {
    let meta = ix
        .accounts
        .iter_mut()
        .find(|m| m.pubkey == key)
        .expect("instruction carries no such account");
    meta.pubkey = other;
}

/// Drops the signer flag from `key`, so the program sees an account that did
/// not sign.
///
/// Panics if the instruction carries no `key`.
#[track_caller]
pub fn unsign(ix: &mut Instruction, key: Pubkey) {
    let meta = ix
        .accounts
        .iter_mut()
        .find(|m| m.pubkey == key)
        .expect("instruction carries no such account");
    meta.is_signer = false;
}

//------------------------------------------------------------------------------
// Verifier

pub mod verifier {
    //! The verifier program.

    use anchor_lang::prelude::Pubkey;
    use anchor_lang::{InstructionData, ToAccountMetas};
    use consumer_interface::PokeArgs;
    use solana_sdk::instruction::{AccountMeta, Instruction};
    use solana_sdk_ids::system_program;
    use uscribe_verifier as program;
    use uscribe_verifier::crypto::Signature;
    use uscribe_verifier::{PokeScratch, VerifierConfig};

    use crate::env::program_data_address;

    /// The shared shape of every instruction only the owner can call.
    fn owner_gated(authority: Pubkey, data: Vec<u8>) -> Instruction {
        Instruction {
            program_id: program::ID,
            accounts: program::accounts::OwnerOnly {
                config: VerifierConfig::find_pda().0,
                authority,
            }
            .to_account_metas(None),
            data,
        }
    }

    pub fn init(owner: Pubkey, bar: u8, payer: Pubkey) -> Instruction {
        Instruction {
            program_id: program::ID,
            accounts: program::accounts::Init {
                config: VerifierConfig::find_pda().0,
                payer,
                program: program::ID,
                program_data: program_data_address(&program::ID),
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: program::instruction::Init { owner, bar }.data(),
        }
    }

    //--------------------------------------------------------------------------
    // Management

    pub fn set_owner(authority: Pubkey, new_owner: Pubkey) -> Instruction {
        owner_gated(
            authority,
            program::instruction::SetOwner { new_owner }.data(),
        )
    }

    pub fn set_bar(authority: Pubkey, bar: u8) -> Instruction {
        owner_gated(authority, program::instruction::SetBar { bar }.data())
    }

    pub fn lift(authority: Pubkey, validators: Vec<[u8; 20]>) -> Instruction {
        owner_gated(authority, program::instruction::Lift { validators }.data())
    }

    pub fn drop(authority: Pubkey, ids: Vec<u8>) -> Instruction {
        owner_gated(authority, program::instruction::Drop { ids }.data())
    }

    //--------------------------------------------------------------------------
    // Poke Verification

    pub fn poke_open(payer: Pubkey, wat: [u8; 32], digest: [u8; 32]) -> Instruction {
        Instruction {
            program_id: program::ID,
            accounts: program::accounts::PokeOpen {
                config: VerifierConfig::find_pda().0,
                scratch: PokeScratch::find_pda(&payer, &wat).0,
                payer,
                system_program: system_program::ID,
            }
            .to_account_metas(None),
            data: program::instruction::PokeOpen { wat, digest }.data(),
        }
    }

    pub fn poke_accumulate(payer: Pubkey, wat: [u8; 32], sigs: Vec<Signature>) -> Instruction {
        Instruction {
            program_id: program::ID,
            accounts: program::accounts::PokeAccumulate {
                config: VerifierConfig::find_pda().0,
                scratch: PokeScratch::find_pda(&payer, &wat).0,
                payer,
            }
            .to_account_metas(None),
            data: program::instruction::PokeAccumulate { sigs }.data(),
        }
    }

    pub fn poke_verify(payer: Pubkey, wat: [u8; 32]) -> Instruction {
        Instruction {
            program_id: program::ID,
            accounts: program::accounts::PokeVerify {
                config: VerifierConfig::find_pda().0,
                scratch: PokeScratch::find_pda(&payer, &wat).0,
            }
            .to_account_metas(None),
            data: program::instruction::PokeVerify {}.data(),
        }
    }

    pub fn poke_finalize(
        payer: Pubkey,
        consumer_program: Pubkey,
        consumer: Pubkey,
        args: PokeArgs,
        extra: Vec<AccountMeta>,
    ) -> Instruction {
        let (poke_signer, _bump) = args.find_signer(&program::ID);
        let mut accounts = program::accounts::PokeFinalize {
            config: VerifierConfig::find_pda().0,
            scratch: PokeScratch::find_pda(&payer, &args.wat).0,
            payer,
            poke_signer,
            consumer_program,
            consumer,
        }
        .to_account_metas(None);
        accounts.extend(extra);

        Instruction {
            program_id: program::ID,
            accounts,
            data: program::instruction::PokeFinalize {
                wat: args.wat,
                payload: args.payload,
                proof_uri: args.proof_uri,
            }
            .data(),
        }
    }

    pub fn poke_close(payer: Pubkey, wat: [u8; 32]) -> Instruction {
        Instruction {
            program_id: program::ID,
            accounts: program::accounts::PokeClose {
                scratch: PokeScratch::find_pda(&payer, &wat).0,
                payer,
            }
            .to_account_metas(None),
            data: program::instruction::PokeClose {}.data(),
        }
    }
}

//------------------------------------------------------------------------------
// single_val

pub mod single_val {
    //! The programs of the single_val uscribe.

    //--------------------------------------------------------------------------
    // Consumer

    pub mod consumer {
        //! The single_val consumer program.

        use anchor_lang::prelude::Pubkey;
        use anchor_lang::{InstructionData, ToAccountMetas};
        use solana_sdk::instruction::Instruction;
        use solana_sdk_ids::system_program;
        use uscribe_single_val_consumer as program;
        use uscribe_single_val_router as router;
        use uscribe_verifier::VerifierConfig;

        use crate::env::program_data_address;

        pub fn init_factory(payer: Pubkey) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::InitFactory {
                    factory: program::Factory::find_pda().0,
                    verifier_program: uscribe_verifier::ID,
                    verifier_config: VerifierConfig::find_pda().0,
                    router_program: router::ID,
                    payer,
                    program: program::ID,
                    program_data: program_data_address(&program::ID),
                    verifier_program_data: program_data_address(&uscribe_verifier::ID),
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: program::instruction::InitFactory {}.data(),
            }
        }

        pub fn create(
            creator: Pubkey,
            payer: Pubkey,
            router: Pubkey,
            name: &str,
            nonce: u64,
        ) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::Create {
                    factory: program::Factory::find_pda().0,
                    child: program::Consumer::find_pda(&creator, nonce).0,
                    creator,
                    router,
                    payer,
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: program::instruction::Create {
                    name: name.to_string(),
                    nonce,
                }
                .data(),
            }
        }

        //----------------------------------------------------------------------
        // Read Interface

        pub fn wat(consumer: Pubkey) -> Instruction {
            read_only(consumer, program::instruction::Wat {}.data())
        }

        pub fn name(consumer: Pubkey) -> Instruction {
            read_only(consumer, program::instruction::Name {}.data())
        }

        pub fn read(consumer: Pubkey) -> Instruction {
            read_only(consumer, program::instruction::Read {}.data())
        }

        /// The shared shape of every instruction that only reads.
        fn read_only(consumer: Pubkey, data: Vec<u8>) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::Read { consumer }.to_account_metas(None),
                data,
            }
        }
    }

    //--------------------------------------------------------------------------
    // Router

    pub mod router {
        //! The single_val router program.

        use anchor_lang::prelude::Pubkey;
        use anchor_lang::{InstructionData, ToAccountMetas};
        use solana_sdk::instruction::Instruction;
        use solana_sdk_ids::system_program;
        use uscribe_single_val_router as program;

        use crate::env::program_data_address;

        pub fn init_factory(owner: Pubkey, payer: Pubkey) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::InitFactory {
                    factory: program::Factory::find_pda().0,
                    payer,
                    program: program::ID,
                    program_data: program_data_address(&program::ID),
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: program::instruction::InitFactory { owner }.data(),
            }
        }

        pub fn create(creator: Pubkey, payer: Pubkey, name: &str, nonce: u64) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::Create {
                    factory: program::Factory::find_pda().0,
                    router: program::Router::find_pda(&creator, nonce).0,
                    creator,
                    payer,
                    system_program: system_program::ID,
                }
                .to_account_metas(None),
                data: program::instruction::Create {
                    name: name.to_string(),
                    nonce,
                }
                .data(),
            }
        }

        pub fn init_router(
            router: Pubkey,
            consumer_program: Pubkey,
            consumer: Pubkey,
            creator: Pubkey,
        ) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::InitRouter {
                    router,
                    consumer_program,
                    consumer,
                    creator,
                }
                .to_account_metas(None),
                data: program::instruction::InitRouter {}.data(),
            }
        }

        pub fn set_owner(authority: Pubkey, new_owner: Pubkey) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::SetOwner {
                    factory: program::Factory::find_pda().0,
                    authority,
                }
                .to_account_metas(None),
                data: program::instruction::SetOwner { new_owner }.data(),
            }
        }

        pub fn set_consumer(
            router: Pubkey,
            consumer_program: Pubkey,
            consumer: Pubkey,
            authority: Pubkey,
        ) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::SetConsumer {
                    factory: program::Factory::find_pda().0,
                    router,
                    consumer_program,
                    consumer,
                    authority,
                }
                .to_account_metas(None),
                data: program::instruction::SetConsumer {}.data(),
            }
        }

        pub fn pull(router: Pubkey, consumer: Pubkey) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::Pull { router, consumer }.to_account_metas(None),
                data: program::instruction::Pull {}.data(),
            }
        }

        pub fn read(router: Pubkey) -> Instruction {
            Instruction {
                program_id: program::ID,
                accounts: program::accounts::Read { router }.to_account_metas(None),
                data: program::instruction::Read {}.data(),
            }
        }
    }
}
