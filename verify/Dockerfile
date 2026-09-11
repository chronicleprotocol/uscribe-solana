# A build environment with a fixed toolchain, for a repeatable build.
#
# Each version below is a version this repository builds with today. A change
# to any one of them changes the bytes of the programs. Thus a change here
# needs a new hash in `verify/manifest.toml`.
FROM --platform=linux/amd64 docker.io/library/rust:1.97.1-slim-bookworm@sha256:39f68a3e8e3ff425f8945ffa91128e60ff930d53e17fbb5214e95824bdd46f1b

ARG AGAVE_VERSION=4.1.1

RUN apt-get update && apt-get install -y --no-install-recommends \
        bzip2 ca-certificates curl libudev-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*

# The Agave release brings `cargo-build-sbf`. That tool brings platform-tools,
# which holds the LLVM and the Rust that make the SBPF bytes.
RUN sh -c "$(curl -sSfL https://release.anza.xyz/v${AGAVE_VERSION}/install)"
ENV PATH="/root/.local/share/solana/install/active_release/bin:${PATH}"

# Download platform-tools once, at image build time, not at program build time.
RUN mkdir -p /tmp/probe/src \
    && printf 'fn main() {}' > /tmp/probe/src/lib.rs \
    && printf '[package]\nname="probe"\nversion="0.0.0"\nedition="2021"\n[lib]\ncrate-type=["cdylib"]\n' \
       > /tmp/probe/Cargo.toml \
    && (cd /tmp/probe && cargo build-sbf --arch v3 || true) \
    && rm -rf /tmp/probe

# The source always sits at the same path. A path goes into the build output,
# thus a different path gives different bytes.
WORKDIR /build
