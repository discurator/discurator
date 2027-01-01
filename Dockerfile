# The server (crates/server) with the web app (web/) it serves: one
# container, with PostgreSQL outside it and files on a volume at /data. CI
# builds it on every branch and pushes it from dev as `dev` and from main as
# `<version>` and `latest` (.forgejo/workflows/ci.yml, docs/agents/image.md,
# which also covers building and running it by hand).
#
#   docker build --build-arg DISCURATOR_VERSION="$(packaging/version.sh)" -t discurator .

# The image the server is built on: the `deps` stage below, with the
# dependencies built, unless CI passes in one it built before (#161).
ARG DEPS=deps

# --- Stage 1: build the web app ---------------------------------------------
# Vite 8 needs Node 20.19 or later.
FROM node:24-trixie-slim AS web

WORKDIR /build/web
COPY web/package.json web/package-lock.json web/.npmrc ./
# Kumimono, the UI kit, installs from its vendored release tarball (#1054).
COPY web/vendor/ ./vendor/
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY web/ ./
# The version About shows for the web app (#728), the server's, as below.
ARG DISCURATOR_VERSION=""
# Then a Brotli and a gzip copy of each file worth it, which the server sends
# to a browser that accepts one (#1324).
RUN DISCURATOR_VERSION="${DISCURATOR_VERSION}" npm run build \
    && npm run compress

# --- Stage 2: build the server ----------------------------------------------
# In two parts (#161): `deps` builds every dependency, with cargo-chef, from
# the manifests and Cargo.lock alone, then `server` builds the workspace's
# crates on top of it. Nothing outlives a CI job but the registry, so CI keeps
# `deps` there as an image, under a key made from what goes into it
# (scripts/image_build.sh), and passes it in as DEPS when the key
# matches: a change to the code then builds only the workspace's crates, and
# buildah skips `deps`.
#
# buildah in CI stores the file system with vfs, which copies all of it for
# every container and every commit, so each stage here is as few of those as
# it can be.
FROM scratch AS source
COPY rust-toolchain.toml Cargo.toml Cargo.lock /src/
COPY .cargo/ /src/.cargo/
COPY .sqlx/ /src/.sqlx/
COPY crates/ /src/crates/

# The toolchain rust-toolchain.toml pins, as in CI's `rust` job, and
# cargo-chef's release build for this machine, checked against its SHA-256.
# `cargo chef prepare` turns the workspace into a recipe, its manifests and
# lock file with every crate's source stubbed out; the sources go before
# `cargo chef cook` lays the recipe out again and builds every dependency, as
# the server's build below builds them: with the toolchain file and .cargo/
# (SQLX_OFFLINE: the query macros check against .sqlx/, not a database).
FROM rust:1.101.0-trixie AS deps
WORKDIR /build
COPY --from=source /src/ ./
RUN set -eu; \
    version=0.1.79; \
    arch="$(uname -m)"; \
    case "${arch}" in \
      x86_64) sum=058db8a8d2e1f1948398319954d8793ca87f3cf917793b84fa482aaf1f895789 ;; \
      aarch64) sum=cfde10d1fe6eef20d7cd8cf80e82164d55f097bda1b6019d5010863e85c39b39 ;; \
      *) echo "no cargo-chef build for ${arch}" >&2; exit 1 ;; \
    esac; \
    name="cargo-chef-${arch}-unknown-linux-gnu"; \
    curl -fsSLo /tmp/chef.tar.xz \
      "https://github.com/LukeMathWalker/cargo-chef/releases/download/v${version}/${name}.tar.xz"; \
    echo "${sum}  /tmp/chef.tar.xz" | sha256sum -c -; \
    mkdir /tmp/chef; \
    tar -xJf /tmp/chef.tar.xz -C /tmp/chef --strip-components=1 "${name}/cargo-chef"; \
    export PATH="/tmp/chef:${PATH}"; \
    cargo chef prepare --recipe-path /tmp/recipe.json; \
    rm -r Cargo.toml Cargo.lock .sqlx crates; \
    cargo chef cook --release --locked -p discurator-server --recipe-path /tmp/recipe.json; \
    rm -r /tmp/chef.tar.xz /tmp/chef /tmp/recipe.json

FROM ${DEPS} AS server
# The version --version and /healthz report. The build context has no .git to
# derive it from, so CI passes `packaging/version.sh` in; without it the server
# reports the crate's version.
ARG DISCURATOR_VERSION=""
COPY --from=source /src/ ./
RUN DISCURATOR_VERSION="${DISCURATOR_VERSION}" \
      cargo build --release --locked -p discurator-server \
    && cp target/release/discurator-server /usr/local/bin/

# --- Stage 3: runtime --------------------------------------------------------
FROM debian:trixie-slim

# The OCI labels every build has (#789). scripts/image_build.sh adds the
# version, the revision and the source, which is the public repository
# (ADR 0018): ghcr.io links the package to it by this label. The url and
# documentation labels are the docs site, wherever it is published: CI passes
# its PUBLIC_DOCS_URL variable when that's set (#829).
ARG DISCURATOR_DOCS_URL=https://docs.discurator.org/
LABEL org.opencontainers.image.title="Discurator" \
      org.opencontainers.image.description="Self-hosted CD ripping tracker and media library: the server and its web app" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.url="${DISCURATOR_DOCS_URL}" \
      org.opencontainers.image.documentation="${DISCURATOR_DOCS_URL}" \
      org.opencontainers.image.vendor="The Discurator contributors"

# TLS (PostgreSQL, the OIDC provider) uses the root certificates built into
# the binary, so the image needs nothing installed.
RUN useradd --system --uid 10001 --user-group --no-create-home --home-dir /data discurator \
    && mkdir /data && chown discurator:discurator /data

COPY --from=server /usr/local/bin/discurator-server /usr/local/bin/discurator-server
COPY --from=web /build/web/dist /usr/share/discurator/web

# Mount a volume at /data. DISCURATOR_DATABASE_URL and the DISCURATOR_OIDC_*
# settings have no defaults and must be set; see crates/server/src/config.rs
# for the rest.
ENV DISCURATOR_LISTEN=0.0.0.0:8080 \
    DISCURATOR_WEB_ROOT=/usr/share/discurator/web \
    DISCURATOR_DATA_DIR=/data

USER discurator
WORKDIR /data
EXPOSE 8080

# Asks the server's /healthz, which is ok only while the database answers too
# (`discurator-server healthcheck`; the image has no curl). Docker and Podman
# run it, so `docker ps` shows the server unhealthy when it can't reach the
# database, and compose can wait for it. buildah keeps it only when it builds
# in the docker format (scripts/image_build.sh).
HEALTHCHECK --interval=15s --timeout=10s --start-period=1m --retries=3 \
    CMD ["discurator-server", "healthcheck"]

ENTRYPOINT ["discurator-server"]
CMD ["serve"]
