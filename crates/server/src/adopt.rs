//! `discurator-server adopt-copy`: make a copy of another instance's
//! database safe to run as this one.
//!
//! A test instance is refreshed from a `pg_dump` of production's database,
//! restored into its own. Run as it is, that copy would be production's in
//! every way that matters: its Users wouldn't sign in (they are keyed by
//! `(issuer, subject)`, and this instance has its own OIDC application, so
//! its own issuer), while production's sessions, personal API tokens and
//! Agent tokens would all work against it, its jobs and Rip sessions would
//! belong to production's Agents, and a Collection linked again with the
//! real token would push this instance's test edits to the real Discogs
//! collection.
//!
//! So, run once after the restore and before the server starts, this
//! command:
//!
//! - moves the Users who signed in through `--from-issuer` to this
//!   instance's `oidc_issuer`, keeping their subject. Authentik's default
//!   subject mode (`hashed_user_id`) hashes the user's id with the
//!   installation's id, not the application's, so one person has the same
//!   subject in both applications. Users of any other issuer are left as
//!   they are;
//! - ends every session (and sign-in in progress) and revokes every
//!   personal API token;
//! - disables every Agent and replaces its token, so that an Administrator
//!   registers this instance's own Agents, or makes new tokens for the
//!   copied ones and enables them;
//! - drops the Discogs links' sealed tokens (which don't open under this
//!   instance's secret key anyway), keeping their username, folders, fields
//!   and import filter: a Collection is linked again before it can use
//!   Discogs. Users' Discogs connections (#86) go too, so the links made
//!   through them are linked again as well. Pushes that were waiting fail,
//!   since the other instance makes them itself;
//! - ends the work in flight, as a restart without the Agents would:
//!   running jobs end ([`jobs::interrupt`]), jobs that hadn't started are
//!   cancelled, and every Rip session ends, failed if it was ripping.
//!
//! It refuses, changing nothing, when the database looks like this
//! instance's own: when no User signed in through `--from-issuer`, or one
//! already signs in through this instance's issuer, or the two are the
//! same. So run by mistake against production, with production's own
//! configuration, it does nothing.
//!
//! The jobs are ended first, each in a transaction of its own as the server
//! ends them; then everything else is done in one transaction. Should that
//! fail, running the command again carries on.
//!
//! It doesn't turn pushing to Discogs off: that is the instance's
//! `discogs_push` setting, which it warns about when it is on.

use std::{collections::BTreeMap, io::Write};

use anyhow::Context;
use sqlx::{PgConnection, PgPool};

use crate::{agents, config::Config, db, jobs, stopped::StoppedBy};

/// `discurator-server adopt-copy`
#[derive(Debug, clap::Args)]
pub struct Args {
    /// The issuer the copied database's Users signed in through: the other
    /// instance's `DISCURATOR_OIDC_ISSUER`, exactly as it set it.
    #[arg(long, value_name = "ISSUER")]
    pub from_issuer: String,
}

/// Why the command changed nothing.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error(
        "--from-issuer is this instance's own issuer ({0}): give the issuer of the instance the \
         database was copied from"
    )]
    SameIssuer(String),
    #[error(
        "{users} User{s} already sign{v} in through this instance's issuer ({issuer}): this looks \
         like this instance's own database, not a copy of another's",
        s = plural(*users),
        v = if *users == 1 { "s" } else { "" },
    )]
    OwnDatabase { issuer: String, users: i64 },
    #[error(
        "no User signed in through {from}: is it the issuer of the instance the database was \
         copied from? The database's Users signed in through: {}",
        describe_issuers(issuers)
    )]
    NothingToAdopt {
        from: String,
        /// Every issuer the database's Users have, with how many have it.
        issuers: BTreeMap<String, i64>,
    },
}

fn plural(n: i64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn describe_issuers(issuers: &BTreeMap<String, i64>) -> String {
    if issuers.is_empty() {
        return "none (there are no Users)".to_owned();
    }
    issuers
        .iter()
        .map(|(issuer, users)| format!("{issuer} ({users})"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the command changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Adopted {
    /// Users moved to this instance's issuer.
    pub users: u64,
    /// Users of other issuers, left as they were.
    pub other_users: u64,
    pub sessions: u64,
    pub personal_tokens: u64,
    /// Agents disabled, with their tokens replaced.
    pub agents: u64,
    /// Discogs links whose tokens were dropped.
    pub discogs_links: u64,
    /// Users' Discogs connections forgotten, with their requests in flight.
    pub discogs_connections: u64,
    /// Discogs pushes that were waiting or running, now failed.
    pub discogs_pushes: u64,
    /// Running jobs ended.
    pub jobs_ended: u64,
    /// Planned and queued jobs stopped.
    pub jobs_cancelled: u64,
    /// Rip sessions ended, of which `rip_sessions_ripping` were ripping.
    pub rip_sessions: u64,
    pub rip_sessions_ripping: u64,
}

/// Why a running job ended, in its log: "failed: {WHY} during operation 2
/// of 5: …".
pub const WHY: &str = "the database was copied to this server";

/// Why a Discogs push failed.
pub const PUSH_ERROR: &str =
    "the database was copied from another server, which makes its pushes itself";

/// Why a Rip session ended.
pub const RIP_SESSION_MESSAGE: &str =
    "The database was copied from another server, whose Agent had this disc.";

/// Connect to the database `config` names, apply pending migrations, adopt
/// it, and say what changed on `out`.
pub async fn run(config: &Config, args: &Args, out: &mut impl Write) -> anyhow::Result<()> {
    let issuer = config.oidc_issuer.as_deref().context(
        "DISCURATOR_OIDC_ISSUER isn't set: adopt-copy moves the Users to this instance's issuer, \
         so run it with this instance's configuration",
    )?;
    let db = db::connect(&config.database_url)
        .await
        .context("connecting to the database")?;
    db::MIGRATOR
        .run(&db)
        .await
        .context("applying database migrations")?;
    let adopted = adopt(&db, &args.from_issuer, issuer).await?;
    report(out, &adopted, &args.from_issuer, issuer)?;
    if config.discogs_push {
        writeln!(
            out,
            "\nWarning: DISCURATOR_DISCOGS_PUSH is on. Once a Collection is linked to Discogs \
             again, this server pushes its edits to that account. Set it to false on a copy."
        )?;
    }
    Ok(())
}

/// Adopt the database `db`, whose Users signed in through `from`, as this
/// instance's, whose issuer is `to`. A [`Refused`] (in the error) changed
/// nothing.
pub async fn adopt(db: &PgPool, from: &str, to: &str) -> anyhow::Result<Adopted> {
    check(&mut *db.acquire().await?, from, to).await?;
    let mut adopted = Adopted::default();

    // As the server ends them, a transaction each: the work in flight.
    let running = sqlx::query_scalar!("SELECT id FROM jobs WHERE state = 'running' ORDER BY id")
        .fetch_all(db)
        .await?;
    adopted.jobs_ended = jobs::interrupt(db, &running, WHY)
        .await
        .context("ending the running jobs")?
        .len() as u64;
    let waiting =
        sqlx::query_scalar!("SELECT id FROM jobs WHERE state IN ('planned', 'queued') ORDER BY id")
            .fetch_all(db)
            .await?;
    for id in waiting {
        match jobs::cancel(db, id, StoppedBy::Server).await {
            Ok(jobs::Cancelling::Cancelled(_)) => adopted.jobs_cancelled += 1,
            Ok(jobs::Cancelling::Requested(_)) => {}
            Err(error) => return Err(error).with_context(|| format!("stopping job {id}")),
        }
    }

    let mut tx = db.begin().await?;
    check(&mut tx, from, to).await?;
    adopted.users = sqlx::query!("UPDATE users SET issuer = $2 WHERE issuer = $1", from, to)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    adopted.other_users = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM users WHERE issuer <> $1"#,
        to
    )
    .fetch_one(&mut *tx)
    .await? as u64;
    adopted.sessions = sqlx::query!("DELETE FROM sessions")
        .execute(&mut *tx)
        .await?
        .rows_affected();
    sqlx::query!("DELETE FROM oidc_sign_ins")
        .execute(&mut *tx)
        .await?;
    adopted.personal_tokens = sqlx::query!("DELETE FROM personal_tokens")
        .execute(&mut *tx)
        .await?
        .rows_affected();

    // A new random hash each, whose token nobody is ever shown.
    let agent_ids = sqlx::query_scalar!("SELECT id FROM agents ORDER BY id FOR UPDATE")
        .fetch_all(&mut *tx)
        .await?;
    for id in &agent_ids {
        let issued = agents::TOKEN.generate();
        sqlx::query!(
            "UPDATE agents SET enabled = false, token_hash = $2, token_created_at = now()
             WHERE id = $1",
            id,
            issued.hash.as_bytes(),
        )
        .execute(&mut *tx)
        .await?;
    }
    adopted.agents = agent_ids.len() as u64;

    // An empty token never opens (`discogs::accounts`), so the link is kept
    // for its username, folders, fields and filter until it is relinked.
    adopted.discogs_links =
        sqlx::query!("UPDATE discogs_accounts SET token = ''::bytea WHERE token <> ''::bytea")
            .execute(&mut *tx)
            .await?
            .rows_affected();
    // Their tokens are the other instance's Users' to Discogs, sealed with
    // its key. The links through them are left to be linked again.
    adopted.discogs_connections = sqlx::query!("DELETE FROM discogs_connections")
        .execute(&mut *tx)
        .await?
        .rows_affected();
    sqlx::query!("DELETE FROM discogs_oauth_requests")
        .execute(&mut *tx)
        .await?;
    adopted.discogs_pushes = sqlx::query!(
        r#"
        UPDATE discogs_pushes
        SET state = 'failed', error = $1, again = false, adding_since = NULL,
            updated_at = now(), finished_at = now()
        WHERE state IN ('pending', 'running')
        "#,
        PUSH_ERROR,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    let ended = crate::rip_sessions::end_every(&mut tx, RIP_SESSION_MESSAGE).await?;
    adopted.rip_sessions = ended.ended;
    adopted.rip_sessions_ripping = ended.ripping;
    tx.commit().await?;
    tracing::info!(
        from,
        to,
        ?adopted,
        "adopted a copy of another server's database"
    );
    Ok(adopted)
}

/// [`Refused`] when the database doesn't look like a copy whose Users
/// signed in through `from`.
async fn check(conn: &mut PgConnection, from: &str, to: &str) -> anyhow::Result<()> {
    if from == to {
        return Err(Refused::SameIssuer(to.to_owned()).into());
    }
    let issuers: BTreeMap<String, i64> =
        sqlx::query!(r#"SELECT issuer AS "issuer!", count(*) AS "users!" FROM users WHERE issuer IS NOT NULL GROUP BY issuer"#)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|row| (row.issuer, row.users))
            .collect();
    if let Some(&users) = issuers.get(to) {
        return Err(Refused::OwnDatabase {
            issuer: to.to_owned(),
            users,
        }
        .into());
    }
    if !issuers.contains_key(from) {
        return Err(Refused::NothingToAdopt {
            from: from.to_owned(),
            issuers,
        }
        .into());
    }
    Ok(())
}

/// What changed, a count a line, then what is left to do.
fn report(out: &mut impl Write, adopted: &Adopted, from: &str, to: &str) -> std::io::Result<()> {
    writeln!(out, "Adopted a copy of the database of {from}:")?;
    let lines: [(&str, u64); 12] = [
        ("Users moved to this server's issuer", adopted.users),
        ("Users of other issuers, unchanged", adopted.other_users),
        ("Sessions ended", adopted.sessions),
        ("API tokens revoked", adopted.personal_tokens),
        ("Agents disabled, with new tokens", adopted.agents),
        (
            "Discogs links whose token was dropped",
            adopted.discogs_links,
        ),
        ("Discogs connections forgotten", adopted.discogs_connections),
        ("Discogs pushes failed", adopted.discogs_pushes),
        ("Running Jobs ended", adopted.jobs_ended),
        ("Jobs stopped before they started", adopted.jobs_cancelled),
        ("Rip sessions ended", adopted.rip_sessions),
        ("  of which ripping", adopted.rip_sessions_ripping),
    ];
    let width = lines
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0);
    for (label, count) in lines {
        writeln!(out, "  {label:<width$}  {count}")?;
    }
    writeln!(
        out,
        "\nUsers now sign in through {to}. Next: sign in, register this server's Agents (or make \
         new tokens for the copied ones and enable them), and link Collections to Discogs again \
         to use it."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_lines_up() {
        let mut out = Vec::new();
        let adopted = Adopted {
            users: 3,
            sessions: 12,
            rip_sessions: 1,
            rip_sessions_ripping: 1,
            ..Adopted::default()
        };
        report(
            &mut out,
            &adopted,
            "https://prod.example/",
            "https://dev.example/",
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("Adopted a copy of the database of https://prod.example/:\n"));
        assert!(
            out.contains("\n  Users moved to this server's issuer    3\n"),
            "{out}"
        );
        assert!(
            out.contains("\n  Sessions ended                         12\n"),
            "{out}"
        );
        assert!(
            out.contains("\n    of which ripping                     1\n"),
            "{out}"
        );
    }

    #[test]
    fn a_refusal_names_the_issuers_there_are() {
        let refused = Refused::NothingToAdopt {
            from: "https://typo.example/".to_owned(),
            issuers: BTreeMap::from([("https://prod.example/".to_owned(), 3)]),
        };
        assert_eq!(
            refused.to_string(),
            "no User signed in through https://typo.example/: is it the issuer of the instance \
             the database was copied from? The database's Users signed in through: \
             https://prod.example/ (3)"
        );
    }
}
