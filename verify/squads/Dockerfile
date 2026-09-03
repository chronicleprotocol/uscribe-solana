# A build environment for the Squads v4 multisig program.
#
# This program is not ours. Governance holds its power through a Squads vault,
# thus this program matters as much as our own.
#
# The base image holds Anchor 0.29.0 and Solana 1.17. `Anchor.toml` at the
# commit below asks for those versions. They are from January 2024, and they
# are not the versions our programs use. That is why this image is separate.
#
# The revision is a commit, not a branch and not a tag. A branch moves. An
# older tag can ask for an older toolchain, which this image does not hold.
FROM --platform=linux/amd64 docker.io/backpackapp/build:v0.29.0@sha256:9aee169b2d8b89b4a4243419ae35c176773136e78d751b3e439eff692c9c1293

ARG SQUADS_REPO=https://github.com/Squads-Protocol/v4
ARG SQUADS_REV=3742e5521a3e833f24a4c6bc024dd1aa5385d010

# The source comes from the commit, not from a local copy. Thus the image
# holds the whole record of what it builds.
RUN git init /build \
    && cd /build \
    && git remote add origin "${SQUADS_REPO}" \
    && git fetch --depth 1 origin "${SQUADS_REV}" \
    && git checkout FETCH_HEAD

WORKDIR /build
RUN anchor build -- -- --locked

# `cargo xtask verify` gives the command that copies the artifact out. Thus
# the file arrives with the right owner.
