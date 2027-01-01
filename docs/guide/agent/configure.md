# Configuring an Agent

The token goes into the token file the package installed empty (owned by `root:discurator-agent`, mode 0640, which `sudoedit` keeps), and the server's URL into the configuration:

```bash
sudoedit /etc/discurator-agent/token
sudoedit /etc/discurator-agent/config.toml
```

```toml
server = "https://discurator.example.org"
token_file = "/etc/discurator-agent/token"
# Only on a machine that holds Media libraries:
allowed_library_roots = ["/srv/music"]
```

The installed `config.toml` explains every setting in its comments. The file rejects keys it doesn't know, so a typo is an error rather than a setting silently ignored. `DISCURATOR_AGENT_*` environment variables and command-line flags override it; `discurator-agent --help` lists them.

| Key | What |
|---|---|
| `server` | The server, as `https://host[:port]`. Required. |
| `token_file` | A file holding the Agent's token and nothing else. Or `token`, the token itself, which makes `config.toml` a secret too. |
| `allowed_library_roots` | The only directories the Agent may touch files in, as absolute paths. The server can't widen this list, and refuses a Media library anywhere else. |
| `spool` | Where Rips for Media libraries on other Agents wait until they are transferred. `/var/lib/discurator-agent/spool` by default. |
| `scan_threads` | How many files a Scan reads at once (below). |
| `drives.ignore` | Drives not to report, each named by its device path, serial number or udev `ID_PATH`. |
| `log.level` | `info` (the default), `debug`, or a tracing filter such as `info,discurator_agent=debug`. |

## Library roots need write access

The systemd unit makes the rest of the file system read-only to the Agent, so each root also needs write access in a drop-in:

```bash
sudo systemctl edit discurator-agent
```

```ini
[Service]
ReadWritePaths=/srv/music
```

A root under `/home` needs `ProtectHome=tmpfs` and `BindPaths=<root>` instead, since the unit hides `/home`.

The `discurator-agent` user needs Unix permission to write in each root as well. That usually comes through the directory's group (`drwxrwsr-x alice:media`, say):

- **A local group**, in `/etc/group`: `sudo usermod -aG media discurator-agent`.
- **A group from FreeIPA, LDAP or AD**: a directory service's group can't hold a local user, so give the group to the unit instead, in the same drop-in. systemd looks it up through SSSD, and it adds to `cdrom` rather than replacing it:

  ```ini
  [Service]
  ReadWritePaths=/srv/music
  SupplementaryGroups=media
  ```

**The unit's umask is `0002`**, so the albums the Agent writes stay writable by the Media library's group (a setgid directory gives them its group), and whoever shares the library can retag them. A drop-in with `UMask=0022` keeps the Agent's files read-only to everyone else. Files already in the library keep their modes: `chmod -R g+w` the albums the Agent should retag or rename later, files as well as directories.

**Over NFS**, this works with `sec=sys`, the default, where the NFS server checks the groups the client sends. It doesn't work when the NFS server looks up groups itself: `rpc.mountd --manage-gids`, or Kerberos (`sec=krb5*`). Then do one of these:
- give the Agent's UID (`id -u discurator-agent`) an ACL on the NFS server: `setfacl -R -m u:<uid>:rwX -m d:u:<uid>:rwX <root>`;
- run the Agent as a directory-service user in the library's group, with `User=<user>` in the drop-in.

Under Kerberos only the second works, and that user also needs a ticket, from a keytab for example.

**Check that the service's user can write there** before starting it:

```bash
sudo systemd-run --wait --pipe --collect -p User=discurator-agent -p Group=discurator-agent -p SupplementaryGroups=media -p UMask=0002 sh -c 'id; touch /srv/music/.write-test && ls -l /srv/music/.write-test && rm /srv/music/.write-test'
```

`id` should list the group and the file should be `-rw-rw-r-- discurator-agent media`. This checks Unix and NFS permission. The Agent itself warns at startup about a root it can't write to, including one missing from `ReadWritePaths=`, and says what to change.

## Scanning speed

A Scan reads as many files at once as the Agent may use CPUs, hyperthreads counted: 8 on a 4-core CPU with hyperthreading. Checking an Imported Rip decodes as many of a Disc's Tracks at once. That suits an SSD, or an array of disks. For a Media library on one spinning disk, where reading several files at once makes it seek, read one at a time instead:

```toml
scan_threads = 1
```

The Agent's log says how many it uses, at startup and when a Scan starts. A `CPUQuota=` or `AllowedCPUs=` in a drop-in limits it too.
