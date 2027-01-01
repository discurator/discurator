# Installing an Agent

Each machine with a CD drive to rip with, or holding a Media library, runs an Agent. It connects to the server and does what the server plans: it rips the CDs, and it scans, tags, renames and moves the files of the Media libraries on its machine. One Agent can do either, or both. The Agent is a package for x86_64 machines running:
- Fedora: its two current releases;
- Enterprise Linux 9 and 10: AlmaLinux, RHEL and Rocky alike;
- Debian 12 and 13;
- Ubuntu 22.04, 24.04 and 26.04 LTS.

## Register it on the server

Every Agent has a name and a token, which the server shows once.

1. As an Administrator, in the web app, open **Settings › Agents and Drives** and choose **Register Agent**.
2. Tick **Can rip** if it has drives, and **Can host Media libraries** if Media libraries will live on it.
3. The next screen shows the token (`dsa_…`) with Copy, and these steps in short, for the kind of system you pick there: Fedora and RHEL, or Debian and Ubuntu. Keep it open, or keep the token, for [Configuring an Agent](configure.md).

If the token is lost, **New token**, on the Agent's page, makes another and stops the old one working.

## Install the package

The Agent's packages are in signed repositories. They hold releases only, so upgrading moves a machine to each new release and to nothing else.

A small package, `discurator-release`, adds the repository and the public key it's signed with. Later upgrades keep both up to date. It comes over HTTPS and isn't checked against the key, since the machine doesn't have the key yet: Fedora's dnf says that it skipped that check. Everything after it is checked.

### Fedora and Enterprise Linux

One dnf repository serves every release of both. dnf asks you to import the signing key the first time it uses it.

```bash
sudo dnf install https://packages.discurator.org/rpm/discurator-release.rpm
sudo dnf install discurator-agent
```

### Debian and Ubuntu

One apt repository serves every release of both. apt can't install from an address, so the first package is downloaded:

```bash
curl -fsSLO https://packages.discurator.org/apt/discurator-release.deb
sudo apt install ./discurator-release.deb
sudo apt update
sudo apt install discurator-agent
```

A minimal installation may not have curl: `sudo apt install curl ca-certificates` first.

### Adding the repository's file yourself

If you'd rather not install `discurator-release`, download the repository's file instead. It doesn't change by itself: should the repository's address or key ever change, download it again.

On Fedora and Enterprise Linux:

```bash
sudo curl -fsSL -o /etc/yum.repos.d/discurator.repo \
  https://packages.discurator.org/rpm/discurator.repo
sudo dnf install discurator-agent
```

On Debian and Ubuntu, where the file has the key in it:

```bash
sudo curl -fsSL -o /etc/apt/sources.list.d/discurator.sources \
  https://packages.discurator.org/apt/discurator.sources
sudo apt update
sudo apt install discurator-agent
```

To move such a machine to the package later, install `discurator-release` as above. It takes the file's place, so the repository isn't there twice, and the old file stays beside it as `discurator.repo.rpmorig` or `discurator.sources.dpkg-old`, which dnf and apt ignore.

### Without the repositories

Each release's packages are also attached to its GitHub release, for a machine that can't reach the repositories. Download the one for the machine, and install it from the directory it's in:
- on Fedora and Enterprise Linux: `sudo dnf install ./discurator-agent-*.rpm`;
- on Debian and Ubuntu: `sudo apt install ./discurator-agent_*_amd64.deb`.

### What it installs

The package installs:
- the `discurator-agent` service, not yet started;
- its user, which it adds to `cdrom`;
- an empty token file;
- the example configuration in `/etc/discurator-agent/`.

## Configure and start it

[Configuring an Agent](configure.md) covers the token, the server's URL and the library roots. Then:

```bash
sudo systemctl enable --now discurator-agent
systemctl status discurator-agent
journalctl -u discurator-agent -f
```

The status line says `Connected to … as <name>` once the server has accepted it. The web app shows it online too: the registration screen says it has connected, and so does its row in Settings › Agents and Drives, with the Drives it reported.

A configuration it can't use, such as a missing token, stops it with a one-line error in `systemctl status`, and it isn't restarted until that is fixed.

## Upgrading and removing it

**On Fedora and Enterprise Linux:**
- `sudo dnf upgrade` updates it and restarts the service.
- `sudo dnf remove discurator-agent` stops and removes it, leaving an edited configuration or token file behind as `.rpmsave`.
- `sudo dnf remove discurator-release` removes the repository.

**On Debian and Ubuntu:**
- `sudo apt update && sudo apt upgrade` updates it, and restarts the service if it was running. Your configuration and token stay. When a new release changes `config.toml` as well, apt asks which one to keep. Keep yours, the default, and compare it with the new one, which is then beside it as `config.toml.dpkg-dist`.
- `sudo apt remove discurator-agent` stops and removes it, leaving the configuration, the token file and the service's own files in `/var/lib/discurator-agent`.
- `sudo apt purge discurator-agent` removes those too. The `discurator-agent` user stays, since files in your Media libraries can belong to it.
- `sudo apt purge discurator-release` removes the repository.

Keep the Agents on the same release as the server ([Upgrading](../upgrading.md)).
