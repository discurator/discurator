//! The server's admin commands (`discurator-server users …`, `tokens …` and
//! `settings …`): the way back in when nobody else can let someone in (ADR
//! 0023), and a way to set the server up without the web app.
//!
//! They work on the database directly, so the server needn't be running: a
//! User with no Administrator left, or one whose token leaked, is fixed from a
//! shell on the server's machine (`docker exec` into its container). They
//! read the same configuration as `serve`, of which only the database URL
//! matters, and apply pending migrations first, as `serve` does.
//!
//! A User is named by their id, their username or their email address (see
//! [`users::find`]). Users exist once they have been added (`users add`), to
//! sign in with a password, or have signed in through the identity provider.

use std::io::Write;

use anyhow::Context;
use chrono::{DateTime, Utc};
use clap::{ArgGroup, Subcommand};
use sqlx::PgPool;

use crate::{
    auth::two_factor,
    config::Config,
    db,
    managed_users::{self, UserUpdate},
    personal_tokens, settings, users,
};

/// `discurator-server users …`
#[derive(Debug, Subcommand)]
pub enum UsersCommand {
    /// List every User: id, name, username, email address, how they can
    /// sign in (a password, with two-factor or without, the identity provider,
    /// or both), whether they are an Administrator and what made them one (the
    /// command line, the provider's admin group, or both), when they last
    /// signed in, and when they were disabled, if they are.
    List,
    /// Add a User who signs in with a password. Prints a Temporary password,
    /// once: pass it on, and they choose their own when they sign in with it,
    /// within 7 days.
    Add {
        /// What they sign in with: letters, digits, ".", "_" and "-".
        username: String,
        /// Their name, as others see it. Their username, if left out.
        #[arg(long)]
        name: Option<String>,
        /// Their email address.
        #[arg(long)]
        email: Option<String>,
        /// Make them an Administrator.
        #[arg(long)]
        admin: bool,
    },
    /// Give a User a new Temporary password, for one who forgot theirs, and
    /// print it, once. Their old password stops working and their sessions
    /// end; their tokens keep working. For someone who only signs in through
    /// the identity provider, give `--username` too: they can then sign in
    /// either way.
    ResetPassword {
        /// The User's id, username or email address.
        user: String,
        /// The username to give someone who has none yet.
        #[arg(long)]
        username: Option<String>,
    },
    /// Turn a User's two-factor off, for one who lost their phone: they sign
    /// in with only their password again. Their password and sessions stay.
    ResetTwoFactor {
        /// The User's id, username or email address.
        user: String,
    },
    /// Make a User an admin. The provider's admin group never undoes this.
    Promote {
        /// The User's id, username or email address.
        user: String,
    },
    /// Undo `promote`. A User the provider's admin group made an admin
    /// stays one until they sign in without it.
    Demote {
        /// The User's id, username or email address.
        user: String,
    },
    /// Stop a User from signing in, either way, and refuse their tokens,
    /// until `enable`. Their sessions end; everything they own stays, and
    /// their schedules go on. A running server closes what they have open
    /// within a minute.
    Disable {
        /// The User's id, username or email address.
        user: String,
    },
    /// Undo `disable`: they can sign in again, and their tokens work again.
    Enable {
        /// The User's id, username or email address.
        user: String,
    },
    /// Delete a User, one added by mistake: `disable` keeps what someone
    /// owns. Refused while they own Collections. The edit history keeps
    /// their name.
    Delete {
        /// The User's id, username or email address.
        user: String,
    },
}

/// `discurator-server tokens …`
#[derive(Debug, Subcommand)]
pub enum TokensCommand {
    /// Make a User a personal API token and print it, once, as the web app
    /// shows it: for an agent testing a local build or the dev instance.
    /// It is for the REST API unless `--no-api`, for the MCP server with
    /// `--mcp`, and Read-only with `--read-only`.
    Create {
        /// Whose it is: their id, username or email address.
        #[arg(long)]
        user: String,
        /// What it is for. Unique among the User's tokens, ignoring case.
        #[arg(long)]
        name: String,
        /// Let it use the MCP server (`/api/mcp`).
        #[arg(long)]
        mcp: bool,
        /// Keep it off the REST API; it then needs `--mcp`.
        #[arg(long)]
        no_api: bool,
        /// Let it only read.
        #[arg(long)]
        read_only: bool,
    },
    /// List personal API tokens (never the tokens themselves, which the
    /// server doesn't keep).
    List {
        /// Only this User's: their id, username or email address.
        #[arg(long)]
        user: Option<String>,
    },
    /// Revoke one personal API token, or every one a User has. It stops
    /// working at once.
    #[command(group(ArgGroup::new("which").required(true).args(["id", "user"])))]
    Revoke {
        /// The token's id, from `tokens list`.
        id: Option<i64>,
        /// Revoke every token this User has: their id, username or email
        /// address.
        #[arg(long)]
        user: Option<String>,
    },
}

/// `discurator-server settings …`
#[derive(Debug, Subcommand)]
pub enum SettingsCommand {
    /// Show the server's settings.
    Show,
    /// Turn the MCP server (`/api/mcp`) on or off, or its raw API tool.
    Mcp {
        #[command(subcommand)]
        command: McpSetting,
    },
}

/// `discurator-server settings mcp …`
#[derive(Debug, Subcommand)]
pub enum McpSetting {
    /// Let the MCP server answer.
    On,
    /// Turn the MCP server off: it refuses every request until it is on.
    Off,
    /// Offer `api_request`, which makes any REST call, to tokens with both
    /// the API and MCP scopes (`on`), or stop offering it (`off`). For
    /// testing.
    RawApi {
        #[arg(value_enum)]
        state: Switch,
    },
}

/// On or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

/// An admin command.
#[derive(Debug)]
pub enum Command {
    Users(UsersCommand),
    Tokens(TokensCommand),
    Settings(SettingsCommand),
}

/// Connect to the database `config` names, apply pending migrations, and
/// run `command`, writing what it did to `out`.
pub async fn run(config: &Config, command: Command, out: &mut impl Write) -> anyhow::Result<()> {
    let db = db::connect(&config.database_url)
        .await
        .context("connecting to the database")?;
    db::MIGRATOR
        .run(&db)
        .await
        .context("applying database migrations")?;
    let gives_password = matches!(
        command,
        Command::Users(UsersCommand::Add { .. } | UsersCommand::ResetPassword { .. })
    );
    execute(&db, command, out).await?;
    if gives_password && !config.has_passwords() {
        writeln!(
            out,
            "Password sign-in is off on this server, so it can't be used yet: set \
             DISCURATOR_PASSWORD_SIGN_IN=true and restart the server."
        )?;
    }
    Ok(())
}

/// Run `command` against `db`, writing what it did to `out`.
pub async fn execute(db: &PgPool, command: Command, out: &mut impl Write) -> anyhow::Result<()> {
    match command {
        Command::Users(UsersCommand::List) => {
            let rows = users::accounts(db)
                .await?
                .into_iter()
                .map(|account| {
                    let sign_in = sign_in_ways(&account, Utc::now());
                    let admin = admin_sources(&account).to_owned();
                    vec![
                        account.id.to_string(),
                        account.name,
                        account.username.unwrap_or_default(),
                        account.email.unwrap_or_default(),
                        sign_in,
                        admin,
                        account.last_sign_in_at.map_or("never".to_owned(), time),
                        account.disabled_at.map(time).unwrap_or_default(),
                    ]
                })
                .collect();
            table(
                out,
                &[
                    "ID",
                    "NAME",
                    "USERNAME",
                    "EMAIL",
                    "SIGN-IN",
                    "ADMIN",
                    "LAST SIGN-IN",
                    "DISABLED",
                ],
                rows,
            )?;
        }
        Command::Users(UsersCommand::Add {
            username,
            name,
            email,
            admin,
        }) => {
            let name = name.unwrap_or_else(|| username.clone());
            let new = users::NewUser::check(&username, &name, email.as_deref())?;
            let (id, temporary) = users::add(db, &new, admin).await?;
            tracing::info!(user = id, admin, "added a User from the command line");
            writeln!(
                out,
                "Added {} (#{id}){}.",
                name.trim(),
                if admin { ", an Administrator" } else { "" }
            )?;
            show_temporary(username.trim(), &temporary, out)?;
        }
        Command::Users(UsersCommand::ResetPassword { user, username }) => {
            let account = users::find(db, &user).await?;
            if account.username.is_none() && username.is_none() {
                anyhow::bail!(
                    "{} (#{}) has no username yet: give them one with --username",
                    account.name,
                    account.id
                );
            }
            let (username, temporary) =
                users::reset_password(db, account.id, username.as_deref()).await?;
            tracing::info!(
                user = account.id,
                "gave a User a Temporary password from the command line"
            );
            writeln!(
                out,
                "{} (#{}) has a new password{}.",
                account.name,
                account.id,
                if account.username.is_some() {
                    ", and their sessions have ended"
                } else {
                    ""
                }
            )?;
            show_temporary(&username, &temporary, out)?;
            if account.disabled_at.is_some() {
                writeln!(
                    out,
                    "They are disabled, so it only works once you enable them: `users enable`."
                )?;
            }
        }
        Command::Users(UsersCommand::ResetTwoFactor { user }) => {
            let account = users::find(db, &user).await?;
            let who = format!("{} (#{})", account.name, account.id);
            if !two_factor::reset(db, account.id).await? {
                writeln!(out, "{who} didn't have two-factor on.")?;
                return Ok(());
            }
            tracing::info!(
                user = account.id,
                "reset a User's two-factor from the command line"
            );
            writeln!(
                out,
                "{who} has two-factor off: they sign in with only their password, and can set it \
                 up again."
            )?;
        }
        Command::Users(UsersCommand::Disable { user }) => {
            set_disabled(db, &user, true, out).await?;
        }
        Command::Users(UsersCommand::Enable { user }) => {
            set_disabled(db, &user, false, out).await?;
        }
        Command::Users(UsersCommand::Delete { user }) => {
            let account = users::find(db, &user).await?;
            managed_users::delete(db, None, account.id).await?;
            tracing::info!(user = account.id, "deleted a User from the command line");
            writeln!(out, "Deleted {} (#{}).", account.name, account.id)?;
        }
        Command::Users(UsersCommand::Promote { user }) => set_admin(db, &user, true, out).await?,
        Command::Users(UsersCommand::Demote { user }) => set_admin(db, &user, false, out).await?,
        Command::Tokens(TokensCommand::Create {
            user,
            name,
            mcp,
            no_api,
            read_only,
        }) => {
            let account = users::find(db, &user).await?;
            let scopes = personal_tokens::Scopes {
                api: !no_api,
                mcp,
                read_only,
            };
            let (created, token) = personal_tokens::create(db, account.id, &name, scopes).await?;
            tracing::info!(
                user = account.id,
                personal_token = created.id,
                scopes = scopes.describe(),
                "created a personal API token from the command line"
            );
            writeln!(
                out,
                "Made token {} (\"{}\", {}) for {} (#{}). It is shown only this once:\n\n{}\n",
                created.id,
                created.name,
                scopes.describe(),
                account.name,
                account.id,
                token.into_string(),
            )?;
        }
        Command::Tokens(TokensCommand::List { user }) => {
            let user_id = match user {
                Some(user) => Some(users::find(db, &user).await?.id),
                None => None,
            };
            let rows = personal_tokens::list_all(db, user_id)
                .await?
                .into_iter()
                .map(|owned| {
                    vec![
                        owned.token.id.to_string(),
                        format!("{} (#{})", owned.user_name, owned.user_id),
                        owned.token.name.clone(),
                        owned.token.scopes().describe(),
                        time(owned.token.created_at),
                        owned.token.last_used_at.map(time).unwrap_or_default(),
                    ]
                })
                .collect();
            table(
                out,
                &["ID", "USER", "NAME", "SCOPES", "CREATED", "LAST USED"],
                rows,
            )?;
        }
        Command::Tokens(TokensCommand::Revoke { id: Some(id), .. }) => {
            let owned = personal_tokens::revoke_any(db, id)
                .await?
                .with_context(|| format!("there is no API token {id}"))?;
            tracing::info!(
                user = owned.user_id,
                personal_token = id,
                "revoked a personal API token from the command line"
            );
            writeln!(
                out,
                "Revoked token {id} (\"{}\") of {} (#{}).",
                owned.token.name, owned.user_name, owned.user_id
            )?;
        }
        Command::Tokens(TokensCommand::Revoke {
            user: Some(user), ..
        }) => {
            let account = users::find(db, &user).await?;
            let revoked = personal_tokens::revoke_all(db, account.id).await?;
            tracing::info!(
                user = account.id,
                personal_tokens = revoked,
                "revoked a User's personal API tokens from the command line"
            );
            writeln!(
                out,
                "Revoked {revoked} token{} of {} (#{}).",
                if revoked == 1 { "" } else { "s" },
                account.name,
                account.id
            )?;
        }
        Command::Tokens(TokensCommand::Revoke {
            id: None,
            user: None,
        }) => unreachable!("clap requires an id or --user"),
        Command::Settings(SettingsCommand::Show) => {
            show_settings(&settings::get(db).await?, out)?;
        }
        Command::Settings(SettingsCommand::Mcp { command }) => {
            let mut new = settings::get(db).await?;
            match command {
                McpSetting::On => new.mcp_enabled = true,
                McpSetting::Off => new.mcp_enabled = false,
                McpSetting::RawApi { state } => new.mcp_raw_api = state == Switch::On,
            }
            let before = settings::put(db, new).await?;
            if before == new {
                writeln!(out, "Nothing changed.")?;
            } else {
                tracing::info!(
                    mcp_enabled = new.mcp_enabled,
                    mcp_raw_api = new.mcp_raw_api,
                    "changed the server's settings from the command line"
                );
            }
            show_settings(&new, out)?;
        }
    }
    Ok(())
}

/// The settings, one a line.
fn show_settings(settings: &settings::ServerSettings, out: &mut impl Write) -> std::io::Result<()> {
    let on = |on: bool| if on { "on" } else { "off" };
    writeln!(out, "MCP server:  {}", on(settings.mcp_enabled))?;
    writeln!(out, "MCP raw API: {}", on(settings.mcp_raw_api))
}

/// A Temporary password, the one time it is shown.
fn show_temporary(
    username: &str,
    temporary: &crate::token::Plaintext,
    out: &mut impl Write,
) -> std::io::Result<()> {
    writeln!(
        out,
        "Their Temporary password is shown only this once. It works for 7 days, to choose a \
         password of their own:\n\n  Username: {username}\n  Password: {}\n",
        temporary.expose(),
    )
}

/// How `account` can sign in, as `users list` shows it.
fn sign_in_ways(account: &users::Account, now: DateTime<Utc>) -> String {
    let password = account
        .username
        .as_ref()
        .map(|_| match account.password_expires_at {
            None => "password",
            Some(expires) if expires > now => "Temporary password",
            Some(_) => "expired Temporary password",
        });
    let password = password.map(|password| match account.two_factor {
        true => format!("{password} with two-factor"),
        false => password.to_owned(),
    });
    let provider = account
        .identity_provider
        .then(|| "identity provider".to_owned());
    [password, provider]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
}

/// What made `account` an Administrator, as `users list` shows it.
fn admin_sources(account: &users::Account) -> &'static str {
    match (account.admin_from_command_line, account.admin_from_group) {
        (true, true) => "command line, group",
        (true, false) => "command line",
        (false, true) => "group",
        (false, false) => "no",
    }
}

async fn set_disabled(
    db: &PgPool,
    user: &str,
    disabled: bool,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let account = users::find(db, user).await?;
    let who = format!("{} (#{})", account.name, account.id);
    if account.disabled_at.is_some() == disabled {
        let state = if disabled {
            "was already disabled"
        } else {
            "wasn't disabled"
        };
        writeln!(out, "{who} {state}.")?;
        return Ok(());
    }
    let update = UserUpdate {
        disabled: Some(disabled),
        ..UserUpdate::default()
    };
    managed_users::update(db, None, account.id, &update).await?;
    if disabled {
        tracing::info!(user = account.id, "disabled a User from the command line");
        writeln!(
            out,
            "{who} is disabled: they can't sign in, their sessions have ended and their tokens \
             are refused."
        )?;
    } else {
        tracing::info!(user = account.id, "enabled a User from the command line");
        writeln!(out, "{who} is enabled again.")?;
    }
    Ok(())
}

async fn set_admin(
    db: &PgPool,
    user: &str,
    is_admin: bool,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let account = users::find(db, user).await?;
    let before = users::set_admin(db, account.id, is_admin)
        .await?
        .with_context(|| format!("there is no User {}", account.id))?;
    let who = format!("{} (#{})", account.name, account.id);
    match (before.command_line, is_admin) {
        (false, true) => {
            tracing::info!(user = account.id, "made a User an Administrator");
            if before.group {
                writeln!(
                    out,
                    "{who} is now an Administrator from the command line too, so stays one without the \
                     provider's admin group."
                )?;
            } else {
                writeln!(out, "{who} is now an Administrator.")?;
            }
        }
        (true, false) => {
            tracing::info!(user = account.id, "made a User no longer an Administrator");
            if before.group {
                writeln!(
                    out,
                    "{who} is no longer an Administrator from the command line."
                )?;
            } else {
                writeln!(out, "{who} is no longer an Administrator.")?;
            }
        }
        (true, true) => writeln!(out, "{who} was already an Administrator.")?,
        (false, false) if before.group => {}
        (false, false) => writeln!(out, "{who} wasn't an Administrator.")?,
    }
    if !is_admin && before.group {
        writeln!(
            out,
            "{who} is still an Administrator through the provider's admin group, until they sign in \
             without it. Take them out of the group at the provider to end that."
        )?;
    }
    Ok(())
}

/// A time as the tables show it, to the minute.
fn time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// `rows` under `headers`, in columns padded to line up.
fn table(out: &mut impl Write, headers: &[&str], rows: Vec<Vec<String>>) -> std::io::Result<()> {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |out: &mut dyn Write, cells: &[&str]| -> std::io::Result<()> {
        let mut text = String::new();
        for (i, (cell, width)) in cells.iter().zip(&widths).enumerate() {
            if i + 1 == cells.len() {
                text.push_str(cell);
            } else {
                let pad = width - cell.chars().count();
                text.push_str(cell);
                text.extend(std::iter::repeat_n(' ', pad + 2));
            }
        }
        writeln!(out, "{}", text.trim_end())
    };
    line(out, headers)?;
    for row in &rows {
        let cells: Vec<&str> = row.iter().map(String::as_str).collect();
        line(out, &cells)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_line_up() {
        let mut out = Vec::new();
        table(
            &mut out,
            &["ID", "NAME", "EMAIL"],
            vec![
                vec!["1".to_owned(), "Kim Example".to_owned(), String::new()],
                vec![
                    "12".to_owned(),
                    "Al".to_owned(),
                    "al@example.test".to_owned(),
                ],
            ],
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "ID  NAME         EMAIL\n\
             1   Kim Example\n\
             12  Al           al@example.test\n"
        );
    }
}
