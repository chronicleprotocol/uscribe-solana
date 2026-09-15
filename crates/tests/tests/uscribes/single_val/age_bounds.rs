//! Future-age tests for the single-val consumer.
//!
//! These tests DEMONSTRATE A BUG. They are not a specification of wanted
//! behaviour. Each one that asserts success shows an accepted poke that a
//! clock bound would refuse.
//!
//! `poke` holds one rule on the age:
//!
//! ```ignore
//! require!(age > consumer.age, ValError::StaleMessage);
//! ```
//!
//! The `age` comes from the signed payload. No program reads `Clock`. Thus
//! nothing limits the age from above. An age far after the present passes.
//!
//! The consequence is permanent. A single message with `age = u48::MAX` sets
//! a bar that no later message can pass, because the ABI carries `age` as a
//! `uint48`. Relaying is permissionless, but that does not help: the barrier
//! is the stored age, not the caller. The owner has no lever that clears it.
//!
//! The EVM Scribe refuses a future age. See `Scribe.sol`:
//! https://github.com/chronicleprotocol/scribe/blob/main/src/Scribe.sol#L99
//!
//! `age` sits inside the signed payload, so a future age needs `bar`
//! validator signatures. The exposure is therefore a compromised or faulty
//! validator quorum. A clock bound is defence in depth: it turns an
//! unrecoverable brick into a temporary one.

use solana_sdk::clock::Clock;
use uscribe_tests::*;

/// The widest `age` the ABI can carry: `uint48`.
const U48_MAX: u64 = (1u64 << 48) - 1;

/// A plausible "now" on chain: 2025-09-15T00:00:00Z.
const NOW: i64 = 1_757_894_400;

const ONE_YEAR: i64 = 365 * 24 * 60 * 60;

/// Moves the SVM clock to `unix_timestamp`. The programs never read it. The
/// tests set it so that a reader sees how far each accepted age sits after
/// the present.
fn set_clock(env: &mut Env, unix_timestamp: i64) {
    let mut clock: Clock = env.svm.get_sysvar();
    clock.unix_timestamp = unix_timestamp;
    env.svm.set_sysvar(&clock);
}

fn on_chain_now(env: &Env) -> i64 {
    env.svm.get_sysvar::<Clock>().unix_timestamp
}

//------------------------------------------------------------------------------
// Future ages

/// BUG: an age far after the on-chain clock passes. The EVM Scribe refuses
/// this case.
#[test]
fn poke_accepts_an_age_a_century_in_the_future() {
    let mut env = Env::bootstrapped();
    set_clock(&mut env, NOW);
    let consumer = env.create_consumer("ETH/USD");

    let future_age = (NOW + 100 * ONE_YEAR) as u64;
    env.poke(&consumer, future_age, 7 * E18).unwrap();

    let s = env.consumer_state(&consumer);
    assert_eq!(s.age, future_age);
    assert!(
        s.age as i64 > on_chain_now(&env),
        "the consumer stored an age that has not happened yet"
    );
}

/// BUG: a future age is a permanent denial of service. One message with
/// `age = u48::MAX` sets a bar that no honest message can pass, because the
/// ABI cannot carry a larger age. The consumer keeps that value forever.
#[test]
fn poke_fails_forever_after_an_age_of_u48_max() {
    let mut env = Env::bootstrapped();
    set_clock(&mut env, NOW);
    let consumer = env.create_consumer("ETH/USD");

    env.poke(&consumer, U48_MAX, 1 * E18).unwrap();

    // Every honest poke now fails. The ABI has no age above `U48_MAX`.
    let honest_ages = [NOW as u64, (NOW + ONE_YEAR) as u64, U48_MAX - 1, U48_MAX];
    for age in honest_ages {
        assert_err(env.poke(&consumer, age, 3000 * E18), "StaleMessage");
    }

    let s = env.consumer_state(&consumer);
    assert_eq!(s.val, 1 * E18, "the poisoned value stays");
    assert_eq!(s.age, U48_MAX);
}

/// BUG: the brick survives the owner's only recovery lever. `offboard` zeroes
/// the value and `onboard` re-enables poking, but neither resets `age`. Thus
/// the consumer stays stuck at zero.
#[test]
fn onboard_does_not_clear_an_age_of_u48_max() {
    let mut env = Env::bootstrapped();
    set_clock(&mut env, NOW);
    let consumer = env.create_consumer("ETH/USD");
    let owner = env.factory_owner.insecure_clone();

    env.poke(&consumer, U48_MAX, 1 * E18).unwrap();
    env.offboard_as(&owner, &consumer, false).unwrap();
    env.offboard_as(&owner, &consumer, true).unwrap();

    let s = env.consumer_state(&consumer);
    assert_eq!(s.age, U48_MAX, "offboard/onboard leaves the age alone");
    assert!(!s.offboarded);

    assert_err(
        env.poke(&consumer, (NOW + ONE_YEAR) as u64, 3000 * E18),
        "StaleMessage",
    );
    assert_eq!(env.consumer_state(&consumer).val, 0, "the feed is dead");
}
