# Verification

Tooling to validate the expected build hashes of each program.

`cargo xtask verify` builds each repository program in a fixed image and
prints the hash of the result. A build on any machine with Docker gives the
same bytes. Third-party source builds are opt-in, because they need external
network services.

A hash is the SHA-256 of the ELF, with the trailing zeroes removed. Other
Solana tools report the same value, thus you can compare the numbers with
theirs, and with `solana-verify get-program-hash` for a deployed program.


The release workflow records the hashes associated with a release. A tag `v*` builds each program
twice in the image, requires the same bytes both times, and attaches the
programs, their hashes and a checksum file to the GitHub release.

`manifest.toml` keeps what does not change with the code: the toolchain, and
each program's crate, artifact and id. A third-party program is frozen, thus
its hash stays in the manifest too.

## Files

| `Dockerfile` | The build environment for the three programs in this repository. |
| `squads/Dockerfile` | The build environment for the Squads v4 multisig. |
| `manifest.toml` | The toolchain versions, and every program with its id. |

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
  it. Its hash is in the manifest.

## Use

Call the following from the root of this repo.

```bash
cargo xtask verify                              # build every repository program, print the hashes
cargo xtask verify --program verifier           # one program
cargo xtask verify --twice                      # build again, require the same bytes
cargo xtask verify --against https://api.mainnet-beta.solana.com   # compare with the deployed programs
cargo xtask verify --hashes-out hashes.txt      # also write `name id hash` lines
cargo xtask verify --include-externals          # repository and third-party programs
```

The command needs Docker on PATH and running. It needs no wallet, and no
network beyond the image build unless `--against` is given.

It exits with 0 when each program built, each program declares the id in the
manifest, and every comparison asked for held. Without `--twice` or
`--against` there is no comparison: the output is the hashes.

The build writes to `target/verify`. Thus it does not touch the artifacts that
`cargo xtask build` and the tests use.
