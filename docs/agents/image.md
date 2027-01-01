# The container image

`Dockerfile` builds one image holding the release `discurator-server` and the built `web/` app, which the server serves at `/` (`DISCURATOR_WEB_ROOT`). PostgreSQL stays outside it, and files go on a volume at `/data` (`DISCURATOR_DATA_DIR`). Its build context is filtered by `.dockerignore`. Its releases are published as `ghcr.io/discurator/discurator`, tagged `<version>`, which never moves, and `latest`, the newest.

**Checking it.** `scripts/image_check.sh` runs the built image with buildah against a PostgreSQL service. The release build must:
- refuse `DISCURATOR_DEV_SIGN_IN=true`;
- start with placeholder `DISCURATOR_OIDC_*` settings, and report the database ok and its version at `/healthz`;
- serve the web app and its assets, compressed when asked (`docs/agents/rewrite/container-image.md`);
- name no private host in the web app's files or the server's program;
- answer 404 at `/api/auth/dev-login`;
- have a health check that passes while the server runs and fails once it has stopped.

It runs the image with buildah's chroot isolation, which shares the network of the machine it runs on, so the server is on its port 8080 there. To run it locally, in a buildah container next to a PostgreSQL one:

```bash
docker network create ci-image
docker run -d --rm --name ci-image-pg --network ci-image --network-alias postgres -e POSTGRES_PASSWORD=postgres postgres:18
docker save discurator -o image.tar
docker run --rm --network ci-image --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  -e STORAGE_DRIVER=vfs -e BUILDAH_ISOLATION=chroot -v "$PWD/image.tar:/image.tar:ro" -v "$PWD/scripts:/s:ro" \
  quay.io/buildah/stable:v1.43.5 sh -c 'buildah pull -q docker-archive:/image.tar > /dev/null &&
    buildah tag "$(buildah images -q | head -n 1)" test:image &&
    /s/image_check.sh test:image postgres://postgres:postgres@postgres:5432/postgres'
```

**Labels.** Every build has the OCI labels `title`, `description`, `licenses` (`MIT`), `url`, `documentation` and `vendor` from `Dockerfile`. `url` and `documentation` are the docs site: the build argument `DISCURATOR_DOCS_URL`. `scripts/image_build.sh` adds `version`, `revision` (the commit) and `source` (the repository).

## Build

From the repository root:

```bash
docker build -f Dockerfile \
  --build-arg DISCURATOR_VERSION="$(packaging/version.sh)" \
  -t discurator .
```

Without `DISCURATOR_VERSION`, `--version` and `/healthz` report the crate's version. The web app's build takes it too, for its About dialog, which shows the web app's version only where it isn't the server's (`docs/agents/web/shell.md`). Check the binary with `docker run --rm discurator --version`.

### The dependencies' stage

`Dockerfile` builds the server with cargo-chef, so that its built dependencies can be kept between builds. Its `deps` stage turns the workspace into a recipe, which is the manifests and `Cargo.lock` with every crate's source stubbed out, removes the sources, and builds every dependency from the recipe. The `server` stage is `FROM ${DEPS}`, which is `deps` unless a build passes in another image. `scripts/image_build.sh key` hashes everything that goes into `deps` into a key, under which such an image can be kept, and `scripts/image_build.sh build` builds on it, or builds `deps` first when there is none. Either way the image is the same: cargo rebuilds anything whose inputs changed.

## Run

This is for trying a build locally. Deploying it, with compose, is the docs site's `docs/guide/server/install.md`.

The image sets `DISCURATOR_LISTEN=0.0.0.0:8080`, `DISCURATOR_WEB_ROOT` and `DISCURATOR_DATA_DIR=/data`. Its `HEALTHCHECK` runs `discurator-server healthcheck`, which asks `/healthz` at the listen address (127.0.0.1 for `0.0.0.0`) and exits 1 unless it answers `ok`, so `docker ps` shows the container `healthy` or `unhealthy`. buildah keeps a `HEALTHCHECK` only in the docker format (`--format docker`, as `scripts/image_build.sh` builds), since the OCI format has no health check, and it never runs one itself; `docker build` keeps it. It runs as UID 10001, which must be able to write to the volume. Every other setting comes from `DISCURATOR_*` variables, as in `crates/server/src/config.rs`. The secrets can come from files instead: `DISCURATOR_OIDC_CLIENT_SECRET_FILE`, `DISCURATOR_SECRET_KEY_FILE`, and `DISCURATOR_DATABASE_URL_FILE` or `DISCURATOR_DATABASE_PASSWORD_FILE` (a password the server puts into `DISCURATOR_DATABASE_URL`), as `deploy/compose.yaml` does with compose secrets. For Drives' read offsets, run `scripts/drive_offsets.py --output <volume>/drive-offsets.tsv` and restart the container; the image doesn't carry the list (see Drives in `rewrite.md`).

The volume holds:

- `images/<aa>/<sha256>`: Release images, each as it came, named by the SHA-256 of its bytes. `<aa>` is the hash's first two hex digits.
- `images/<aa>/<sha256>.256.jpg` and `.512.jpg`: each image's thumbnails.
- `images/tmp/`: images being written. The server clears it at startup.
- `secret.key`, `drive-offsets.tsv`: see below.

Back up `images/` with the database: the database says which Release each file belongs to, and the files can't be made again from it. Images over `DISCURATOR_IMAGE_MAX_BYTES` (default 32 MiB) are refused. Without a volume (`DISCURATOR_DATA_DIR` unset), no images can be added.

Discogs tokens are kept sealed with the server's secret key: set `DISCURATOR_SECRET_KEY` to 32 random bytes in base64 (or `DISCURATOR_SECRET_KEY_FILE` to a file holding them, such as a compose secret), or put them in `secret.key` on the volume (`openssl rand -base64 32 > secret.key`, readable by UID 10001). Without a key, Collections can't be linked to Discogs. Back the key up apart from the database: losing it means linking every Collection to Discogs again. Rotating it isn't supported yet. `DISCURATOR_DISCOGS_TOKEN` is gone: each Collection has its own (see Discogs in `rewrite.md`).

It is a release build, so it has no dev sign-in and won't start without the `DISCURATOR_OIDC_*` settings. The provider is only contacted when someone signs in, so placeholder values are enough to try the image against the dev database (`docs/agents/rewrite/dev-database.md`):

```bash
docker exec discurator-dev-pg createdb -U discurator discurator_image
docker run --rm -p 127.0.0.1:8080:8080 -v discurator-image-data:/data \
  -e DISCURATOR_DATABASE_URL=postgres://discurator:discurator@host.docker.internal:55432/discurator_image \
  -e DISCURATOR_OIDC_ISSUER=https://auth.example/application/o/discurator/ \
  -e DISCURATOR_OIDC_CLIENT_ID=discurator \
  -e DISCURATOR_OIDC_CLIENT_SECRET=unused \
  -e DISCURATOR_OIDC_REDIRECT_URL=http://127.0.0.1:8080/api/auth/callback \
  -e DISCURATOR_OIDC_REQUIRED_GROUP=discurator-users \
  discurator
curl 127.0.0.1:8080/healthz
```

The web app is then on http://127.0.0.1:8080. To sign in, point the `DISCURATOR_OIDC_*` settings at a real provider that both the container and the browser can reach. `host.docker.internal` reaches the host from Docker Desktop; on Linux, add `--add-host=host.docker.internal:host-gateway`.
