//! The LiteSVM test harness.
//!
//! # Test Naming
//!
//! A name starts with the instruction it drives, so `grep poke_` finds every
//! test of `poke` and a reader of a failure knows the instruction at once.
//!
//! | Form | Use |
//! |---|---|
//! | `<instruction>` | Happy path. |
//! | `<instruction>_<case>` | Additional happy paths. |
//! | `<instruction>_fails_if_<reason>` | A path that must fail. |
//! | `<instruction>_is_<role>_gated` | Only one role can call it. |
//! | `<instruction>_emits_<event>` | Event emission checks. |
//! | `prop_<instruction>_<claim>` | A property test over generated input. |
//!
//! Write `<reason>` as the condition, not as the error name, so
//! `_fails_if_bar_is_zero` rather than `_fails_if_invalid_bar`. Leave articles
//! out.
//!
//! A `prop_` name states the claim the generator ranges over, and it holds for
//! every value the strategy makes. Do not write `any_` or `always_` into it.
//!
//! # Harness
//!
//! The harness loads the compiled programs, so run `cargo xtask build` first.
//! It makes their upgradeable-loader accounts, so the upgrade-authority
//! constraints hold, then gives EVM-style signing and instruction builders.
