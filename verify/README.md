# Verification

Tooling for validating the contract builds against fixed hashes.

`cargo xtask verify` builds each repository program in a fixed image, then
compares the result with the hash in `manifest.toml`. Third-party source builds
are explicitly opt-in because they require external network services.

A hash is the SHA-256 of the ELF, with the trailing zeroes removed. Other
Solana tools report the same value, thus you can compare the numbers with
theirs.

The hashes of onchain contracts should match the hash given to the corresponding 
contract in the manifest.

## Files

| `Dockerfile` | The build environment for the three programs in this repository. |
| `squads/Dockerfile` | The build environment for the Squads v4 multisig. |
| `manifest.toml` | The toolchain versions, and every program with its id and its hash. |

The three programs here share one image, because they share one toolchain.
Squads has its own image, because its `Anchor.toml` asks for other versions. A
shared image would build one of them wrong.

Both images and container executions are pinned to Linux amd64. This keeps
Apple Silicon Docker from silently selecting a different build architecture.

## Two kinds of program

`manifest.toml` has two sections:

- `[[program]]` is a program in this repository. The image builds it from the
  working copy.
- `[[external]]` is a program somebody else wrote, which governance depends
  on. Its image clones the source at `rev`, thus this repository holds none of
  it.

## Use

Call the following from the root of this repo.

```bash
cargo xtask verify                          # every repository program
cargo xtask verify --program verifier       # one program
cargo xtask verify --include-externals      # repository and third-party programs
```

The command needs Docker on PATH and running. It needs no wallet and no
network beyond the image build.

It exits with 0 only when each program built and matched. A program with no
hash in the manifest is a failure, not a pass.

The build writes to `target/verify`. Thus it does not touch the artifacts that
`cargo xtask build` and the tests use.