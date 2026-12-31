# The Podnest image: podnest-server, git, and the files the installer puts on a server.
# Build it with install/image/build.sh. What it must do is in install/README.md.
ARG RUST=rust:1.100.1-trixie
ARG NODE=node:24-alpine@sha256:deb5d6677935319519001805859a80efb24b45a7e9e291f574809f3b938eba6f
# Tests replace this where Debian's packages cannot be downloaded.
ARG BASE=base

FROM ${NODE} AS dashboard
WORKDIR /src
COPY dashboard ./
# The dashboard is not there yet in every version. Then the server is built without it.
RUN if [ -f package.json ]; then npm ci && npm run build; else mkdir -p dist; fi

FROM ${RUST} AS build
WORKDIR /src
# Otherwise rustup would download the tools that only developers need.
ENV RUSTUP_TOOLCHAIN=1.100.1
COPY . .
RUN grep -qx "channel = \"$RUSTUP_TOOLCHAIN\"" rust-toolchain.toml || { echo "The Rust version here and in rust-toolchain.toml differ." >&2; exit 1; }
COPY --from=dashboard /src/dist dashboard/dist
# Small rather than fast: the program's own code is a large part of the memory that Podnest uses. This saves
# 16 to 20 MB. Checking passwords is the one slow thing that web does, so that stays fast.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
  cargo build --release --locked -p podnest-server \
    --config 'profile.release.opt-level="s"' --config 'profile.release.codegen-units=1' \
    --config 'profile.release.package.argon2.opt-level=3' --config 'profile.release.package.blake2.opt-level=3' \
  && cp target/release/podnest-server /podnest-server

FROM debian:13-slim AS base
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git openssh-client \
  && rm -rf /var/lib/apt/lists/*

FROM ${BASE}
# SSH refuses to run as a user without a name. The number is the one in install/server/compose.yml.
RUN useradd --uid 10001 --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin podnest
COPY --from=build /podnest-server /usr/local/bin/podnest-server
COPY install/server /usr/share/podnest
ARG VERSION
LABEL org.opencontainers.image.version=$VERSION \
  org.opencontainers.image.title=Podnest \
  org.opencontainers.image.source=https://github.com/sandipansingh/podnest \
  org.opencontainers.image.licenses=Apache-2.0
USER 10001:10001
ENTRYPOINT ["podnest-server"]
