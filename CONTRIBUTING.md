# Contributing to Discurator

Discurator is under active development, and AI agents do much of the work on it. Bug reports, ideas and fixes are all welcome. This page says how each is handled, and which AI-written contributions are accepted.

## Reporting a bug or suggesting something

Open an issue: a **bug report** for something that doesn't work as the docs (https://docs.discurator.org/) say it should, or an **idea** for something it should do. Say which version you run (`discurator-server --version`, or the web app's About dialog), and what you saw. Leave out anything private, such as tokens or your server's address.

## Pull requests

Pull requests are welcome, but they work differently here. This repository is a published view of Discurator, one snapshot commit per release, and development happens in a private repository. So a pull request is never merged here, because the next release's snapshot would replace it. Instead:

- **An accepted pull request is applied upstream,** as one commit with you as its author, under your GitHub name and noreply address. It comes back in the next release, whose notes name you beside the change. The pull request is then closed with a pointer to that release. If you'd rather not be named, say so in it.
- **It may be reworked,** or overtaken by changes already under way, since the code changes quickly.
- **A bigger change should start as an issue,** so we can agree on it before you build it.

Before you open one:
- **Start from `main`,** the newest release, and keep to one change in each pull request.
- **Keep the checks passing:** formatting, lints, the tests and the web app's build, as `README.md` ("Working on it") lists them. The repository's CI runs them on your pull request too.
- **Add tests** for what you fix or add, and try the change against a running server.
- **Follow the conventions** in `AGENTS.md` and in the files of `docs/agents/` for what you change. They're for people and for agents alike. An API change only adds, for one: nothing that a client uses goes away.
- **Leave `CHANGELOG.md` and the version alone.** The release writes them.

## Contributions written with AI

Issues and pull requests written entirely with AI agents, with or without a fix, are accepted when they were written by a capable current model, at medium reasoning effort or above. High reasoning effort is recommended. Issues and code written by lighter models or at lower effort levels are not accepted at this point.

So every issue and pull request says what wrote it: **by hand**, or **the model, with its version, and its reasoning effort**. The templates ask for it. One that doesn't say, or names a lighter model or a lower effort, is closed with a pointer to this page. You're welcome to open it again once it's rewritten.

Help from an agent with a part, such as wording or a test, counts too: say which model and effort, and what it did.

## Licence

By contributing, you agree that your contribution is licensed under the MIT licence, as the whole repository is (`LICENSE`).
