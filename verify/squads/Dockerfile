# A build environment for the Squads v4 multisig program.
#
# This program is not ours. Governance holds its power through a Squads vault,
# thus this program matters as much as our own.
#
# The base image holds Anchor 0.29.0 and Solana 1.17. `Anchor.toml` at the
# commit below asks for Anchor 0.29.0 and Solana 1.18.16, thus the Agave
# release goes in over the top. Those are from November 2024, and they are
# not the versions our programs use. That is why this image is separate.
#
# The revision is a commit, not a branch and not a tag. A branch moves. An
# older tag can ask for an older toolchain, which this image does not hold.
FROM --platform=linux/amd64 docker.io/backpackapp/build:v0.29.0@sha256:9aee169b2d8b89b4a4243419ae35c176773136e78d751b3e439eff692c9c1293

ARG SQUADS_REPO=https://github.com/Squads-Protocol/v4
ARG SQUADS_REV=64af7330413d5c85cbbccfd8c27a05d45b6e666f
ARG AGAVE_VERSION=1.18.16

# The source comes from the commit, not from a local copy. Thus the image
# holds the whole record of what it builds.
# `Anchor.toml` at this commit asks for Solana 1.18.16; the base image holds
# 1.17. The wrong one gives different bytes.
RUN sh -c "$(curl -sSfL https://release.anza.xyz/v${AGAVE_VERSION}/install)"
ENV PATH="/root/.local/share/solana/install/active_release/bin:${PATH}"

# A full SHA. `git fetch` cannot take an abbreviated one.
RUN git init /build \
    && cd /build \
    && git remote add origin "${SQUADS_REPO}" \
    && git fetch --depth 1 origin "${SQUADS_REV}" \
    && git checkout FETCH_HEAD

WORKDIR /build
RUN anchor build -- -- --locked

# `cargo xtask verify` gives the command that copies the artifact out. Thus
# the file arrives with the right owner.
