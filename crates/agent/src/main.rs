//! The `discurator-agent` program: reads its configuration and keeps a
//! connection to the server (see the library's docs).

use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use clap::{Parser, Subcommand};
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

use discurator_agent::{
    VERSION,
    backoff::{Backoff, jitter},
    config::{self, Config, Overrides},
    databases::{Databases, Endpoints},
    disc::{self, fake::FakeReader},
    discs::{DiscSource, FakeDiscs, Hardware},
    drives::{DriveSource, FakeFile, Ignoring, Sysfs},
    library_roots::LibraryRoots,
    notify, read_disc,
    ripping::{self, Ripper},
    session::{self, Ended, Target},
    threads::Threads,
};

/// How often the Rip sessions look for discs going in and out.
const DISC_POLL: Duration = Duration::from_secs(2);

/// A connection that stayed up this long worked: the next failure starts the
/// backoff from the beginning.
const STABLE: Duration = Duration::from_secs(30);

/// The exit status for a configuration that won't do (`EX_CONFIG`). The
/// systemd unit doesn't restart the agent after it, since trying again
/// can't help.
const EX_CONFIG: u8 = 78;

/// Every setting can also be in the configuration file; these override it.
#[derive(Parser)]
#[command(version = VERSION, about = "The Discurator agent")]
struct Args {
    /// The configuration file. Without it, /etc/discurator-agent/config.toml
    /// is read if it exists.
    #[arg(long, env = "DISCURATOR_AGENT_CONFIG", value_name = "FILE")]
    config: Option<PathBuf>,
    /// The Discurator server, as `http(s)://host[:port]` (`server`).
    #[arg(long, env = "DISCURATOR_AGENT_SERVER", value_name = "URL")]
    server: Option<String>,
    /// The Agent's token (`dsa_…`), from registering it on the server
    /// (`token`). Prefer a token file: other users can read the command line
    /// from the process list.
    #[arg(long, env = "DISCURATOR_AGENT_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// A file holding the Agent's token and nothing else (`token_file`).
    #[arg(long, env = "DISCURATOR_AGENT_TOKEN_FILE", value_name = "FILE")]
    token_file: Option<PathBuf>,
    /// A directory the agent may touch files in, as a Media library
    /// (`allowed_library_roots`). Repeat it for more, or separate them with
    /// `:`. Replaces the file's list.
    #[arg(
        long = "allowed-library-root",
        env = "DISCURATOR_AGENT_ALLOWED_LIBRARY_ROOTS",
        value_name = "PATH",
        value_delimiter = ':'
    )]
    allowed_library_roots: Vec<PathBuf>,
    /// Where Rips for Media libraries on other Agents are staged
    /// (`spool`), until they are transferred.
    #[arg(long, env = "DISCURATOR_AGENT_SPOOL", value_name = "PATH")]
    spool: Option<PathBuf>,
    /// How many files a Scan reads, and a rip check decodes, at once
    /// (`scan_threads`). 0, or unset, is as many as the CPUs the agent may
    /// use; 1 reads one at a time, for a spinning disk.
    #[arg(long, env = "DISCURATOR_AGENT_SCAN_THREADS", value_name = "COUNT")]
    scan_threads: Option<usize>,
    /// Report the Drives listed in this JSON file instead of the machine's
    /// own, for development (`drives.fake`): `[{"device": "/dev/sr0",
    /// "vendor": "HL-DT-ST", "model": "BD-RE BH16NS40", "serial": "K9"}]`. It
    /// is read again every few seconds, so editing it adds and removes
    /// Drives.
    #[arg(long, env = "DISCURATOR_AGENT_DRIVES", value_name = "FILE")]
    drives: Option<PathBuf>,
    /// Read the made-up disc this cue sheet describes, whose FILE is a WAV,
    /// instead of the drives' own discs, for development
    /// (`drives.fake_disc.cue`).
    #[arg(long, env = "DISCURATOR_AGENT_FAKE_DISC", value_name = "CUE")]
    fake_disc: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Rip the disc in a drive without the server, and print each track's
    /// MD5 (FLAC's, as `metaflac --show-md5sum` shows it), its AccurateRip
    /// and CTDB checksums, and the Verdict, to check the drive against a
    /// known-good rip. It needs no configuration, and writes nothing
    /// unless told to stage the Rip (`--into`).
    ReadDisc {
        /// The drive's device, such as /dev/sr0, or an image: BIN/CUE (.cue)
        /// or cdrdao (.toc).
        device: PathBuf,
        /// The Drive's read offset, in samples, as the server has it.
        #[arg(long, allow_hyphen_values = true, required_unless_present = "probe")]
        read_offset: Option<i32>,
        /// Rip only this track (0 for a hidden track one); repeat it for
        /// more. Every track by default.
        #[arg(long = "track", value_name = "NUMBER")]
        tracks: Vec<u8>,
        /// Stage the Rip in this folder, made if it is missing, as a Rip
        /// session does: each track as FLAC, the cue sheet and the log.
        #[arg(long, value_name = "FOLDER")]
        into: Option<PathBuf>,
        /// The read speed to ask the drive for before every pass: max
        /// (MMC's maximum, the default), full (-1 to Linux), drive (the
        /// fastest the drive says it reads), none, or a number of times 1x,
        /// such as 48. With RUST_LOG=discurator_agent::disc=debug, the log
        /// says what the drive answered.
        #[arg(long, default_value_t = disc::Speed::default())]
        speed: disc::Speed,
        /// A pass that reads clean audio slower than this at the start of
        /// the disc, in times 1x, asks for the speed again; the limit grows
        /// towards the edge, as a CAV drive's speed does. 4 by default;
        /// none never asks again.
        #[arg(long, value_name = "TIMES", default_value = "4", value_parser = slow_below)]
        slow_below: SlowBelow,
        /// Rip nothing: print what the drive says of itself and what the
        /// native engine detects of it (its C2 pointers, overread and cache).
        /// It needs a disc in.
        #[arg(long, conflicts_with_all = ["tracks", "into"])]
        probe: bool,
    },
}

fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(Command::ReadDisc {
        device,
        read_offset,
        tracks,
        into,
        speed,
        slow_below,
        probe,
    }) = args.command
    {
        if probe {
            return probe_drive(&device);
        }
        let read_offset = read_offset.expect("clap asks for it without --probe");
        let options = read_disc::Options {
            drive: device.display().to_string(),
            read_offset,
            tracks,
            into,
            speed,
            slow_below: slow_below.0,
        };
        return read_disc(&device, options);
    }
    let overrides = Overrides {
        server: args.server,
        token: args.token,
        token_file: args.token_file,
        allowed_library_roots: args.allowed_library_roots,
        spool: args.spool,
        scan_threads: args.scan_threads,
        fake_drives: args.drives,
        fake_disc: args.fake_disc,
    };
    // Before logging is set up, since the configuration says how to log: a
    // plain line on stderr, which is what journald shows.
    let config = match Config::load(
        args.config.as_deref(),
        Path::new(config::DEFAULT_FILE),
        overrides,
    ) {
        Ok(config) => config,
        Err(error) => return config_error(error),
    };
    let filter = match EnvFilter::try_from_default_env() {
        Ok(filter) => filter,
        Err(_) => match EnvFilter::try_new(&config.log.level) {
            Ok(filter) => filter,
            Err(error) => {
                return config_error(anyhow::anyhow!(
                    "invalid `log.level` {:?}: {error}",
                    config.log.level
                ));
            }
        },
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        // No colour codes in journald or a log file.
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    install_tls_provider();

    let Config {
        server,
        token,
        allowed_library_roots,
        spool,
        scan_threads,
        drives,
        log: _,
        file,
        warnings,
    } = config;
    let target = match Target::new(&server, token.expose().to_owned()) {
        Ok(target) => target,
        Err(error) => return config_error(error.context("invalid `server`")),
    };
    tracing::info!(
        version = VERSION,
        protocol_version = discurator_protocol::PROTOCOL_VERSION,
        server = target.url,
        config = file.as_deref().map(|file| file.display().to_string()),
        "starting"
    );
    for warning in warnings {
        tracing::warn!("{warning}");
    }
    // The Agent reports these, and refuses to touch anything outside them
    // (`library_roots`), whatever the server says.
    let library_roots = match LibraryRoots::new(allowed_library_roots.iter().cloned()) {
        Ok(roots) => roots,
        Err(error) => {
            return config_error(anyhow::anyhow!("invalid `allowed_library_roots`: {error}"));
        }
    };
    // Rip sessions stage Rips for other Agents' libraries there.
    tracing::info!(spool = %spool.display(), "spool");
    tracing::info!(
        threads = scan_threads.get(),
        from = scan_threads.source(),
        "a Scan reads, and a rip check decodes, this many files at once"
    );
    if library_roots.is_empty() {
        tracing::info!("no allowed library roots: this Agent hosts no Media libraries");
    }
    for root in &allowed_library_roots {
        match config::check_root(root).map(|()| library_roots.check(root)) {
            Ok(Ok(resolved)) => tracing::info!(
                root = %root.display(),
                resolved = %resolved.display(),
                "allowed library root"
            ),
            Ok(Err(problem)) => tracing::warn!(root = %root.display(), "{problem}"),
            Err(problem) => tracing::warn!(root = %root.display(), "{problem}"),
        }
    }

    let config::Drives {
        ignore,
        fake,
        fake_disc,
        ..
    } = drives;
    let source: Box<dyn DriveSource> = match fake {
        Some(path) => {
            tracing::info!(path = %path.display(), "reporting fake Drives");
            Box::new(FakeFile { path })
        }
        None => Box::new(Sysfs::default()),
    };
    let source: Box<dyn DriveSource> = if ignore.is_empty() {
        source
    } else {
        tracing::info!(ignore = ?ignore, "ignoring Drives");
        Box::new(Ignoring { source, ignore })
    };
    let source: Arc<dyn DriveSource> = Arc::from(source);
    // The Rip sessions read the drives' discs, or the fake disc, in its
    // Drive. A fake disc that can't be opened is a configuration error.
    let discs: Arc<dyn DiscSource> = match fake_disc {
        Some(disc) => {
            if let Err(error) = FakeReader::open(&disc) {
                return config_error(anyhow::anyhow!("invalid `drives.fake_disc`: {error}"));
            }
            let device = disc.device.clone().unwrap_or_else(|| "/dev/sr0".to_owned());
            tracing::info!(
                cue = %disc.cue.display(),
                device,
                read_offset = disc.read_offset,
                errors = disc.errors.len(),
                jitter = disc.jitter.len(),
                "a fake disc is in a Drive"
            );
            let fakes = FakeDiscs::default();
            fakes.insert(&device, disc);
            Arc::new(fakes)
        }
        None => Arc::new(Hardware),
    };
    let databases = match Databases::new(Endpoints::default()) {
        Ok(databases) => databases,
        Err(error) => return config_error(error.context("setting up the database lookups")),
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the async runtime starts");
    let settings = ripping::Settings {
        drives: source.clone(),
        discs,
        library_roots: library_roots.clone(),
        spool,
        databases,
        poll: DISC_POLL,
    };
    runtime.block_on(run(
        &target,
        source.as_ref(),
        &library_roots,
        settings,
        scan_threads,
    ));
    ExitCode::SUCCESS
}

/// Makes *ring* the process's TLS crypto provider, for the WebSocket to the
/// server and the lookups. Call it once, before the first connection.
///
/// rustls deprecates its *ring* provider because it has no post-quantum key
/// exchange. The other one, aws-lc-rs, changes what the packages are built
/// with, so moving to it is a change of its own (#1482).
#[expect(
    deprecated,
    reason = "ring has no post-quantum key exchange, but is still supported"
)]
fn install_tls_provider() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("no other TLS crypto provider is installed");
}

/// `read-disc`: rip a disc and print it. Logs go to stderr, at `warn`
/// (and `info` for the pipeline, which says when a pass reads slowly)
/// unless `RUST_LOG` says otherwise.
fn read_disc(device: &Path, options: read_disc::Options) -> ExitCode {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn,discurator_agent::rip=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    install_tls_provider();
    let run = async {
        let reader = discurator_agent::discs::open(&device.to_string_lossy())?;
        let databases = Databases::new(Endpoints::default())?;
        read_disc::read_disc(
            reader,
            &databases,
            options,
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        )
        .await
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the async runtime starts");
    match runtime.block_on(run) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("discurator-agent: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// `read-disc --probe`: print what the drive says and the native engine
/// detects.
fn probe_drive(device: &Path) -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    match read_disc::probe(device, &mut std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("discurator-agent: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// `read-disc --slow-below`: a speed in times 1x, or none.
#[derive(Debug, Clone, Copy)]
struct SlowBelow(Option<f64>);

fn slow_below(text: &str) -> Result<SlowBelow, String> {
    if text == "none" {
        return Ok(SlowBelow(None));
    }
    text.trim_end_matches(['x', 'X'])
        .parse::<f64>()
        .ok()
        .filter(|times| times.is_finite() && *times > 0.0)
        .map(|times| SlowBelow(Some(times)))
        .ok_or_else(|| "expected none or a speed above 0, in times 1x".to_owned())
}

fn config_error(error: anyhow::Error) -> ExitCode {
    eprintln!("discurator-agent: {error:#}");
    ExitCode::from(EX_CONFIG)
}

/// Keep a connection to the server, reconnecting as needed, until a signal
/// stops the agent.
async fn run(
    target: &Target,
    drives: &dyn DriveSource,
    library_roots: &LibraryRoots,
    ripping: ripping::Settings,
    scan_threads: Threads,
) {
    let ripper = Ripper::spawn(ripping);
    let (stop, mut stopping) = watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        notify::stopping();
        stop.send_replace(true);
    });
    notify::ready();

    let mut backoff = Backoff::default();
    // What a connection that ended left the server unsure of, for the next.
    let mut unconfirmed = session::Unconfirmed::default();
    loop {
        notify::status(&format!("Connecting to {}", target.url));
        let ended = session::run_with_threads(
            target,
            drives,
            library_roots,
            &mut unconfirmed,
            &mut stopping,
            Some(&ripper),
            scan_threads,
        )
        .await;
        let wait = match ended {
            Ended::Shutdown => break,
            Ended::Lost { why, connected } => {
                if connected.is_some_and(|up| up >= STABLE) {
                    backoff.reset();
                }
                let wait = backoff.next(jitter());
                tracing::warn!(why, retry_ms = wait.as_millis() as u64, "connection lost");
                notify::status(&format!(
                    "Disconnected, retrying in {}s: {why}",
                    wait.as_secs()
                ));
                wait
            }
            Ended::Refused { why } => {
                let wait = backoff.refused(jitter());
                tracing::error!(
                    why,
                    retry_ms = wait.as_millis() as u64,
                    "the server refused the Agent"
                );
                notify::status(&format!(
                    "Refused by the server, retrying in {}s: {why}",
                    wait.as_secs()
                ));
                wait
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stopping.wait_for(|stopping| *stopping) => break,
        }
    }
    tracing::info!("stopped");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
