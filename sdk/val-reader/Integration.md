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

## What a router guarantees

`create` on the router program is permissionless. Anyone can make a router,
give it any `name`, and point it at any account. So the program id, the
account type and the PDA derivation tell you that an account is a router.
They do not tell you whose router it is.

| `read` checks | `read` cannot check |
|---|---|
| The router program owns the account. | Who made the router. |
| The account is a `Router`, not another type. | Where the value came from. |
| The account sits at its own `["router", creator, nonce]` PDA. | Whether the `name` and `wat` are truthful. |
| `age` is not zero. | Whether `age` is recent. |

The `name`, the `wat` and the `decimals` are fields the creator wrote. They
are labels, not proof. Two routers can both carry `name = "ETH/USD"` and hold
different numbers, and nothing on chain marks one of them as the real one.

The address is therefore the identity of a feed. Choose the router address
you trust, record it, and compare each account you receive against that
record. `read` then parses the account and checks its shape.

Get the addresses of the Chronicle feeds from
[chroniclelabs.org](https://chroniclelabs.org), and confirm them through a
second channel before you commit them.

### Pin the address

To *pin* an address is to fix it in advance and compare on every read. Put it
in a constant, or in a state account only your authority can write:

```rust
// Fixed at compile time.
const ETH_USD_ROUTER: Pubkey = pubkey!("...");

#[derive(Accounts)]
pub struct Quote<'info> {
    /// CHECK: `address` pins it; the SDK then parses it.
    #[account(address = ETH_USD_ROUTER)]
    pub router: UncheckedAccount<'info>,
}
```

```rust
// Or written once by your admin, and checked by `has_one`.
#[account]
pub struct Market {
    pub router: Pubkey,
    // ...
}

#[derive(Accounts)]
pub struct Quote<'info> {
    #[account(has_one = router)]
    pub market: Account<'info, Market>,
    /// CHECK: `has_one` on `market` pins it.
    pub router: UncheckedAccount<'info>,
}
```

Each of the patterns below skips the comparison, and lets the caller pick the
router. Avoid them:

* Taking the router as an `UncheckedAccount` and calling `read` with no
  address comparison.
* Finding a feed by `name` or by `wat`, on chain or off chain.
* Finding a feed with `getProgramAccounts` over the router program.
* Taking a router address from instruction data, or from a list in
  `remaining_accounts`.

## SDK Usage

Add the SDK:

```toml
[dependencies]
uscribe-val-reader = { git = "https://github.com/chronicleprotocol/uscribe-solana" }
```

Then read the router account. The example below is Anchor, but the SDK needs
only `solana-program`:

```rust
use anchor_lang::prelude::*;
use uscribe_val_reader::{read, ValueAge};

/// The router you trust. Pin it. See "What a router guarantees".
const ETH_USD_ROUTER: Pubkey = pubkey!("...");

/// The largest age this program accepts. Set it from the heartbeat of the
/// pair, with room for a late poke.
const MAX_AGE: u64 = 3600;

#[derive(Accounts)]
pub struct Quote<'info> {
    /// CHECK: `address` pins the feed. The SDK then checks the owner, the
    /// type and the PDA, and parses the value.
    #[account(address = ETH_USD_ROUTER)]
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
program, at its own PDA, with a value. It does not say who made that router.
The `address` constraint above does that part, so keep the two together.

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

A client pins the address as well. Read the one account you trust by its
address, rather than scanning the program for a `name`.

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

These errors cover the shape of the account. They do not cover its origin,
because the SDK cannot know which creator you trust. Your address comparison
covers that.

## Licence

MIT. Reading a Chronicle oracle carries no licence obligation. The programs
this SDK reads are under the Business Source License 1.1.
