//! The agent's configuration: built-in defaults, then a TOML file
//! (`/etc/discurator-agent/config.toml`, or `--config`), then the
//! `DISCURATOR_AGENT_*` environment variables and command-line flags, each
//! overriding the one before. `packaging/config.toml` is the commented
//! example the RPM installs, and describes every key.
//!
//! The token can be in the file, but is better in a file of its own
//! (`token_file`): the configuration can then stay readable while only root
//! and the agent can read the token.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use figment::{
    Figment,
    providers::{Format, Serialized, Toml},
};
use serde::{Deserialize, Serialize, de::IgnoredAny};

use crate::{disc::fake::FakeDisc, threads::Threads};

/// The configuration file read when `--config` doesn't name one. It may be
/// missing, as on a development machine where everything comes from the
/// environment.
pub const DEFAULT_FILE: &str = "/etc/discurator-agent/config.toml";

/// Where Rips for Media libraries on other Agents are staged, unless
/// `spool` says otherwise: inside the systemd unit's state directory.
pub const DEFAULT_SPOOL: &str = "/var/lib/discurator-agent/spool";

/// What every Agent token starts with (the server's `agents::TOKEN`).
const TOKEN_PREFIX: &str = "dsa_";

/// The agent's settings, with the token read and everything checked.
#[derive(Debug)]
pub struct Config {
    /// The Discurator server, as `http(s)://host[:port]`.
    pub server: String,
    pub token: Secret,
    /// The only directories the agent will touch files in, as Media
    /// libraries (#54).
    pub allowed_library_roots: Vec<PathBuf>,
    /// Where Rips for Media libraries on other Agents are staged
    /// (`staging`), absolute.
    pub spool: PathBuf,
    /// How many files a Scan reads, and a rip check decodes, at once
    /// (`scan_threads`).
    pub scan_threads: Threads,
    pub drives: Drives,
    pub log: Log,
    /// The file the settings were read from, if any.
    pub file: Option<PathBuf>,
    /// Things worth a warning once logging is set up, such as a token file
    /// everyone can read.
    pub warnings: Vec<String>,
}

/// The `[drives]` table.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drives {
    /// Drives not to report, each named by its device path (`/dev/sr1`), its
    /// serial number, or its port (udev's `ID_PATH`). The serial or port is
    /// the steadier choice: Linux numbers `sr*` devices in the order it finds
    /// them.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// `engine` and `engines`, which chose the ripping engine, for every
    /// Drive and per Drive, until there was only one (#967). A configuration
    /// that still has them loads, with a warning, and their values are
    /// ignored.
    #[serde(default, skip_serializing)]
    engine: Option<IgnoredAny>,
    #[serde(default, skip_serializing)]
    engines: Option<IgnoredAny>,
    /// Report the Drives listed in this JSON file instead of the machine's
    /// own, for development (`--drives`).
    pub fake: Option<PathBuf>,
    /// Read this made-up disc, a WAV and a cue sheet, instead of the
    /// drives' own, for development (`--fake-disc` sets its `cue`).
    pub fake_disc: Option<FakeDisc>,
}

/// The `[log]` table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Log {
    /// What to log, as a `RUST_LOG` filter: `info`, `debug`,
    /// `info,discurator_agent=debug`. `RUST_LOG` overrides it.
    #[serde(default = "Log::default_level")]
    pub level: String,
}

impl Log {
    fn default_level() -> String {
        "info".to_owned()
    }
}

impl Default for Log {
    fn default() -> Self {
        Self {
            level: Self::default_level(),
        }
    }
}

/// Settings from the command line or the environment, which override the
/// file's. `None` (or an empty list) leaves the file's setting alone.
#[derive(Debug, Default)]
pub struct Overrides {
    pub server: Option<String>,
    pub token: Option<String>,
    pub token_file: Option<PathBuf>,
    pub allowed_library_roots: Vec<PathBuf>,
    pub spool: Option<PathBuf>,
    pub scan_threads: Option<usize>,
    pub fake_drives: Option<PathBuf>,
    pub fake_disc: Option<PathBuf>,
}

/// The file's keys, as they are written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    server: Option<String>,
    token: Option<Secret>,
    token_file: Option<PathBuf>,
    #[serde(default)]
    allowed_library_roots: Vec<PathBuf>,
    spool: Option<PathBuf>,
    scan_threads: Option<usize>,
    #[serde(default)]
    drives: Drives,
    #[serde(default)]
    log: Log,
}

/// A value that must never reach a log. `Debug` prints a placeholder; the
/// value is only reachable through [`Secret::expose`].
#[derive(Clone, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl Config {
    /// Load the configuration from `named` (`--config`), which must exist,
    /// or else from `default` if it exists, and apply `overrides`. Every
    /// error says what is wrong and where to fix it.
    pub fn load(
        named: Option<&Path>,
        default: &Path,
        overrides: Overrides,
    ) -> anyhow::Result<Self> {
        let file = match named {
            Some(path) => Some(path.to_owned()),
            None => match default.try_exists() {
                Ok(true) => Some(default.to_owned()),
                Ok(false) => None,
                Err(error) => bail!(
                    "couldn't look for the configuration file {}: {error}",
                    default.display()
                ),
            },
        };
        let mut figment = Figment::new();
        if let Some(path) = &file {
            let text = fs::read_to_string(path).with_context(|| {
                format!("couldn't read the configuration file {}", path.display())
            })?;
            figment = figment.merge(Toml::string(&text));
        }
        if let Some(server) = &overrides.server {
            figment = figment.merge(Serialized::default("server", server));
        }
        if !overrides.allowed_library_roots.is_empty() {
            figment = figment.merge(Serialized::default(
                "allowed_library_roots",
                &overrides.allowed_library_roots,
            ));
        }
        if let Some(spool) = &overrides.spool {
            figment = figment.merge(Serialized::default("spool", spool));
        }
        if let Some(threads) = overrides.scan_threads {
            figment = figment.merge(Serialized::default("scan_threads", threads));
        }
        if let Some(fake) = &overrides.fake_drives {
            figment = figment.merge(Serialized::default("drives.fake", fake));
        }
        if let Some(cue) = &overrides.fake_disc {
            figment = figment.merge(Serialized::default("drives.fake_disc.cue", cue));
        }
        let in_file = || match &file {
            Some(path) => format!("in {}", path.display()),
            None => format!("in {} (which doesn't exist)", default.display()),
        };
        let raw: File = figment
            .extract()
            .map_err(|error| anyhow::anyhow!("{error}"))
            .with_context(|| format!("invalid configuration {}", in_file()))?;

        let Some(server) = raw.server.filter(|server| !server.trim().is_empty()) else {
            bail!(
                "no server: set `server` {}, or DISCURATOR_AGENT_SERVER",
                in_file()
            );
        };
        for root in &raw.allowed_library_roots {
            if !root.is_absolute() {
                bail!(
                    "`allowed_library_roots` {} must be absolute paths, and {} isn't",
                    in_file(),
                    root.display()
                );
            }
        }
        let spool = raw.spool.unwrap_or_else(|| PathBuf::from(DEFAULT_SPOOL));
        if !spool.is_absolute() {
            bail!(
                "`spool` {} must be an absolute path, and {} isn't",
                in_file(),
                spool.display()
            );
        }

        let mut warnings = Vec::new();
        for (key, set) in [
            ("engine", raw.drives.engine.is_some()),
            ("engines", raw.drives.engines.is_some()),
        ] {
            if set {
                warnings.push(format!(
                    "`drives.{key}` {} is no longer used, as one engine reads every Drive: \
                     remove it",
                    in_file()
                ));
            }
        }
        // A token from the command line or the environment beats the file's;
        // within one place, both ways of giving it is a mistake.
        let token = match (overrides.token, overrides.token_file) {
            (Some(token), _) => Secret(token),
            (None, Some(path)) => read_token_file(&path, &mut warnings)?,
            (None, None) => match (raw.token, raw.token_file) {
                (Some(_), Some(_)) => bail!(
                    "both `token` and `token_file` are set {}: keep one",
                    in_file()
                ),
                (Some(token), None) => token,
                (None, Some(path)) => read_token_file(&path, &mut warnings)?,
                (None, None) => bail!(
                    "no token: set `token_file` {}, or DISCURATOR_AGENT_TOKEN_FILE or \
                     DISCURATOR_AGENT_TOKEN, to the token from registering the Agent on the server",
                    in_file()
                ),
            },
        };
        let token = Secret(token.0.trim().to_owned());
        if !token.0.starts_with(TOKEN_PREFIX) {
            bail!("the token doesn't look like an Agent token, which starts with `{TOKEN_PREFIX}`");
        }

        Ok(Self {
            server,
            token,
            allowed_library_roots: raw.allowed_library_roots,
            spool,
            scan_threads: Threads::new(raw.scan_threads),
            drives: raw.drives,
            log: raw.log,
            file,
            warnings,
        })
    }
}

/// The token in the file at `path`, which holds nothing else.
fn read_token_file(path: &Path, warnings: &mut Vec<String>) -> anyhow::Result<Secret> {
    let token = fs::read_to_string(path).map_err(|error| {
        let hint = match error.kind() {
            io::ErrorKind::NotFound => {
                ": create it, holding the token from registering the Agent on the server"
            }
            io::ErrorKind::PermissionDenied => {
                ": it must be readable by the user the agent runs as (discurator-agent)"
            }
            _ => "",
        };
        anyhow::anyhow!(
            "couldn't read the token file {}: {error}{hint}",
            path.display()
        )
    })?;
    let token = token.trim();
    if token.is_empty() {
        bail!(
            "the token file {} is empty: put the token from registering the Agent on the \
             server in it",
            path.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path)
            && metadata.permissions().mode() & 0o004 != 0
        {
            warnings.push(format!(
                "everyone can read the token file {}: `chmod o-r` it",
                path.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = warnings;
    Ok(Secret(token.to_owned()))
}

/// Whether the agent can write to the allowed library root `root`, and if
/// not, why and what to do about it. The systemd unit makes everything but
/// the agent's own state directory read-only, so each root needs its own
/// `ReadWritePaths=`, and hides the home directories (`ProtectHome=yes`),
/// so a root under one needs them back. Past the sandbox, the agent's user
/// needs Unix permission, usually through the directory's group.
pub fn check_root(root: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let Ok(path) = CString::new(root.as_os_str().as_bytes()) else {
            return Err("the path has a NUL byte in it".to_owned());
        };
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        if unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        Err(unwritable(root, error, group_of(root).as_ref()))
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        Ok(())
    }
}

/// Under the unit, a home directory is an inaccessible empty directory, so
/// a root in one looks missing or forbidden. These are where
/// `ProtectHome=` applies.
#[cfg(unix)]
const HIDDEN_HOMES: &[&str] = &["/home", "/root", "/run/user"];

/// A root's group, as far as the advice for a root the agent's user may
/// not write to needs it.
#[cfg(unix)]
#[derive(Debug)]
struct Group {
    gid: libc::gid_t,
    /// Its name, or its number when the agent can't look it up.
    name: String,
    /// Whether the agent's process is in it.
    member: bool,
    /// Whether the directory's mode lets the group write.
    writable: bool,
}

/// The group of the directory `root`, or `None` when the agent can't see it.
/// The name comes through NSS, so a directory service's group (SSSD) has
/// one as well as a local one.
#[cfg(unix)]
fn group_of(root: &Path) -> Option<Group> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(root).ok()?;
    let gid = metadata.gid();
    Some(Group {
        gid,
        name: group_name(gid).unwrap_or_else(|| gid.to_string()),
        member: in_group(gid),
        writable: metadata.mode() & 0o020 != 0,
    })
}

#[cfg(unix)]
fn group_name(gid: libc::gid_t) -> Option<String> {
    let mut buffer = vec![0 as libc::c_char; 1024];
    loop {
        let mut group = std::mem::MaybeUninit::<libc::group>::uninit();
        let mut found = std::ptr::null_mut();
        // SAFETY: every pointer is to memory that outlives the call, and
        // `buffer.len()` is the buffer's size.
        let status = unsafe {
            libc::getgrgid_r(
                gid,
                group.as_mut_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE && buffer.len() < 1 << 20 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: on success, `found` points to `group`, whose name is a
        // NUL-terminated string in `buffer`.
        let name = unsafe { std::ffi::CStr::from_ptr((*found).gr_name) };
        return Some(name.to_string_lossy().into_owned());
    }
}

/// Whether the process's group or supplementary groups include `gid`.
#[cfg(unix)]
fn in_group(gid: libc::gid_t) -> bool {
    // SAFETY: getegid can't fail.
    if unsafe { libc::getegid() } == gid {
        return true;
    }
    // SAFETY: with a size of 0, getgroups only counts the groups.
    let Ok(count) = usize::try_from(unsafe { libc::getgroups(0, std::ptr::null_mut()) }) else {
        return false;
    };
    let mut groups = vec![0; count];
    // SAFETY: `groups` holds `count` gids.
    let filled = unsafe { libc::getgroups(count as libc::c_int, groups.as_mut_ptr()) };
    usize::try_from(filled).is_ok_and(|filled| groups[..filled.min(count)].contains(&gid))
}

/// Why `root` isn't writable, from what `access` said, and what to do.
#[cfg(unix)]
fn unwritable(root: &Path, error: io::Error, group: Option<&Group>) -> String {
    let in_home = HIDDEN_HOMES.iter().any(|home| root.starts_with(home));
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::EACCES) if in_home => format!(
            "the allowed library root is missing or forbidden to the agent ({error}): under \
             systemd, home directories are hidden, so give it `ProtectHome=tmpfs` and \
             `BindPaths={}` with `systemctl edit discurator-agent`; otherwise check that it \
             exists and that the agent's user may write to it",
            root.display()
        ),
        Some(libc::ENOENT) => "the allowed library root doesn't exist".to_owned(),
        Some(libc::EROFS) => format!(
            "the allowed library root is read-only to the agent: under systemd, give it \
             `ReadWritePaths={}` with `systemctl edit discurator-agent`",
            root.display()
        ),
        Some(libc::EACCES) => forbidden(group),
        _ => format!("the allowed library root isn't writable: {error}"),
    }
}

/// What to do about a root whose permissions don't let the agent's user
/// write, given its group. A group is added with `usermod -aG` when it is
/// local, but a directory service's group (FreeIPA, LDAP, AD) can't hold a
/// local system user, so the unit takes it with `SupplementaryGroups=`.
#[cfg(unix)]
fn forbidden(group: Option<&Group>) -> String {
    const LEAD: &str = "the agent's user may not write to the allowed library root";
    let join = |name: &str| {
        format!(
            "`usermod -aG {name} discurator-agent` for a local group, or for a group from a \
             directory service (FreeIPA, LDAP, AD), `SupplementaryGroups={name}` with \
             `systemctl edit discurator-agent`"
        )
    };
    match group {
        Some(Group {
            name,
            member: true,
            writable: true,
            ..
        }) => format!(
            "{LEAD}, although it is in the directory's group `{name}`, which may: something \
             else refuses it, such as an NFS server that looks up groups itself \
             (`rpc.mountd --manage-gids`, or `sec=krb5*`) and so ignores the agent's; give the \
             agent's UID an ACL on the server, or run the agent as a directory-service user"
        ),
        Some(Group {
            name,
            member: true,
            writable: false,
            ..
        }) => format!(
            "{LEAD}: it is in the directory's group `{name}`, but the group may not write: \
             `chmod g+w` the directory"
        ),
        // Root's group, as a directory made by `sudo mkdir` has: nobody
        // should join it, so the directory needs another owner or group.
        Some(Group { gid: 0, .. }) | None => format!(
            "{LEAD}: give the directory to the agent's user (`chown discurator-agent`), or \
             `chgrp` it to a group, `chmod g+w` it, and put the agent's user in that group, \
             with {}; then restart the service",
            join("<group>")
        ),
        Some(Group { name, writable, .. }) => format!(
            "{LEAD}: put it in the directory's group `{name}`, with {}; {}then restart the \
             service",
            join(name),
            if *writable {
                ""
            } else {
                "`chmod g+w` the directory too, since the group may not write either; "
            }
        ),
    }
}

#[cfg(test)]
// figment's `Jail` closures return its (large) error type by value.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;
    use figment::Jail;

    const TOKEN: &str = "dsa_0123456789abcdefghijklmnopqrstuvwxyzABCDEFG";

    fn load(named: Option<&str>, overrides: Overrides) -> anyhow::Result<Config> {
        Config::load(named.map(Path::new), Path::new("missing.toml"), overrides)
    }

    fn failure(named: Option<&str>, overrides: Overrides) -> String {
        format!(
            "{:#}",
            load(named, overrides).expect_err("loading should fail")
        )
    }

    fn jail_error(error: anyhow::Error) -> figment::Error {
        figment::Error::from(format!("{error:#}"))
    }

    #[test]
    fn the_file_gives_every_setting() {
        Jail::expect_with(|jail| {
            jail.create_file("token", &format!("{TOKEN}\n"))?;
            jail.create_file(
                "agent.toml",
                r#"
                    server = "https://discurator.example.org"
                    token_file = "token"
                    allowed_library_roots = ["/srv/music", "/mnt/archive"]
                    scan_threads = 4

                    [drives]
                    ignore = ["/dev/sr1", "K9OF4AB1234"]

                    [log]
                    level = "debug"
                "#,
            )?;
            let config = load(Some("agent.toml"), Overrides::default()).map_err(jail_error)?;
            assert_eq!(config.server, "https://discurator.example.org");
            assert_eq!(config.token.expose(), TOKEN);
            assert_eq!(
                config.allowed_library_roots,
                [PathBuf::from("/srv/music"), PathBuf::from("/mnt/archive")]
            );
            assert_eq!(config.scan_threads, Threads::new(Some(4)));
            assert_eq!(config.drives.ignore, ["/dev/sr1", "K9OF4AB1234"]);
            assert_eq!(config.drives.fake, None);
            assert_eq!(config.log.level, "debug");
            assert_eq!(config.file, Some(PathBuf::from("agent.toml")));
            Ok(())
        });
    }

    #[test]
    fn the_environment_and_flags_override_the_file() {
        Jail::expect_with(|jail| {
            jail.create_file("other-token", TOKEN)?;
            jail.create_file(
                "agent.toml",
                r#"
                    server = "https://discurator.example.org"
                    token = "dsa_from_the_file"
                    allowed_library_roots = ["/srv/music"]
                    spool = "/srv/spool"
                    scan_threads = 4
                    [drives]
                    ignore = ["/dev/sr1"]
                    [drives.fake_disc]
                    cue = "disc.cue"
                    read_offset = 6
                "#,
            )?;
            let config = load(
                Some("agent.toml"),
                Overrides {
                    server: Some("http://127.0.0.1:8080".to_owned()),
                    token: None,
                    token_file: Some("other-token".into()),
                    allowed_library_roots: vec!["/tmp/library".into()],
                    spool: Some("/tmp/spool".into()),
                    scan_threads: Some(1),
                    fake_drives: Some("drives.json".into()),
                    fake_disc: Some("other.cue".into()),
                },
            )
            .map_err(jail_error)?;
            assert_eq!(config.server, "http://127.0.0.1:8080");
            // A token file given outside the file beats the file's own token.
            assert_eq!(config.token.expose(), TOKEN);
            assert_eq!(
                config.allowed_library_roots,
                [PathBuf::from("/tmp/library")]
            );
            assert_eq!(config.spool, PathBuf::from("/tmp/spool"));
            assert_eq!(config.scan_threads, Threads::new(Some(1)));
            assert_eq!(config.drives.fake, Some(PathBuf::from("drives.json")));
            // What the overrides don't mention stays the file's.
            assert_eq!(config.drives.ignore, ["/dev/sr1"]);
            let disc = config.drives.fake_disc.expect("a fake disc");
            assert_eq!(disc.cue, PathBuf::from("other.cue"));
            assert_eq!(disc.read_offset, 6);
            Ok(())
        });
    }

    #[test]
    fn without_a_file_the_environment_is_enough() {
        Jail::expect_with(|_| {
            let config = load(
                None,
                Overrides {
                    server: Some("http://127.0.0.1:8080".to_owned()),
                    token: Some(format!(" {TOKEN}\n")),
                    ..Overrides::default()
                },
            )
            .map_err(jail_error)?;
            assert_eq!(config.token.expose(), TOKEN);
            assert!(config.allowed_library_roots.is_empty());
            assert_eq!(config.spool, PathBuf::from(DEFAULT_SPOOL));
            // As many as the machine has CPUs.
            assert_eq!(config.scan_threads, Threads::default());
            assert_eq!(config.drives, Drives::default());
            assert_eq!(config.log.level, "info");
            assert_eq!(config.file, None);
            Ok(())
        });
    }

    #[test]
    fn the_default_file_is_read_when_it_exists() {
        Jail::expect_with(|jail| {
            jail.create_file(
                "default.toml",
                &format!("server = \"http://h\"\ntoken = \"{TOKEN}\"\n"),
            )?;
            let config = Config::load(None, Path::new("default.toml"), Overrides::default())
                .map_err(jail_error)?;
            assert_eq!(config.server, "http://h");
            assert_eq!(config.file, Some(PathBuf::from("default.toml")));
            Ok(())
        });
    }

    #[test]
    fn a_named_file_must_exist() {
        Jail::expect_with(|_| {
            let error = failure(Some("nowhere.toml"), Overrides::default());
            assert!(
                error.starts_with("couldn't read the configuration file nowhere.toml"),
                "{error}"
            );
            Ok(())
        });
    }

    #[test]
    fn a_missing_token_file_says_which_and_what_to_do() {
        // In the jail's own folder: the machine's /etc/discurator-agent may
        // be there, and closed to whoever runs the tests (#1384).
        Jail::expect_with(|jail| {
            jail.create_file(
                "agent.toml",
                "server = \"http://h\"\ntoken_file = \"nope\"\n",
            )?;
            let error = failure(Some("agent.toml"), Overrides::default());
            assert!(
                error.starts_with("couldn't read the token file nope: "),
                "{error}"
            );
            assert!(error.contains("create it"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn an_empty_token_file_is_an_error() {
        Jail::expect_with(|jail| {
            jail.create_file("token", "\n")?;
            let error = failure(
                None,
                Overrides {
                    server: Some("http://h".to_owned()),
                    token_file: Some("token".into()),
                    ..Overrides::default()
                },
            );
            assert!(error.contains("the token file token is empty"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn something_that_isnt_an_agent_token_is_refused() {
        Jail::expect_with(|_| {
            let error = failure(
                None,
                Overrides {
                    server: Some("http://h".to_owned()),
                    token: Some("Bearer dsa_x".to_owned()),
                    ..Overrides::default()
                },
            );
            assert!(
                error.contains("doesn't look like an Agent token"),
                "{error}"
            );
            Ok(())
        });
    }

    #[test]
    fn missing_settings_say_where_to_set_them() {
        Jail::expect_with(|jail| {
            let error = failure(None, Overrides::default());
            assert!(
                error.starts_with("no server: set `server` in missing.toml"),
                "{error}"
            );
            jail.create_file("agent.toml", "server = \"http://h\"\n")?;
            let error = failure(Some("agent.toml"), Overrides::default());
            assert!(
                error.starts_with("no token: set `token_file` in agent.toml"),
                "{error}"
            );
            Ok(())
        });
    }

    #[test]
    fn the_engine_settings_still_load_and_warn() {
        // They chose the ripping engine until there was only one (#967):
        // whatever they say, the configuration loads.
        Jail::expect_with(|jail| {
            jail.create_file(
                "agent.toml",
                &format!(
                    r#"
                        server = "https://discurator.example.org"
                        token = "{TOKEN}"

                        [drives]
                        engine = "anything"
                        engines = {{ "/dev/sr2" = "native", "K9OF4AB1234" = 1 }}
                    "#
                ),
            )?;
            let config = load(Some("agent.toml"), Overrides::default()).map_err(jail_error)?;
            assert_eq!(
                config.warnings,
                [
                    "`drives.engine` in agent.toml is no longer used, as one engine reads every \
                     Drive: remove it",
                    "`drives.engines` in agent.toml is no longer used, as one engine reads every \
                     Drive: remove it",
                ]
            );

            jail.create_file(
                "agent.toml",
                &format!("server = \"https://discurator.example.org\"\ntoken = \"{TOKEN}\"\n"),
            )?;
            let config = load(Some("agent.toml"), Overrides::default()).map_err(jail_error)?;
            assert!(config.warnings.is_empty(), "{:?}", config.warnings);
            Ok(())
        });
    }

    #[test]
    fn mistakes_in_the_file_are_errors() {
        Jail::expect_with(|jail| {
            jail.create_file("typo.toml", "sever = \"http://h\"\n")?;
            let error = failure(Some("typo.toml"), Overrides::default());
            assert!(
                error.starts_with("invalid configuration in typo.toml"),
                "{error}"
            );
            assert!(error.contains("unknown field: found `sever`"), "{error}");

            jail.create_file("broken.toml", "server = \n")?;
            let error = failure(Some("broken.toml"), Overrides::default());
            assert!(
                error.starts_with("invalid configuration in broken.toml"),
                "{error}"
            );

            jail.create_file(
                "both.toml",
                &format!("server = \"http://h\"\ntoken = \"{TOKEN}\"\ntoken_file = \"t\"\n"),
            )?;
            let error = failure(Some("both.toml"), Overrides::default());
            assert!(error.contains("both `token` and `token_file`"), "{error}");

            jail.create_file(
                "relative.toml",
                &format!(
                    "server = \"http://h\"\ntoken = \"{TOKEN}\"\nallowed_library_roots = [\"music\"]\n"
                ),
            )?;
            let error = failure(Some("relative.toml"), Overrides::default());
            assert!(error.contains("must be absolute paths"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn the_token_stays_out_of_debug_output() {
        Jail::expect_with(|_| {
            let config = load(
                None,
                Overrides {
                    server: Some("http://h".to_owned()),
                    token: Some(TOKEN.to_owned()),
                    ..Overrides::default()
                },
            )
            .map_err(jail_error)?;
            assert!(!format!("{config:?}").contains(TOKEN));
            Ok(())
        });
    }

    #[test]
    fn the_example_configuration_parses() {
        // The commented example the RPM installs as config.toml. It leaves
        // `server` for the admin to set, so a fresh install says so.
        Jail::expect_with(|_| {
            let example = include_str!("../../../packaging/config.toml");
            let parsed: File = Figment::from(Toml::string(example))
                .extract()
                .map_err(|error| figment::Error::from(error.to_string()))?;
            assert_eq!(
                parsed.token_file,
                Some(PathBuf::from("/etc/discurator-agent/token"))
            );
            assert_eq!(parsed.server, None);
            assert_eq!(parsed.token, None);
            assert!(parsed.allowed_library_roots.is_empty());
            assert_eq!(parsed.scan_threads, None);
            assert_eq!(parsed.log, Log::default());
            assert_eq!(parsed.drives, Drives::default());
            Ok(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn library_roots_are_checked_for_writing() {
        Jail::expect_with(|jail| {
            assert_eq!(check_root(jail.directory()), Ok(()));
            let missing = check_root(&jail.directory().join("missing")).unwrap_err();
            assert!(missing.contains("doesn't exist"), "{missing}");
            Ok(())
        });
    }

    /// A root in a home directory the unit hides: the advice is the
    /// `ProtectHome=` drop-in, whether it looks missing or forbidden.
    #[cfg(unix)]
    #[test]
    fn a_root_in_a_hidden_home_directory_is_told_how_to_bind_it() {
        let root = Path::new("/home/alice/Music");
        for errno in [libc::EACCES, libc::ENOENT] {
            let advice = unwritable(root, io::Error::from_raw_os_error(errno), None);
            assert!(
                advice.contains("`ProtectHome=tmpfs` and `BindPaths=/home/alice/Music`"),
                "{advice}"
            );
        }
        let elsewhere = unwritable(
            Path::new("/srv/music"),
            io::Error::from_raw_os_error(libc::EACCES),
            None,
        );
        assert!(!elsewhere.contains("ProtectHome"), "{elsewhere}");
        // `/homework` isn't under `/home`.
        let lookalike = unwritable(
            Path::new("/homework"),
            io::Error::from_raw_os_error(libc::ENOENT),
            None,
        );
        assert_eq!(lookalike, "the allowed library root doesn't exist");
    }

    #[cfg(unix)]
    fn forbidden_with(gid: libc::gid_t, name: &str, member: bool, writable: bool) -> String {
        unwritable(
            Path::new("/data/media/Music/Rip"),
            io::Error::from_raw_os_error(libc::EACCES),
            Some(&Group {
                gid,
                name: name.to_owned(),
                member,
                writable,
            }),
        )
    }

    /// A root whose group the agent's user isn't in: the advice names both
    /// ways in, since a directory service's group (FreeIPA, LDAP, AD) can't
    /// take a local user with `usermod`.
    #[cfg(unix)]
    #[test]
    fn a_forbidden_root_names_both_ways_into_its_group() {
        let advice = forbidden_with(1_811_000_020, "media", false, true);
        assert!(
            advice.contains("`usermod -aG media discurator-agent` for a local group"),
            "{advice}"
        );
        assert!(
            advice.contains("`SupplementaryGroups=media` with `systemctl edit discurator-agent`"),
            "{advice}"
        );
        assert!(advice.ends_with("then restart the service"), "{advice}");
        assert!(!advice.contains("chmod"), "{advice}");

        let closed = forbidden_with(1_811_000_020, "media", false, false);
        assert!(closed.contains("`chmod g+w` the directory too"), "{closed}");

        // A group NSS can't name is given by number.
        let unnamed = forbidden_with(4242, "4242", false, true);
        assert!(unnamed.contains("`SupplementaryGroups=4242`"), "{unnamed}");
    }

    /// Nobody should join root's group, which `sudo mkdir` leaves on a
    /// directory: it needs another owner or group.
    #[cfg(unix)]
    #[test]
    fn a_root_in_roots_group_is_given_away_rather_than_joined() {
        for advice in [
            forbidden_with(0, "root", false, false),
            unwritable(
                Path::new("/srv/music"),
                io::Error::from_raw_os_error(libc::EACCES),
                None,
            ),
        ] {
            assert!(!advice.contains("-aG root"), "{advice}");
            assert!(advice.contains("`chown discurator-agent`"), "{advice}");
            assert!(
                advice.contains("`usermod -aG <group> discurator-agent`"),
                "{advice}"
            );
            assert!(advice.contains("`SupplementaryGroups=<group>`"), "{advice}");
        }
    }

    /// Already in the group: either the group may not write, or something
    /// past the mode refuses, as an NFS server that ignores the client's
    /// groups does.
    #[cfg(unix)]
    #[test]
    fn a_member_of_the_group_is_told_what_else_refuses() {
        let closed = forbidden_with(1_811_000_020, "media", true, false);
        assert!(closed.contains("`chmod g+w` the directory"), "{closed}");
        assert!(!closed.contains("usermod"), "{closed}");

        let refused = forbidden_with(1_811_000_020, "media", true, true);
        assert!(refused.contains("--manage-gids"), "{refused}");
        assert!(refused.contains("an ACL on the server"), "{refused}");
        assert!(!refused.contains("usermod"), "{refused}");
    }

    /// The agent's own group, looked up the way the warning does it.
    #[cfg(unix)]
    #[test]
    fn the_process_is_in_its_own_group() {
        // SAFETY: getegid can't fail.
        let gid = unsafe { libc::getegid() };
        assert!(in_group(gid));
        assert!(!in_group(libc::gid_t::MAX - 1));
        Jail::expect_with(|jail| {
            let group = group_of(jail.directory()).expect("the jail's directory exists");
            assert!(group.member, "{group:?}");
            assert!(group_of(&jail.directory().join("missing")).is_none());
            Ok(())
        });
    }
}
