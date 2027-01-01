#!/bin/sh
# Build the image (Dockerfile) as CI's image job does, on the
# server's dependencies built before, when nothing that goes into them has
# changed (#161).
#
#   image_build.sh key
#       Print the dependencies' key. It is a hash of everything that goes into
#       Dockerfile's `deps` stage: Dockerfile, rust-toolchain.toml,
#       .cargo/, the workspace's manifests, Cargo.lock, and the Rust image it
#       starts from: its manifest list, fetched from the registry rather than
#       pulled, so a new build of the same tag makes a new key.
#
#   image_build.sh build <tag> <version> <revision> <source URL> <deps image>
#       Build the image as <tag> on <deps image>. If there is no image by that
#       name here, build the `deps` stage first and tag it with that name.
#       DISCURATOR_DOCS_URL in the environment, when set, is the docs site the
#       image's url and documentation labels name, instead of Dockerfile's
#       default (#829).
#
# CI names the dependencies' image <cache repository>:deps-<key>. It pulls
# that image before building, and dev pushes it when the build had to make
# it. When the code changes but its dependencies don't, the build only
# compiles the workspace's crates.
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
key)
    base=$(sed -n 's/^FROM \([^ ]*\) AS deps$/\1/p' Dockerfile)
    [ -n "${base}" ] || { echo "Dockerfile has no deps stage" >&2; exit 1; }
    manifest=$(buildah manifest inspect "${base}")
    {
        sha256sum Dockerfile rust-toolchain.toml Cargo.toml Cargo.lock crates/*/Cargo.toml
        find .cargo -type f | LC_ALL=C sort | xargs sha256sum
        printf '%s %s\n' "${base}" "${manifest}"
    } | sha256sum | cut -c 1-32
    ;;
build)
    [ $# -eq 6 ] || { echo "usage: $0 build <tag> <version> <revision> <source URL> <deps image>" >&2; exit 2; }
    tag=$2
    version=$3
    revision=$4
    source=$5
    deps=$6
    docs=""
    [ -z "${DISCURATOR_DOCS_URL:-}" ] || docs="--build-arg=DISCURATOR_DOCS_URL=${DISCURATOR_DOCS_URL}"
    if ! buildah inspect --type image "${deps}" > /dev/null 2>&1; then
        buildah build --file Dockerfile --target deps --tag "${deps}" .
    fi
    # The docker format: the OCI one has no health check, and buildah drops
    # Dockerfile's HEALTHCHECK from it.
    buildah build \
        --format docker \
        --file Dockerfile \
        --build-arg DEPS="${deps}" \
        --build-arg DISCURATOR_VERSION="${version}" \
        ${docs:+"${docs}"} \
        --label org.opencontainers.image.version="${version}" \
        --label org.opencontainers.image.revision="${revision}" \
        --label org.opencontainers.image.source="${source}" \
        --tag "${tag}" \
        .
    ;;
*)
    echo "usage: $0 key | build <tag> <version> <revision> <source URL> <deps image>" >&2
    exit 2
    ;;
esac
