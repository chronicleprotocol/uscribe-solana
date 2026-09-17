# Integration

Information on reading a Chronicle (val, age) pair oracle from a Solana program.

You read **one account**: the router.

The router holds the latest `(val, age)`, the pair name, and the scale. It
also holds a pointer to the consumer behind it, but you do not need that
account. A poke of the consumer writes the router in the same transaction,
thus the two never disagree.

| Field | Type | Meaning |
|---|---|---|
| `val` | `u128` | The value, 18-decimal fixed point. |
| `age` | `u64` | The unix time of the value. |
| `name` | `String` | The pair, for example `ETH/USD`. |
| `decimals` | `u8` | The scale of `val`. Always 18. |
| `wat` | `[u8; 32]` | `keccak256(name)`. |

## SDK Usage

Add the SDK:

```toml
[dependencies]
uscribe-single-val-sdk = { git = "https://github.com/chronicleprotocol/uscribe-solana" }
```

Then read the router account. The example below is Anchor, but the SDK needs
only `solana-program`:

```rust
use anchor_lang::prelude::*;
use uscribe_single_val_sdk::{read, ValueAge};

/// The largest age this program accepts. Set it from the heartbeat of the
/// pair, with room for a late poke.
const MAX_AGE: u64 = 3600;

#[derive(Accounts)]
pub struct Quote<'info> {
    /// CHECK: the SDK checks the owner and the PDA. Pin this address.
    pub router: UncheckedAccount<'info>,
}

pub fn quote(ctx: Context<Quote>) -> Result<u128> {
    let ValueAge { val, age } = read(&ctx.accounts.router)?;

    // The oracle does not apply a staleness limit. Each reader applies
    // its own.
    let now = Clock::get()?.unix_timestamp as u64;
    require!(now.saturating_sub(age) <= MAX_AGE, MyError::PriceTooOld);

    Ok(val)
}

#[error_code]
pub enum MyError {
    #[msg("The price is older than this program accepts")]
    PriceTooOld,
}
```

`read` gives an error unless the account is a router of the Chronicle router
program, at its own PDA, with a value. Thus a wrong account cannot pass as a
price.

## Read from a client

The router account has a fixed layout. A client reads it with no program call:

```
offset  size  field
     0     8  discriminator
     8    32  wat
    40    16  val              u128, little-endian
    56     8  age              u64, little-endian
    64    32  consumer_program
    96    32  consumer
   128    32  creator
   160     8  nonce
   168     1  bump
   169     1  decimals
   170     4  name length      u32, little-endian
   174     n  name
```

`val` and `age` sit at the same offsets in a consumer account. Thus one parser
reads both.

## Errors

`read` gives a `ReadError`. As a `ProgramError` each one is `7000 + n`.

| Error | Number | What it means |
|---|---|---|
| `InvalidOwner` | 7000 | The router program does not own the account. |
| `InvalidRoute` | 7001 | The account is too short, or its discriminator is wrong. |
| `WrongRoute` | 7002 | The account is not a router PDA. |
| `NotValAgeStore` | 7003 | The account is too small for a val/age prefix. |
| `NoValue` | 7004 | The router holds no value. Nobody poked it yet. |
| `AccountBorrowFailed` | 7005 | Another borrow holds the account data. |
| `WrongProgram` | 7006 | The given program is not the router program. |
| `CpiFailed` | 7007 | The call to the router failed. |
| `BadReturnData` | 7008 | The router gave no data, or bad data. |

## Licence

MIT. Reading a Chronicle oracle carries no licence obligation. The programs
this SDK reads are under the Business Source License 1.1.
