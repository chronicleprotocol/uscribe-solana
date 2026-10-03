# Chronicle uScribe `single_val` SDK

Information on reading a Chronicle uScribe `single_val` oracle.

## SDK Usage

Add the SDK:

```toml
[dependencies]
uscribe-single-val-sdk = { git = "https://github.com/chronicleprotocol/uscribe-solana" }
```

Then read the router account. The example below is Anchor, but the SDK needs
only the `solana-account-info`, `solana-program-error` and `solana-pubkey`
crates, at whichever framework version you use:

```rust
use anchor_lang::prelude::*;
use uscribe_single_val_sdk::{read, UScribeSingleValueData};

/// The oracle this program reads.
const ORACLE: Pubkey = pubkey!("EZB5fAEoqtDKDdScbTTrYuL9B4RbKyjMEatTK7gZw1uP");

/// The largest age this program accepts. Set it according to the oracle's
/// heartbeat configuration.
const MAX_AGE: u64 = 3600;

#[derive(Accounts)]
pub struct Quote<'info> {
    /// CHECK: pinned by address. The SDK checks the owner and the discriminator.
    #[account(address = ORACLE)]
    pub oracle: UncheckedAccount<'info>,
}

pub fn quote(ctx: Context<Quote>) -> Result<u128> {
    let UScribeSingleValueData { val, age, .. } =
        read(&ctx.accounts.oracle).map_err(ProgramError::from)?;

    let now = Clock::get()?.unix_timestamp as u64;
    require!(now.saturating_sub(age) <= MAX_AGE, MyError::OracleStale);

    Ok(val)
}

#[error_code]
pub enum MyError {
    #[msg("oracle is stale")]
    OracleStale,
}

fn main() {}
```

`read` fails unless the account is a router of the Chronicle router program
with a value.

> [!WARNING]
> **Pin the oracle's address.**
>
> `read` checks that the Chronicle router program owns the account and that it
> carries a router discriminator. It does not, and cannot, check *which* oracle
> the account serves.

## Errors

`read` gives a `ReadError`. As a `ProgramError` each one is `7000 + n`.

| Error                 | Number | What it means                                            |
| --------------------- | ------ | -------------------------------------------------------- |
| `InvalidOwner`        | 7000   | The router program does not own the account.             |
| `InvalidRouter`       | 7001   | The account is too short, or its discriminator is wrong. |
| `NoValue`             | 7002   | The oracle holds no value. Nobody poked it yet.          |
| `AccountBorrowFailed` | 7003   | Another borrow holds the account data.                   |

## Licence

MIT. Reading a Chronicle oracle carries no licence obligation. The programs
this SDK reads are under the Business Source License 1.1.
