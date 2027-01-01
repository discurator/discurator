# The Discurator agent

The agent runs on each machine that has a CD drive to rip with, or that holds a Media library. It connects to your Discurator server and does what the server plans. The full guide is linked from https://discurator.org.

## Setting it up

1. On the server, as an Administrator, open Settings › Agents and Drives and choose Register Agent. It shows the Agent's token once.
2. Put the token in its file, which holds nothing else:

       sudoedit /etc/discurator-agent/token

3. Set `server`, and `allowed_library_roots` if the machine holds a Media library. The comments in the file explain every setting:

       sudoedit /etc/discurator-agent/config.toml

4. Start it:

       sudo systemctl enable --now discurator-agent

`systemctl status discurator-agent` says when it is connected, or what is wrong with the configuration. `journalctl -u discurator-agent` has its log.

A Media library's folder also needs write access: add `ReadWritePaths=<folder>` under `[Service]` with `sudo systemctl edit discurator-agent`, and let the `discurator-agent` user write to it. The log says what is missing if it can't.

## What is where

- `/etc/discurator-agent/`: the configuration and the token. Upgrades keep your changes.
- `/var/lib/discurator-agent/`: rips on their way to a Media library on another machine.
- `discurator-agent --help`: the command-line options and environment variables.

Keep the agent on the same release as the server.
