# Verification

This folder shows that the code in this repository makes the bytes we say it
makes.

## How it works

`cargo xtask verify` builds each program in a fixed image, then compares the
result with the hash in `manifest.toml`.

A hash is the SHA-256 of the ELF, with the trailing zeroes removed. Other
Solana tools report the same value, thus you can compare the numbers with
theirs.

The check does not read the chain. It answers one question: does this source
make these bytes? To ask what is on chain, take a hash from `manifest.toml`
and compare it with a tool that reads the account.

## Files

| File | What it holds |
|---|---|
| `Dockerfile` | The build environment for the three programs in this repository. |
| `squads/Dockerfile` | The build environment for the Squads v4 multisig. |
| `manifest.toml` | The toolchain versions, and every program with its id and its hash. |

The three programs here share one image, because they share one toolchain.
Squads has its own image, because its `Anchor.toml` asks for other versions. A
shared image would build one of them wrong.

## Two kinds of program

`manifest.toml` has two sections:

- `[[program]]` is a program in this repository. The image builds it from the
  working copy.
- `[[external]]` is a program somebody else wrote, which governance depends
  on. Its image clones the source at `rev`, thus this repository holds none of
  it.

## Use

```bash
cargo xtask verify                          # every program
cargo xtask verify --program verifier       # one program
```

The command needs Docker on PATH and running. It needs no wallet and no
network beyond the image build.

It exits with 0 only when each program built and matched. A program with no
hash in the manifest is a failure, not a pass.

The build writes to `target/verify`. Thus it does not touch the artifacts that
`cargo xtask build` and the tests use.

## After a change to the code

The bytes change, thus the hash changes. Read the new hash from the output and
put it in `manifest.toml`. There is no command that writes it for you: a
person decides what the record says.

## The `rev` of an external program

Use a **commit**. A branch moves. A tag can be older than the `[toolchain]`
section in its `Anchor.toml`, and then the image and the lock file do not
agree: the build stops on a crate that the newer Rust cannot compile.

Read the `Anchor.toml` of the commit you pin, then use a base image with those
versions.

## What this does not prove

- **It does not check the IDL.** Anchor keeps the IDL in another account. The
  bytes here are the program, not its interface.
- **It does not read the chain.** A program that agrees with this code today
  can change tomorrow, if a key can still upgrade it. Use
  `cargo xtask status` to see who holds each upgrade authority.
- **It does not make a different source impossible.** It shows that this
  source makes these bytes. Another source that makes the same bytes would
  also pass, but nobody can write one for a program of this size.
