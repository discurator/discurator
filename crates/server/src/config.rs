//! Server configuration: built-in defaults, then an optional TOML file, then
//! `DISCURATOR_*` environment variables, each overriding the one before.
//!
//! Each secret can instead come from a file, for compose, Docker and Podman
//! secrets and systemd credentials: `<setting>_file` (such as
//! `DISCURATOR_OIDC_CLIENT_SECRET_FILE`) names a file holding the value,
//! read at startup with any trailing newline left off. Setting both a value
//! and its file is an error, and so is a file that can't be read or is
//! empty. [`SECRET_FILES`] lists them; `database_password_file` is the one
//! without a setting of its own, a password put into `database_url`.

use std::{
    fmt,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize)]
pub struct Config {
    /// Address the HTTP server listens on.
    pub listen: SocketAddr,
    /// PostgreSQL connection URL. Required; there is no default. Or
    /// `database_url_file`, a file holding it; or the URL without its
    /// password and `database_password_file`, a file holding the password,
    /// which the server puts into the URL.
    pub database_url: String,
    /// How log lines are written to stderr.
    pub log_format: LogFormat,
    /// The built web app (`web/dist`, holding `index.html`) to serve at `/`.
    /// Without it the server answers only the API, as in development, where
    /// Vite serves the app.
    pub web_root: Option<PathBuf>,
    /// Where the server keeps files, such as images: the container image's
    /// mounted volume. Created at startup if missing.
    pub data_dir: Option<PathBuf>,
    /// The AccurateRip drive offset list that `scripts/drive_offsets.py`
    /// writes, to look Drives' read offsets up in: the Administrator's own
    /// file, which the web app's fetch leaves alone. Without it the server uses
    /// `drive-offsets.tsv` in the data directory, if it is there, which an
    /// Administrator fetches from Settings › Agents and Drives.
    pub drive_offsets: Option<PathBuf>,
    /// AccurateRip's drive offset page, fetched only when an Administrator
    /// asks: `https://www.accuraterip.com/driveoffsets.htm`. Only tests change
    /// it.
    pub accuraterip_url: String,

    /// Whether people can sign in with a username and password (ADR 0023).
    /// Unset (or empty), they can when there is no OIDC provider and can't
    /// when there is one.
    #[serde(default, deserialize_with = "empty_is_unset")]
    pub password_sign_in: Option<bool>,

    /// The OIDC provider's issuer URL, where `.well-known/openid-configuration`
    /// is found. Without it and the other OIDC settings, nobody signs in
    /// through a provider; an empty one is as good as none. With Authentik
    /// this is the application's `.../application/o/<slug>/` URL.
    pub oidc_issuer: Option<String>,
    /// The client ID Discurator has at the provider.
    pub oidc_client_id: Option<String>,
    /// The client secret Discurator has at the provider. Or
    /// `oidc_client_secret_file`, a file holding it.
    pub oidc_client_secret: Option<Secret>,
    /// Where the provider sends the browser back to: this server's
    /// `/api/auth/callback`, as the browser reaches it. It must be registered
    /// at the provider.
    pub oidc_redirect_url: Option<String>,
    /// The claim (in the ID token or from the userinfo endpoint) that lists
    /// the groups a person is in.
    pub oidc_groups_claim: String,
    /// The group a person must be in to sign in. Required with OIDC.
    pub oidc_required_group: Option<String>,
    /// A group that makes its members Administrators: each sign-in grants
    /// Administrator to someone whose group claim holds it, and takes it from
    /// someone whose claim no longer does. Optional; unset (or empty), only the
    /// command line makes Administrators, and the server forgets the
    /// Administrators the group made when it starts.
    pub oidc_admin_group: Option<String>,
    /// What the sign-in page calls the provider ("Authentik"). Optional.
    pub oidc_display_name: Option<String>,

    /// How long a session lasts after sign-in, in days.
    pub session_lifetime_days: u32,
    /// Let people sign in over plain HTTP, for a trusted home network
    /// without HTTPS. Off (the default), every cookie is `Secure`, and
    /// browsers drop those over plain HTTP, except on a loopback address. On,
    /// a request that came over plain HTTP gets cookies that aren't, so
    /// anyone on the network can read the session, and a password as it is
    /// typed. One over HTTPS still gets `Secure` ones.
    pub allow_plain_http: bool,
    /// The reverse proxies in front of the server: addresses and networks,
    /// with commas between them. A request from one is taken to come from
    /// the last address in its `X-Forwarded-For` that isn't one of these,
    /// and wrong passwords are then slowed down by address too, not only by
    /// username. Unset (or empty), they aren't: behind a proxy that isn't
    /// named, everyone has the proxy's address.
    pub trusted_proxies: Option<String>,
    /// Offer `POST /api/auth/dev-login`, which signs anyone in without a
    /// provider. Only debug builds have it; a release build refuses to start
    /// with this set.
    pub dev_sign_in: bool,

    /// MusicBrainz's web service, `https://musicbrainz.org/ws/2`, or a
    /// mirror.
    pub musicbrainz_url: String,
    /// How MusicBrainz can reach whoever runs this server, a URL or an email
    /// address: it goes in the User-Agent (`Discurator/<version> (
    /// <contact> )`), as MusicBrainz asks.
    pub musicbrainz_contact: Option<String>,

    /// Discogs' API, `https://api.discogs.com`.
    pub discogs_url: String,
    /// How Discogs can reach whoever runs this server, a URL or an email
    /// address: it goes in the User-Agent (`Discurator/<version>
    /// +<contact>`), as Discogs asks.
    pub discogs_contact: Option<String>,
    /// How often each Collection imported from Discogs is pulled again, in
    /// minutes, counted from the end of its last run: changes made on
    /// Discogs reach its Copies, and new items become suggested Copies.
    /// The default is 60; 0 pulls only when a User asks.
    pub discogs_pull_minutes: u32,
    /// Whether Copies are pushed to their Collections' Discogs accounts.
    /// The default is on. Off, Discogs is read-only for this server:
    /// imports and pulls still read it, but nothing is ever written to it,
    /// and pushes asked for wait until it is on again. An instance running
    /// on a copy of another's database (`adopt-copy`) turns it off, so its
    /// test edits never reach the real Discogs collections.
    pub discogs_push: bool,
    /// The consumer key of this deployment's Discogs app (discogs.com →
    /// Settings → Developers → Create an Application), so Users can connect
    /// their Discogs accounts through OAuth instead of pasting a token. With
    /// `discogs_consumer_secret`; without both, only tokens link Collections.
    pub discogs_consumer_key: Option<String>,
    /// The app's consumer secret, or `discogs_consumer_secret_file`, a file
    /// holding it.
    pub discogs_consumer_secret: Option<Secret>,
    /// Where Discogs asks a User to let this server use their account:
    /// `https://www.discogs.com/oauth/authorize`. Only tests change it.
    pub discogs_authorize_url: String,

    /// The largest Release image kept, in bytes: uploads, and images
    /// downloaded from the Cover Art Archive or Discogs, over it are refused
    /// (the Cover Art Archive's are taken as its 1200-pixel thumbnail
    /// instead). The default is 32 MiB.
    pub image_max_bytes: u64,
    /// How much the Transfer spool (`transfers/` in the data directory) may
    /// hold at once, in MiB: files relayed between Agents wait there until
    /// the receiving Agent has them. A file bigger than this goes through
    /// on its own. The default is 2048.
    pub transfer_spool_mib: u64,
    /// The Cover Art Archive, `https://coverartarchive.org`, where
    /// MusicBrainz releases' images are.
    pub cover_art_archive_url: String,
    /// Apple's iTunes Search API, `https://itunes.apple.com`, where Apple
    /// Music's album artwork is found. Only tests change it.
    pub apple_music_url: String,
    /// The Apple Music storefront (a country's two-letter code) to find
    /// artwork in when the Release's country has none: `us` unless set.
    /// Results differ by storefront.
    pub apple_music_country: String,

    /// The server's secret key: 32 random bytes in base64 (`openssl rand
    /// -base64 32`), which seals the Discogs tokens Collections are linked
    /// with. Without it, `secret.key` in the data directory is used, if it
    /// is there; without either, Collections can't be linked to Discogs.
    /// Or `secret_key_file`, a file holding it. Back it up: losing it means
    /// relinking every Collection.
    pub secret_key: Option<Secret>,
}

/// A switch that may be left unset, for which compose passes on an empty
/// value.
fn empty_is_unset<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Given {
        Switch(bool),
        Text(String),
    }
    match Option::<Given>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Given::Switch(on)) => Ok(Some(on)),
        Some(Given::Text(text)) if text.trim().is_empty() => Ok(None),
        Some(Given::Text(text)) => Err(serde::de::Error::custom(format!(
            "expected true or false, found {text:?}"
        ))),
    }
}

/// A configuration value that must never reach a log. `Debug` prints a
/// placeholder; the value is only reachable through [`Secret::expose`].
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Human-readable lines, for a terminal.
    Text,
    /// One JSON object per line, for log collectors.
    Json,
}

/// The claim most providers list a person's groups in.
const DEFAULT_GROUPS_CLAIM: &str = "groups";

/// The settings that can come from a file instead, each with the setting
/// that names its file.
pub const SECRET_FILES: [(&str, &str); 4] = [
    ("database_url", "database_url_file"),
    ("oidc_client_secret", "oidc_client_secret_file"),
    ("secret_key", "secret_key_file"),
    ("discogs_consumer_secret", "discogs_consumer_secret_file"),
];

/// The settings naming files that secrets are read from. They aren't
/// [`Config`]'s: [`Config::load`] reads the files into the settings.
#[derive(Deserialize)]
struct SecretFileSettings {
    database_url_file: Option<PathBuf>,
    oidc_client_secret_file: Option<PathBuf>,
    secret_key_file: Option<PathBuf>,
    discogs_consumer_secret_file: Option<PathBuf>,
    database_password_file: Option<PathBuf>,
}

#[derive(Serialize)]
struct Defaults {
    listen: SocketAddr,
    log_format: LogFormat,
    oidc_groups_claim: &'static str,
    session_lifetime_days: u32,
    allow_plain_http: bool,
    dev_sign_in: bool,
    musicbrainz_url: &'static str,
    discogs_url: &'static str,
    discogs_pull_minutes: u32,
    discogs_push: bool,
    discogs_authorize_url: &'static str,
    image_max_bytes: u64,
    transfer_spool_mib: u64,
    cover_art_archive_url: &'static str,
    accuraterip_url: &'static str,
    apple_music_url: &'static str,
    apple_music_country: &'static str,
}

impl Config {
    /// Load the configuration. `file`, when given, must exist.
    pub fn load(file: Option<&Path>) -> Result<Self, Box<figment::Error>> {
        let mut config: Self = with_secret_files(Self::figment(file))?.extract()?;
        // compose passes an unset variable on as an empty one: no file.
        config.drive_offsets = config
            .drive_offsets
            .filter(|path| !path.as_os_str().is_empty());
        for setting in [
            &mut config.oidc_issuer,
            &mut config.oidc_client_id,
            &mut config.oidc_redirect_url,
            &mut config.oidc_required_group,
            &mut config.oidc_admin_group,
            &mut config.oidc_display_name,
            &mut config.trusted_proxies,
        ] {
            *setting = setting.take().filter(|value| !value.trim().is_empty());
        }
        config.oidc_client_secret = config
            .oidc_client_secret
            .filter(|secret| !secret.expose().trim().is_empty());
        if config.oidc_groups_claim.trim().is_empty() {
            config.oidc_groups_claim = DEFAULT_GROUPS_CLAIM.to_owned();
        }
        Ok(config)
    }

    /// Whether any setting OIDC needs is there. Only some of them is an
    /// error ([`crate::auth::oidc::Settings::from_config`]).
    pub fn has_oidc(&self) -> bool {
        self.oidc_issuer.is_some()
            || self.oidc_client_id.is_some()
            || self.oidc_client_secret.is_some()
            || self.oidc_redirect_url.is_some()
            || self.oidc_required_group.is_some()
    }

    /// Whether people can sign in with a password: as set, or else when
    /// there is no other way in.
    pub fn has_passwords(&self) -> bool {
        self.password_sign_in.unwrap_or(!self.has_oidc())
    }

    /// Only the address the server listens on, from the same places as
    /// [`load`](Self::load): what `healthcheck` needs, without the settings
    /// and secrets it doesn't (such as the database URL).
    pub fn load_listen(file: Option<&Path>) -> Result<SocketAddr, Box<figment::Error>> {
        Ok(Self::figment(file).extract_inner("listen")?)
    }

    /// The defaults, `file` and the environment, without the secrets'
    /// files read.
    fn figment(file: Option<&Path>) -> Figment {
        let defaults = Defaults {
            listen: SocketAddr::from(([127, 0, 0, 1], 8080)),
            log_format: LogFormat::Text,
            oidc_groups_claim: DEFAULT_GROUPS_CLAIM,
            session_lifetime_days: 30,
            allow_plain_http: false,
            dev_sign_in: false,
            musicbrainz_url: crate::musicbrainz::client::DEFAULT_BASE_URL,
            discogs_url: crate::discogs::client::DEFAULT_BASE_URL,
            discogs_pull_minutes: 60,
            discogs_push: true,
            discogs_authorize_url: crate::discogs::client::DEFAULT_AUTHORIZE_URL,
            image_max_bytes: crate::images::store::DEFAULT_MAX_BYTES,
            transfer_spool_mib: 2048,
            cover_art_archive_url: crate::images::cover_art_archive::DEFAULT_BASE_URL,
            accuraterip_url: crate::drive_offsets::page::DEFAULT_URL,
            apple_music_url: crate::images::apple_music::DEFAULT_BASE_URL,
            apple_music_country: crate::images::apple_music::DEFAULT_COUNTRY,
        };
        let mut figment = Figment::from(Serialized::defaults(defaults));
        if let Some(file) = file {
            figment = figment.merge(Toml::file_exact(file));
        }
        figment.merge(Env::prefixed("DISCURATOR_"))
    }
}

/// `figment` with the secrets that its `*_file` settings name read into the
/// settings they stand for.
fn with_secret_files(mut figment: Figment) -> Result<Figment, Box<figment::Error>> {
    let files: SecretFileSettings = figment.extract()?;
    let named = [
        files.database_url_file,
        files.oidc_client_secret_file,
        files.secret_key_file,
        files.discogs_consumer_secret_file,
    ];
    for ((setting, file_setting), path) in SECRET_FILES.into_iter().zip(named) {
        let Some(path) = path else { continue };
        // OIDC is optional, but compose always names this file, and passes an
        // unset variable on as an empty one: both are as good as unset.
        let optional = setting == "oidc_client_secret";
        if optional && path.as_os_str().is_empty() {
            continue;
        }
        if optional
            && figment
                .extract_inner::<String>(setting)
                .is_ok_and(|value| value.trim().is_empty())
        {
            figment = figment.merge(Serialized::default(
                setting,
                read_file(file_setting, &path)?,
            ));
            continue;
        }
        if figment.contains(setting) {
            return Err(message(format!(
                "set either {} or {}, not both",
                describe(setting),
                describe(file_setting)
            )));
        }
        let value = if optional {
            read_file(file_setting, &path)?
        } else {
            read_secret(file_setting, &path)?
        };
        figment = figment.merge(Serialized::default(setting, value));
    }
    if let Some(path) = files.database_password_file {
        let password = read_secret("database_password_file", &path)?;
        // Without a URL, extracting the configuration says it is missing.
        if let Ok(url) = figment.extract_inner::<String>("database_url") {
            let url = with_password(&url, &password)?;
            figment = figment.merge(Serialized::default("database_url", url));
        }
    }
    Ok(figment)
}

/// The secret in the file at `path`, which `file_setting` names, without a
/// trailing newline.
fn read_secret(file_setting: &str, path: &Path) -> Result<String, Box<figment::Error>> {
    let value = read_file(file_setting, path)?;
    if value.is_empty() {
        return Err(message(format!(
            "{} ({}) is empty",
            describe(file_setting),
            path.display()
        )));
    }
    Ok(value)
}

/// [`read_secret`], for a file that may be empty.
fn read_file(file_setting: &str, path: &Path) -> Result<String, Box<figment::Error>> {
    let contents = std::fs::read_to_string(path).map_err(|error| {
        message(format!(
            "couldn't read {} ({}): {error}",
            describe(file_setting),
            path.display()
        ))
    })?;
    Ok(contents.trim_end_matches(['\n', '\r']).to_owned())
}

/// `url` with `password` put into it, which it mustn't already have.
fn with_password(url: &str, password: &str) -> Result<String, Box<figment::Error>> {
    let mut parsed = url::Url::parse(url)
        .map_err(|error| message(format!("database_url isn't a URL: {error}")))?;
    if parsed.password().is_some() {
        return Err(message(format!(
            "database_url has a password, and {} gives one too: leave it out of the URL",
            describe("database_password_file")
        )));
    }
    parsed
        .set_password(Some(password))
        .map_err(|()| message("database_url can't take a password".to_owned()))?;
    Ok(parsed.into())
}

/// A setting by its name and its environment variable's.
fn describe(setting: &str) -> String {
    format!("{setting} (DISCURATOR_{})", setting.to_uppercase())
}

fn message(message: String) -> Box<figment::Error> {
    Box::new(figment::Error::from(message))
}

#[cfg(test)]
// figment's `Jail` closures return its (large) error type by value.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;
    use figment::Jail;

    #[test]
    fn environment_overrides_file_and_defaults() {
        Jail::expect_with(|jail| {
            jail.create_file(
                "server.toml",
                r#"
                    listen = "0.0.0.0:9000"
                    database_url = "postgres://from-file/db"
                "#,
            )?;
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");

            let config = Config::load(Some(Path::new("server.toml"))).map_err(|e| *e)?;
            assert_eq!(config.listen, SocketAddr::from(([0, 0, 0, 0], 9000)));
            assert_eq!(config.database_url, "postgres://from-env/db");
            assert_eq!(config.log_format, LogFormat::Text);
            assert_eq!(config.oidc_groups_claim, "groups");
            assert!(config.oidc_issuer.is_none());
            assert!(!config.dev_sign_in);
            assert!(!config.allow_plain_http);
            assert!(config.web_root.is_none());
            assert!(config.data_dir.is_none());
            assert!(config.drive_offsets.is_none());
            assert_eq!(config.musicbrainz_url, "https://musicbrainz.org/ws/2");
            assert!(config.musicbrainz_contact.is_none());
            assert_eq!(config.discogs_url, "https://api.discogs.com");
            assert!(config.discogs_contact.is_none());
            assert!(config.discogs_push);
            assert!(config.secret_key.is_none());
            assert_eq!(config.image_max_bytes, 32 * 1024 * 1024);
            assert_eq!(config.cover_art_archive_url, "https://coverartarchive.org");
            Ok(())
        });
    }

    #[test]
    fn secrets_do_not_show_in_debug_output() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            jail.set_env("DISCURATOR_OIDC_CLIENT_SECRET", "hunter2");
            jail.set_env("DISCURATOR_SECRET_KEY", "swordfish");
            let config = Config::load(None).map_err(|e| *e)?;
            let secret = config.oidc_client_secret.expect("secret is set");
            assert_eq!(secret.expose(), "hunter2");
            assert!(!format!("{secret:?}").contains("hunter2"));
            let key = config.secret_key.expect("key is set");
            assert_eq!(key.expose(), "swordfish");
            assert!(!format!("{key:?}").contains("swordfish"));
            Ok(())
        });
    }

    #[test]
    fn an_empty_drive_offsets_setting_names_no_file() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            jail.set_env("DISCURATOR_DRIVE_OFFSETS", "");
            assert!(Config::load(None).map_err(|e| *e)?.drive_offsets.is_none());
            jail.set_env("DISCURATOR_DRIVE_OFFSETS", "/data/offsets.tsv");
            assert_eq!(
                Config::load(None).map_err(|e| *e)?.drive_offsets,
                Some(PathBuf::from("/data/offsets.tsv"))
            );
            Ok(())
        });
    }

    #[test]
    fn empty_oidc_settings_are_no_oidc() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            for name in [
                "PASSWORD_SIGN_IN",
                "OIDC_ISSUER",
                "OIDC_CLIENT_ID",
                "OIDC_CLIENT_SECRET",
                "OIDC_CLIENT_SECRET_FILE",
                "OIDC_REDIRECT_URL",
                "OIDC_REQUIRED_GROUP",
                "OIDC_ADMIN_GROUP",
                "OIDC_GROUPS_CLAIM",
                "OIDC_DISPLAY_NAME",
                "TRUSTED_PROXIES",
            ] {
                jail.set_env(format!("DISCURATOR_{name}"), "");
            }
            let config = Config::load(None).map_err(|e| *e)?;
            assert!(!config.has_oidc());
            assert_eq!(config.password_sign_in, None);
            assert!(config.has_passwords());
            assert_eq!(config.oidc_groups_claim, "groups");
            assert_eq!(config.oidc_display_name, None);
            assert_eq!(config.trusted_proxies, None);

            // compose mounts the secret's file whether or not it holds one.
            jail.create_file("client-secret", "\n")?;
            jail.set_env("DISCURATOR_OIDC_CLIENT_SECRET_FILE", "client-secret");
            assert!(!Config::load(None).map_err(|e| *e)?.has_oidc());
            jail.create_file("client-secret", "hunter2\n")?;
            let config = Config::load(None).map_err(|e| *e)?;
            assert_eq!(config.oidc_client_secret.unwrap().expose(), "hunter2");
            Ok(())
        });
    }

    #[test]
    fn password_sign_in_is_what_there_is_without_oidc() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            assert!(Config::load(None).map_err(|e| *e)?.has_passwords());
            jail.set_env("DISCURATOR_PASSWORD_SIGN_IN", "false");
            assert!(!Config::load(None).map_err(|e| *e)?.has_passwords());
            jail.set_env("DISCURATOR_PASSWORD_SIGN_IN", "");
            jail.set_env("DISCURATOR_OIDC_ISSUER", "https://auth.example/");
            assert!(!Config::load(None).map_err(|e| *e)?.has_passwords());
            jail.set_env("DISCURATOR_PASSWORD_SIGN_IN", "true");
            assert!(Config::load(None).map_err(|e| *e)?.has_passwords());
            jail.set_env("DISCURATOR_PASSWORD_SIGN_IN", "maybe");
            let error = Config::load(None).err().unwrap().to_string();
            assert!(error.contains("true or false"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn discogs_pushes_can_be_turned_off() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            jail.set_env("DISCURATOR_DISCOGS_PUSH", "false");
            assert!(!Config::load(None).map_err(|e| *e)?.discogs_push);
            Ok(())
        });
    }

    #[test]
    fn database_url_is_required() {
        Jail::expect_with(|_| {
            let error = Config::load(None).err().expect("loading should fail");
            assert!(error.to_string().contains("database_url"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn secrets_come_from_files() {
        Jail::expect_with(|jail| {
            jail.create_file("database-url", "postgres://from-file/db\n")?;
            jail.create_file("client-secret", "hunter2\r\n")?;
            jail.create_file("secret-key", "swordfish")?;
            jail.set_env("DISCURATOR_DATABASE_URL_FILE", "database-url");
            jail.set_env("DISCURATOR_OIDC_CLIENT_SECRET_FILE", "client-secret");
            jail.set_env("DISCURATOR_SECRET_KEY_FILE", "secret-key");
            let config = Config::load(None).map_err(|e| *e)?;
            assert_eq!(config.database_url, "postgres://from-file/db");
            let secret = config.oidc_client_secret.expect("secret is set");
            assert_eq!(secret.expose(), "hunter2");
            assert_eq!(config.secret_key.expect("key is set").expose(), "swordfish");
            Ok(())
        });
    }

    #[test]
    fn secret_files_can_be_named_in_the_file() {
        Jail::expect_with(|jail| {
            jail.create_file("client-secret", "hunter2\n")?;
            jail.create_file(
                "server.toml",
                r#"
                    database_url = "postgres://from-file/db"
                    oidc_client_secret_file = "client-secret"
                "#,
            )?;
            let config = Config::load(Some(Path::new("server.toml"))).map_err(|e| *e)?;
            let secret = config.oidc_client_secret.expect("secret is set");
            assert_eq!(secret.expose(), "hunter2");
            Ok(())
        });
    }

    #[test]
    fn a_value_and_its_file_are_refused_together() {
        for (setting, file_setting) in SECRET_FILES {
            Jail::expect_with(|jail| {
                jail.create_file("secret", "from-file")?;
                jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
                jail.set_env(format!("DISCURATOR_{}", setting.to_uppercase()), "from-env");
                jail.set_env(
                    format!("DISCURATOR_{}", file_setting.to_uppercase()),
                    "secret",
                );
                let error = Config::load(None).err().expect("loading should fail");
                let error = error.to_string();
                assert!(error.contains(&setting.to_uppercase()), "{error}");
                assert!(error.contains(&file_setting.to_uppercase()), "{error}");
                assert!(error.contains("not both"), "{error}");
                Ok(())
            });
        }
    }

    #[test]
    fn a_value_in_the_toml_file_and_its_file_are_refused_together() {
        Jail::expect_with(|jail| {
            jail.create_file("secret", "from-file")?;
            jail.create_file("server.toml", r#"oidc_client_secret = "in-the-file""#)?;
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            jail.set_env("DISCURATOR_OIDC_CLIENT_SECRET_FILE", "secret");
            let error = Config::load(Some(Path::new("server.toml")))
                .err()
                .expect("loading should fail");
            assert!(error.to_string().contains("not both"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn a_secret_file_must_be_readable_and_not_empty() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            jail.set_env("DISCURATOR_SECRET_KEY_FILE", "missing");
            let error = Config::load(None).err().expect("loading should fail");
            let error = error.to_string();
            assert!(error.contains("couldn't read secret_key_file"), "{error}");
            assert!(error.contains("missing"), "{error}");

            jail.create_file("empty", "\n")?;
            jail.set_env("DISCURATOR_SECRET_KEY_FILE", "empty");
            let error = Config::load(None).err().expect("loading should fail");
            assert!(error.to_string().contains("is empty"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn the_database_password_goes_into_the_url() {
        Jail::expect_with(|jail| {
            jail.create_file("password", "p@ss/w:rd\n")?;
            jail.set_env(
                "DISCURATOR_DATABASE_URL",
                "postgres://discurator@postgres:5432/db",
            );
            jail.set_env("DISCURATOR_DATABASE_PASSWORD_FILE", "password");
            let config = Config::load(None).map_err(|e| *e)?;
            assert_eq!(
                config.database_url,
                "postgres://discurator:p%40ss%2Fw%3Ard@postgres:5432/db"
            );
            Ok(())
        });
    }

    #[test]
    fn the_database_password_goes_into_a_url_from_a_file() {
        Jail::expect_with(|jail| {
            jail.create_file("url", "postgres://discurator@postgres/db")?;
            jail.create_file("password", "hunter2")?;
            jail.set_env("DISCURATOR_DATABASE_URL_FILE", "url");
            jail.set_env("DISCURATOR_DATABASE_PASSWORD_FILE", "password");
            let config = Config::load(None).map_err(|e| *e)?;
            assert_eq!(
                config.database_url,
                "postgres://discurator:hunter2@postgres/db"
            );
            Ok(())
        });
    }

    #[test]
    fn a_url_with_a_password_and_a_password_file_are_refused_together() {
        Jail::expect_with(|jail| {
            jail.create_file("password", "hunter2")?;
            jail.set_env(
                "DISCURATOR_DATABASE_URL",
                "postgres://discurator:other@postgres/db",
            );
            jail.set_env("DISCURATOR_DATABASE_PASSWORD_FILE", "password");
            let error = Config::load(None).err().expect("loading should fail");
            let error = error.to_string();
            assert!(
                error.contains("DISCURATOR_DATABASE_PASSWORD_FILE"),
                "{error}"
            );
            assert!(!error.contains("other"), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn a_password_file_still_needs_a_url() {
        Jail::expect_with(|jail| {
            jail.create_file("password", "hunter2")?;
            jail.set_env("DISCURATOR_DATABASE_PASSWORD_FILE", "password");
            let error = Config::load(None).err().expect("loading should fail");
            assert!(error.to_string().contains("database_url"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn the_listen_address_loads_on_its_own() {
        Jail::expect_with(|jail| {
            assert_eq!(
                Config::load_listen(None).map_err(|e| *e)?,
                SocketAddr::from(([127, 0, 0, 1], 8080))
            );
            jail.set_env("DISCURATOR_LISTEN", "0.0.0.0:9000");
            // Without the database URL, and with a secret file that isn't there.
            jail.set_env("DISCURATOR_SECRET_KEY_FILE", "missing");
            assert_eq!(
                Config::load_listen(None).map_err(|e| *e)?,
                SocketAddr::from(([0, 0, 0, 0], 9000))
            );
            Ok(())
        });
    }

    #[test]
    fn a_named_file_must_exist() {
        Jail::expect_with(|jail| {
            jail.set_env("DISCURATOR_DATABASE_URL", "postgres://from-env/db");
            assert!(Config::load(Some(Path::new("missing.toml"))).is_err());
            Ok(())
        });
    }
}
