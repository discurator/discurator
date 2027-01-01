# Deploying Discurator

The guide to running Discurator is the docs site, whose pages are in `docs/guide/` (published at https://docs.discurator.org/; `mdbook serve docs` shows it locally). It covers:
- installing the server with this directory's files;
- signing in, with passwords or an identity provider, and the reverse proxy;
- installing and configuring Agents;
- backups, upgrading and troubleshooting.

This directory holds the files it uses:
- `compose.yaml`: the server and PostgreSQL, with their volumes;
- `env.example`: the settings, to copy to `.env`.

