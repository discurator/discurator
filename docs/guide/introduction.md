# Discurator

Discurator is a self-hosted tracker for physical CD collections and the media libraries ripped from them. It knows which CDs are owned and by whom, where they are and what condition they're in, and whether and where their audio exists as files. It can rip CDs itself and keep a library's files and tags in order.

This guide is for whoever runs it, and for everyone who uses it. Its first parts are for whoever runs it: installing the server and its Agents, and how Users sign in. Then "Using Discurator" goes through the web app, for everyone: the catalogue, your collection, ripping and Media libraries. After it come backing up, upgrading and looking into problems, and last the REST API that the web app and your own scripts use.

## How it fits together

- **The server** is one container image holding the server and the web app. It keeps the catalogue in PostgreSQL, pulls from MusicBrainz and Discogs, signs Users in, and plans the work the Agents do. You use it in a browser.
- **An Agent** runs on each machine that rips CDs or holds a Media library. It keeps a connection open to the server and carries out what the server plans: ripping Discs, and scanning, tagging, renaming and moving a library's files. Agents are packages for Fedora, Enterprise Linux, Debian and Ubuntu.

## What you need

- A host with Docker and Docker Compose v2, or Podman with `podman compose`. The image is built for x86_64 (`linux/amd64`).
- A reverse proxy on it that serves HTTPS, such as nginx. On a home network you trust, [a setting](server/reverse-proxy.md#plain-http-on-a-home-network) lets you do without it.
- Nothing for signing in: Users have a username and a password, and two-factor if they like. If you have an identity provider (OIDC), such as Authentik, Keycloak or Authelia, they can [sign in through it](server/sign-in.md#an-identity-provider) instead, or either way.
- For each Agent, an x86_64 machine running Fedora (the two current releases), Enterprise Linux 9 or 10 (AlmaLinux, Rocky or RHEL), Debian 12 or 13, or Ubuntu 22.04, 24.04 or 26.04 LTS.

Start with [Installing the server](server/install.md).

## Words

Discurator uses a few words in a sense of its own:
- a **Release** is an edition of an album;
- a **Copy** is one that somebody owns, in a **Collection**;
- a **Media library** is a tree of audio files on an Agent;
- a **Holding** is one Release's files in a library.

The glossary in the repository (`GLOSSARY.md`) has them all.
