use std::{io::IsTerminal, path::PathBuf, time::Duration};

use anyhow::Context;
use clap::{Parser, Subcommand};
use discurator_server::{
    admin::{self, SettingsCommand, TokensCommand, UsersCommand},
    config::{Config, LogFormat},
};
use tracing_subscriber::EnvFilter;

/// The Discurator server.
#[derive(Parser)]
#[command(version = discurator_server::VERSION)]
struct Cli {
    /// TOML configuration file. `DISCURATOR_*` environment variables override
    /// its settings.
    #[arg(long, short, env = "DISCURATOR_CONFIG", global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Apply database migrations and serve the API (the default).
    Serve,
    /// Print the API's OpenAPI document. Needs no configuration or database;
    /// `crates/server/openapi.json` is this command's output.
    Openapi,
    /// List and add Users, give them a Temporary password, and make them
    /// admins or not. Works on the database, with or without the server
    /// running.
    Users {
        #[command(subcommand)]
        command: UsersCommand,
    },
    /// Ask the server running on this machine whether it is healthy
    /// (`/healthz`, at the configured listen address), for a container's
    /// health check. Prints the answer and exits 0 when it is, or says why
    /// not and exits 1. Needs only the listen address from the
    /// configuration.
    Healthcheck {
        /// How many seconds to wait for the answer.
        #[arg(long, default_value_t = discurator_server::healthcheck::DEFAULT_TIMEOUT.as_secs())]
        timeout: u64,
    },
    /// Make, list and revoke Users' personal API tokens. Works on the database,
    /// with or without the server running.
    Tokens {
        #[command(subcommand)]
        command: TokensCommand,
    },
    /// Show and change the server's settings, such as whether the MCP
    /// server answers. Works on the database, with or without the server
    /// running; a running server follows at its next request.
    Settings {
        #[command(subcommand)]
        command: SettingsCommand,
    },
    /// Make a copy of another instance's database (a test instance's
    /// refresh from production's) safe to run as this one, once, after
    /// restoring it and before starting the server: move its Users to this
    /// instance's issuer, end every session, revoke every personal API
    /// token, disable every Agent with a new token, drop the Discogs
    /// tokens, and end the jobs and Rip sessions in flight. Refuses, and
    /// changes nothing, on a database that looks like this instance's own.
    /// Prints what it changed.
    AdoptCopy(discurator_server::adopt::Args),
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let admin = match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => {
            let config = Config::load(cli.config.as_deref()).context("loading configuration")?;
            init_logging(config.log_format);
            return discurator_server::serve(config).await;
        }
        Command::Openapi => {
            print!("{}", discurator_server::openapi_json());
            return Ok(());
        }
        Command::Healthcheck { timeout } => {
            let listen =
                Config::load_listen(cli.config.as_deref()).context("loading configuration")?;
            let health =
                discurator_server::healthcheck::check(listen, Duration::from_secs(timeout)).await?;
            println!("{health}");
            return Ok(());
        }
        Command::AdoptCopy(args) => {
            let config = Config::load(cli.config.as_deref()).context("loading configuration")?;
            init_logging(config.log_format);
            return discurator_server::adopt::run(&config, &args, &mut std::io::stdout().lock())
                .await;
        }
        Command::Users { command } => admin::Command::Users(command),
        Command::Tokens { command } => admin::Command::Tokens(command),
        Command::Settings { command } => admin::Command::Settings(command),
    };
    let config = Config::load(cli.config.as_deref()).context("loading configuration")?;
    init_logging(config.log_format);
    admin::run(&config, admin, &mut std::io::stdout().lock()).await
}

/// Log to stderr, filtered by `RUST_LOG`. The default is `info`, without
/// PostgreSQL's notices (such as "relation already exists, skipping" on every
/// start).
fn init_logging(format: LogFormat) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx::postgres::notice=warn"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr);
    match format {
        LogFormat::Text => builder.init(),
        LogFormat::Json => builder.json().init(),
    }
}
