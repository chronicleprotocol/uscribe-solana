//! # uScribe LiteSVM Test Suite
//!
//! ## Where a Test Lives
//!
//! A test belongs in the crate it covers when it needs no runtime, so pure
//! functions, constants, error codes and account layouts. It belongs here when
//! it needs accounts, signers, CPI or the clock.
//!
//! One directory per program holds that program's own tests. `system/` holds
//! the tests that span more than one program.
//!
//! A property test belongs in the crate it covers. A run here costs a
//! transaction, so cover a generated range in the crate and pin the cases that
//! matter here.
//!
//! ## Test Naming
//!
//! A name starts with the instruction it drives, so `grep poke_` finds every
//! test of `poke` and a reader of a failure knows the instruction at once.
//!
//! | Form                              | Use                                   |
//! | --------------------------------- | ------------------------------------- |
//! | `<instruction>`                   | Happy path.                           |
//! | `<instruction>_<case>`            | Additional happy paths.               |
//! | `<instruction>_fails_if_<reason>` | A path that must fail.                |
//! | `<instruction>_is_<role>_gated`   | Only one role can call it.            |
//! | `<instruction>_emits_<event>`     | Event emission checks.                |
//! | `prop_<instruction>_<claim>`      | A property test over generated input. |
//!
//! Write `<reason>` as the condition, not as the error name, so
//! `_fails_if_bar_is_zero` rather than `_fails_if_invalid_bar`. Leave articles
//! out.
//!
//! A `prop_` name states the claim the generator ranges over, and it holds for
//! every value the strategy makes. Do not write `any_` or `always_` into it.
//!
//! No single instruction drives a `system/` test, so there a name states the
//! claim and the actor it holds for, as in `relays_can_poke_in_parallel`.
//!
//! ## Fixtures
//!
//! A file names the chain its tests start from once, as `env` at the top. A
//! section that needs another names it `env_<section>`, as its first item. A
//! file testing initialization starts from a bare [`Env::new`], because there
//! the arrangement is the subject.
//!
//! ## Harness
//!
//! [`Env`] loads the compiled programs, so run `cargo xtask build` first. It
//! makes their upgradeable-loader accounts, so the upgrade-authority
//! constraints hold, then gives EVM-style signing and instruction builders.

use anchor_lang::{AnchorDeserialize, Discriminator};
use base64::Engine;
use litesvm::types::{FailedTransactionMetadata, TransactionMetadata};

mod env;
pub mod ix;
pub mod setup;
mod validator;

pub use env::{program_data_address, Env, AGE_INITIAL, SLOT_INITIAL};
pub use ix::{swap, unsign};
pub use validator::{colliding_validator, validator, Validator};

/// What a sent transaction gives back, its metadata either way.
pub type TxResult = Result<TransactionMetadata, FailedTransactionMetadata>;

//------------------------------------------------------------------------------
// Assertions

/// Assert call failed with `code`, either an Anchor error name or a log
/// substring.
#[track_caller]
pub fn assert_err(res: TxResult, code: &str) {
    match res {
        Ok(meta) => panic!("expected {code}, but the call succeeded\n{:#?}", meta.logs),
        Err(fail) => {
            let text = format!("{:?}\n{}", fail.err, fail.meta.logs.join("\n"));
            assert!(text.contains(code), "expected {code}, got\n{text}");
        }
    }
}

//------------------------------------------------------------------------------
// Events

/// Every `T` a transaction emitted, in the order it emitted them.
pub fn events_of<T: Discriminator + AnchorDeserialize>(meta: &TransactionMetadata) -> Vec<T> {
    meta.logs
        .iter()
        .filter_map(|l| l.strip_prefix("Program data: "))
        .filter_map(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
        .filter(|data| data.len() >= 8 && data[..8] == T::DISCRIMINATOR[..])
        .map(|data| T::deserialize(&mut &data[8..]).unwrap())
        .collect()
}

/// The one `T` a transaction emitted.
///
/// Panics if it emitted none, or more than one.
#[track_caller]
pub fn event_of<T: Discriminator + AnchorDeserialize>(meta: &TransactionMetadata) -> T {
    let mut events = events_of::<T>(meta);
    assert_eq!(events.len(), 1, "expected exactly one event of this type");
    events.pop().unwrap()
}
