//! Each Collection's Discogs account: linking it, the token Discurator asks
//! Discogs with for it, and what Discurator keeps of the account (its
//! folders and its collection's fields).
//!
//! # Linking
//!
//! A Collection links to at most one Discogs account, and an account to at
//! most one Collection (`discogs_accounts_account`, on Discogs' id for it).
//! [`link`] is given the account's personal access token, or told to use
//! the signed-in User's Discogs connection (`connections.rs`, #86), asks
//! Discogs whose account it is (`/oauth/identity`), which also checks that
//! Discogs accepts it, fetches the account's folders and fields, and stores
//! it all. A link through a connection keeps no token of its own: it names
//! the User (`connection_user_id`), and [`token`] signs with their
//! connection, whoever asks. Its `token` column holds a sealed marker,
//! made anew each time it is linked, so a refresh still tells a relink.
//! Linking again (with the same token or another account's) replaces the
//! link. The token is sealed with the server's [`SecretKey`] for the
//! Collection, never stored, logged or returned in the clear: the API only
//! says whose it is ("linked as <username>") and when Discogs last accepted
//! it. Without a key, linking is refused.
//!
//! # Which token
//!
//! Requests made for a Collection (#41's pushes, #42's pulls, #43's import)
//! use its own token: [`token`]. Requests that aren't tied to one
//! (searching, looking up a release, creating a Release from one) use
//! [`token_for`] the signed-in User: the Collection they name, or else the
//! User's own linked Collection (the first they linked), or else any linked
//! Collection they may see. The client spaces out each token's requests on
//! its own, so Collections don't wait for each other.
//!
//! # Folders and fields
//!
//! Kept in `discogs_folders` and `discogs_fields`, replaced whole on each
//! refresh: when linking, on demand ([`refresh`]), and when they are read
//! more than [`STALE_AFTER`] after the last refresh. A refresh that fails
//! then serves what is kept, with `refreshed_at` saying how old it is.
//! Folder counts drift between refreshes; the folders themselves and the
//! fields change rarely.
//!
//! [`Field::role`] says which field holds what Discurator keeps of a Copy,
//! by the field's name (Discogs' own three, Media Condition, Sleeve
//! Condition and Notes, and the Sleeve Type an account may add), and each
//! dropdown option's [`FieldOption::grade`] the condition it stands for, as
//! far as its text says ("Very Good Plus (VG+)"). What a condition option
//! means, its text or the User's mapping of an account's own options, is
//! [`conditions`]'s.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::{Error, Token, conditions, connections, model};
use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections::{self, UserSummary},
    condition::SleeveCondition,
    config::Secret,
    error::ApiError,
    events::LiveEvent,
    history,
    secret_key::{OpenError, SecretKey},
};

/// How long folders and fields are served from what is kept before reading
/// them refreshes them first.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest token accepted, in bytes. Discogs' are 40 characters.
const TOKEN_MAX_LEN: usize = 200;

/// The Discogs account a Collection is linked to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsAccount)]
pub struct Account {
    /// The account's Discogs username: the Collection is "linked as" it.
    #[schema(example = "example-user")]
    pub username: String,
    /// Discogs' id for the account.
    #[schema(example = 1234567)]
    pub discogs_user_id: i64,
    pub linked_at: DateTime<Utc>,
    /// When Discogs last accepted the token: when it was linked or last
    /// refreshed.
    pub verified_at: DateTime<Utc>,
    /// When its folders and fields were last fetched.
    pub refreshed_at: Option<DateTime<Utc>>,
    /// How Discurator asks Discogs for it: with a personal access token, or
    /// through a User's Discogs connection (`connection_user`).
    pub via: LinkVia,
    /// The User whose Discogs connection it uses; `null` for a token, or
    /// when they disconnected it.
    pub connection_user: Option<UserSummary>,
}

/// How a Collection's link asks Discogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsLinkVia)]
pub enum LinkVia {
    /// A personal access token, kept with the link.
    Token,
    /// A User's Discogs connection (OAuth).
    Connection,
    /// The User's connection it was linked through is gone: link it again.
    ConnectionGone,
}

/// Whether a Collection is linked to a Discogs account, and to which.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsLink)]
pub struct Link {
    /// The account, or `null` when the Collection isn't linked.
    pub account: Option<Account>,
    /// Whether the server has a secret key, without which no Collection can
    /// be linked and linked ones can't use their tokens.
    pub secret_key: bool,
}

/// What to link a Collection with: a personal access token, or the
/// signed-in User's Discogs connection. One of the two.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsLinkInput)]
pub struct LinkInput {
    /// The account's personal access token (discogs.com → Settings →
    /// Developers). Write-only: it is kept sealed and never returned.
    #[schema(value_type = Option<String>, example = "your-personal-access-token")]
    #[serde(default)]
    pub token: Option<Secret>,
    /// `true` links it through the signed-in User's Discogs connection
    /// (`/api/me/discogs`) instead of a token.
    #[serde(default)]
    pub connection: bool,
}

/// A folder of a Discogs account's collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsFolder)]
pub struct Folder {
    /// Discogs' id for it, what a Copy's `discogs_folder_id` holds. 0 is
    /// "All", which every item is in, and 1 "Uncategorized", on every
    /// account.
    #[schema(example = 1)]
    pub id: i64,
    #[schema(example = "Uncategorized")]
    pub name: String,
    /// How many collection items it held when it was fetched.
    pub count: i64,
}

/// The folders of a Collection's Discogs account.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsFolderList)]
pub struct FolderList {
    /// In Discogs' order.
    pub folders: Vec<Folder>,
    /// When they were fetched.
    pub refreshed_at: Option<DateTime<Utc>>,
}

/// What a Discogs collection field holds of a Copy, judged by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsFieldRole)]
pub enum FieldRole {
    /// "Media Condition": the Copy's media condition (its worst Disc's,
    /// or not graded while any Disc isn't).
    MediaCondition,
    /// "Sleeve Condition".
    SleeveCondition,
    /// "Sleeve Type", a field the account added.
    SleeveType,
    /// "Notes".
    Notes,
}

impl FieldRole {
    /// The role of a field called `name`, ignoring case and surrounding
    /// space.
    pub fn of(name: &str) -> Option<Self> {
        let name = name.trim();
        [
            ("Media Condition", Self::MediaCondition),
            ("Sleeve Condition", Self::SleeveCondition),
            ("Sleeve Type", Self::SleeveType),
            ("Notes", Self::Notes),
        ]
        .into_iter()
        .find(|(known, _)| name.eq_ignore_ascii_case(known))
        .map(|(_, role)| role)
    }
}

/// One option of a dropdown field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsFieldOption)]
pub struct FieldOption {
    /// As Discogs has it, what is sent to set it.
    #[schema(example = "Very Good Plus (VG+)")]
    pub value: String,
    /// The condition it stands for, when its text names one: the
    /// abbreviation in its last parentheses ("Near Mint (NM or M-)" is
    /// `NM`), or `Generic` or `No Cover`. `null` for anything else, such as
    /// "Not Graded" or an account's own options.
    pub grade: Option<SleeveCondition>,
    /// On Media Condition and Sleeve Condition, what Discurator reads the
    /// option as: from its text (`grade`, or "Not Graded"), or from the
    /// User's mapping (`GET …/discogs/condition-mapping`). `null` for an
    /// option of the account's own that isn't mapped yet, which the import
    /// leaves empty and reports, and on other fields.
    pub condition: Option<conditions::OptionCondition>,
    /// On Media Condition and Sleeve Condition, whether this is the option
    /// a Copy with its `condition`'s grade is pushed to Discogs as: the
    /// only one meaning it, or the one the User picked among several.
    pub pushed: bool,
}

impl FieldOption {
    /// An option as its text alone says, before `conditions::resolve`
    /// fills in `condition` and `pushed`.
    pub fn new(value: String) -> Self {
        let grade = grade(&value);
        Self {
            value,
            grade,
            condition: None,
            pushed: false,
        }
    }
}

/// The condition an option's text stands for.
pub fn grade(option: &str) -> Option<SleeveCondition> {
    let option = option.trim();
    if option.eq_ignore_ascii_case("Generic") {
        return Some(SleeveCondition::Generic);
    }
    if option.eq_ignore_ascii_case("No Cover") {
        return Some(SleeveCondition::NoCover);
    }
    let inner = option.strip_suffix(')')?;
    let inner = &inner[inner.rfind('(')? + 1..];
    let abbreviation = inner.split(" or ").next()?.trim();
    Some(match abbreviation {
        "M" => SleeveCondition::Mint,
        "NM" => SleeveCondition::NearMint,
        "VG+" => SleeveCondition::VeryGoodPlus,
        "VG" => SleeveCondition::VeryGood,
        "G+" => SleeveCondition::GoodPlus,
        "G" => SleeveCondition::Good,
        "F" => SleeveCondition::Fair,
        "P" => SleeveCondition::Poor,
        _ => return None,
    })
}

/// A field of a Discogs account's collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsField)]
pub struct Field {
    /// Discogs' id for it, what a collection item's value for it is set by.
    /// Media Condition is 1, Sleeve Condition 2 and Notes 3 on every
    /// account; fields the account added have their own.
    #[schema(example = 1)]
    pub id: i64,
    #[schema(example = "Media Condition")]
    pub name: String,
    /// `dropdown` or `textarea`, as Discogs calls them.
    #[schema(example = "dropdown")]
    pub kind: String,
    /// Its place among the fields, from 1.
    pub position: i64,
    /// Whether others see its values on Discogs.
    pub public: bool,
    /// What it holds of a Copy, by its name; `null` for a field Discurator
    /// doesn't fill.
    pub role: Option<FieldRole>,
    /// A dropdown's options, in order; empty for a textarea.
    pub options: Vec<FieldOption>,
    /// A textarea's height in lines.
    pub lines: Option<i64>,
}

/// The fields of a Collection's Discogs account.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsFieldList)]
pub struct FieldList {
    /// In Discogs' order.
    pub fields: Vec<Field>,
    /// When they were fetched.
    pub refreshed_at: Option<DateTime<Utc>>,
}

// --- Reading ---

/// Check `user` may do `action` to the Collection `id`. `NotFound` when
/// there is no such Collection, or they may not see it.
async fn require(
    db: &mut PgConnection,
    user: &User,
    id: i64,
    action: Action,
) -> Result<(), ApiError> {
    let level = collections::access(db, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, action)
}

async fn account(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<Option<Account>> {
    let row = sqlx::query!(
        r#"
        SELECT a.username, a.discogs_user_id, a.linked_at, a.verified_at, a.refreshed_at,
               a.through_connection, u.id AS "user_id?", u.name AS "user_name?",
               u.username AS user_username
        FROM discogs_accounts a LEFT JOIN users u ON u.id = a.connection_user_id
        WHERE a.collection_id = $1
        "#,
        collection_id,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| {
        let connection_user = row
            .user_id
            .zip(row.user_name)
            .map(|(id, name)| UserSummary {
                id,
                name,
                username: row.user_username,
            });
        Account {
            username: row.username,
            discogs_user_id: row.discogs_user_id,
            linked_at: row.linked_at,
            verified_at: row.verified_at,
            refreshed_at: row.refreshed_at,
            via: match (row.through_connection, &connection_user) {
                (false, _) => LinkVia::Token,
                (true, Some(_)) => LinkVia::Connection,
                (true, None) => LinkVia::ConnectionGone,
            },
            connection_user,
        }
    }))
}

/// Whether the Collection `id` is linked, and to which account.
pub async fn get(state: &AppState, user: &User, id: i64) -> Result<Link, ApiError> {
    let mut conn = state.db.acquire().await?;
    require(&mut conn, user, id, Action::View).await?;
    Ok(Link {
        account: account(&mut conn, id).await?,
        secret_key: state.secret_key.is_some(),
    })
}

fn not_linked() -> ApiError {
    ApiError::Conflict("the Collection isn't linked to a Discogs account".to_owned())
}

fn relinked() -> ApiError {
    ApiError::Conflict(
        "the Collection was linked to Discogs again while it was being refreshed".to_owned(),
    )
}

fn no_key() -> ApiError {
    ApiError::Conflict(
        "the server has no secret key (DISCURATOR_SECRET_KEY or DISCURATOR_SECRET_KEY_FILE, \
         or secret.key in the data directory), which Discogs tokens are kept sealed with"
            .to_owned(),
    )
}

/// What the token is sealed for: its Collection, so a sealed token copied
/// to another Collection's row doesn't open.
fn place(collection_id: i64) -> Vec<u8> {
    format!("discurator discogs token, collection {collection_id}").into_bytes()
}

/// The token the Collection `collection_id` is linked with, for requests
/// made for it. Checks no access: the caller has. `Conflict` when it isn't
/// linked, the server has no secret key, or the token doesn't open with it.
pub async fn token(state: &AppState, collection_id: i64) -> Result<Token, ApiError> {
    sealed_token(state, collection_id)
        .await
        .map(|(_, token)| token)
}

/// [`token`], and the sealed token as the Collection's row has it (a
/// marker, for a link through a connection).
async fn sealed_token(state: &AppState, collection_id: i64) -> Result<(Vec<u8>, Token), ApiError> {
    let row = sqlx::query!(
        "SELECT token, through_connection, connection_user_id
         FROM discogs_accounts WHERE collection_id = $1",
        collection_id,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_linked)?;
    if row.through_connection {
        let user_id = row.connection_user_id.ok_or_else(|| {
            ApiError::Conflict(
                "the Discogs account the Collection was linked through was disconnected: link \
                 the Collection again"
                    .to_owned(),
            )
        })?;
        return Ok((row.token, connections::token(state, user_id).await?));
    }
    let key = state.secret_key.as_ref().ok_or_else(no_key)?;
    let token = open(key, collection_id, &row.token)?;
    Ok((row.token, token))
}

/// Whether the Collection `collection_id`'s sealed token opens with `key`,
/// as the server checks at startup.
pub fn opens(key: &SecretKey, collection_id: i64, sealed: &[u8]) -> Result<(), OpenError> {
    key.open(sealed, &place(collection_id)).map(drop)
}

fn open(key: &SecretKey, collection_id: i64, sealed: &[u8]) -> Result<Token, ApiError> {
    // What `adopt-copy` leaves: the link without its token.
    if sealed.is_empty() {
        return Err(ApiError::Conflict(
            "the Collection's Discogs link has no token, since the database was copied from \
             another server: link the Collection again"
                .to_owned(),
        ));
    }
    let unsealed = key
        .open(sealed, &place(collection_id))
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|token| Token::new(&token));
    unsealed.ok_or_else(|| {
        tracing::warn!(
            collection = collection_id,
            "the Collection's Discogs token doesn't open with the secret key"
        );
        ApiError::Conflict(
            "the Collection's Discogs token doesn't open with the server's secret key (was the \
             key changed?): link the Collection again"
                .to_owned(),
        )
    })
}

/// The token to ask Discogs with for `user` when the request isn't tied to
/// a Collection: `collection_id`'s when given (`BadRequest` when there is no
/// such Collection, `Conflict` when it isn't linked), or else the first one
/// `user` linked of their own, or else the first linked one they may see.
/// `Conflict` when there is none.
pub async fn token_for(
    state: &AppState,
    user: &User,
    collection_id: Option<i64>,
) -> Result<Token, ApiError> {
    if let Some(id) = collection_id {
        let mut conn = state.db.acquire().await?;
        match require(&mut conn, user, id, Action::View).await {
            Err(ApiError::NotFound) => {
                return Err(ApiError::BadRequest(format!("there is no Collection {id}")));
            }
            result => result?,
        };
        drop(conn);
        return token(state, id).await;
    }
    // Their own connection, when they have one (#86).
    let connected = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM discogs_connections WHERE user_id = $1) AS "connected!""#,
        user.id,
    )
    .fetch_one(&state.db)
    .await?;
    if connected && state.discogs.settings().consumer.is_some() {
        return connections::token(state, user.id).await;
    }
    let linked = sqlx::query!(
        r#"
        SELECT a.collection_id
        FROM discogs_accounts a JOIN collections c ON c.id = a.collection_id
        WHERE access_to_collection(c.id, $1, $2) >= 'view'
        ORDER BY c.owner_id = $1 DESC, a.linked_at, a.collection_id
        "#,
        user.id,
        user.is_admin,
    )
    .fetch_all(&state.db)
    .await?;
    let id = linked
        .into_iter()
        .next()
        .map(|row| row.collection_id)
        .ok_or_else(|| {
            ApiError::Conflict(
                "no Collection is linked to a Discogs account: link one to ask Discogs with its \
                 token"
                    .to_owned(),
            )
        })?;
    token(state, id).await
}

// --- Linking ---

/// What Discogs said about an account.
struct Fetched {
    identity: model::Identity,
    folders: Vec<model::Folder>,
    fields: Vec<model::Field>,
}

/// Ask Discogs whose `token` is, and the account's folders and fields.
async fn fetch(state: &AppState, token: &Token) -> Result<Fetched, Error> {
    let identity = state.discogs.identity(token).await?;
    fetch_documents(state, token, identity).await
}

/// Ask Discogs for the folders and fields of `identity`'s account.
async fn fetch_documents(
    state: &AppState,
    token: &Token,
    identity: model::Identity,
) -> Result<Fetched, Error> {
    let folders = state
        .discogs
        .folders(token, &identity.username)
        .await?
        .folders;
    let fields = state
        .discogs
        .fields(token, &identity.username)
        .await?
        .fields;
    Ok(Fetched {
        identity,
        folders,
        fields,
    })
}

/// The Collection holding the link to the Discogs account `discogs_user_id`
/// other than `collection_id`, by id and name.
async fn holder(
    db: &mut PgConnection,
    discogs_user_id: i64,
    collection_id: i64,
) -> sqlx::Result<Option<(i64, String)>> {
    let row = sqlx::query!(
        r#"
        SELECT c.id, c.name
        FROM discogs_accounts a JOIN collections c ON c.id = a.collection_id
        WHERE a.discogs_user_id = $1 AND a.collection_id <> $2
        "#,
        discogs_user_id,
        collection_id,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| (row.id, row.name)))
}

fn taken(username: &str, (id, name): (i64, String)) -> ApiError {
    ApiError::Conflict(format!(
        "the Discogs account {username} is already linked to the Collection {name:?} ({id}): \
         unlink it there first"
    ))
}

/// Link the Collection `id` to the Discogs account `input`'s token belongs
/// to, or to `user`'s connected account, or link it again. `NotFound` when
/// there is no such Collection; `BadRequest` for an empty or malformed
/// token, or neither or both; `Unprocessable` when Discogs refuses it;
/// `Conflict` when the server has no secret key, `user` has no connection,
/// or another Collection is linked to the account.
pub async fn link(
    state: &AppState,
    user: &User,
    id: i64,
    input: &LinkInput,
) -> Result<Account, ApiError> {
    let key = state.secret_key.as_ref().ok_or_else(no_key)?;
    let (token, sealed, connection) = match (&input.token, input.connection) {
        (Some(token), false) => {
            let value = token.expose().trim();
            if value.is_empty() {
                return Err(ApiError::BadRequest("the token is empty".to_owned()));
            }
            if value.len() > TOKEN_MAX_LEN || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Err(ApiError::BadRequest(
                    "that isn't a Discogs personal access token".to_owned(),
                ));
            }
            let token = Token::new(value)
                .ok_or_else(|| ApiError::BadRequest("the token is empty".to_owned()))?;
            (token, key.seal(value.as_bytes(), &place(id)), None)
        }
        (None, true) => {
            let token = connections::token(state, user.id).await?;
            // No token of its own: a marker, new each time, for refreshes
            // to tell a relink by.
            let mut marker = [0u8; 16];
            getrandom::fill(&mut marker)
                .expect("the operating system's random number generator failed");
            (token, key.seal(&marker, &place(id)), Some(user.id))
        }
        _ => {
            return Err(ApiError::BadRequest(
                "link with either a token or your Discogs connection".to_owned(),
            ));
        }
    };
    let mut conn = state.db.acquire().await?;
    require(&mut conn, user, id, Action::Edit).await?;
    drop(conn);
    let identity = match state.discogs.identity(&token).await {
        Err(Error::Unauthorized) if connection.is_some() => {
            return Err(ApiError::Unprocessable(
                "Discogs no longer accepts your Discogs connection: connect again in Settings"
                    .to_owned(),
            ));
        }
        Err(Error::Unauthorized) => {
            return Err(ApiError::Unprocessable(
                "Discogs refused the token: check it is the account's personal access token"
                    .to_owned(),
            ));
        }
        result => result?,
    };
    // Before asking Discogs anything more; `store` checks again.
    let mut conn = state.db.acquire().await?;
    if let Some(holder) = holder(&mut conn, identity.id, id).await? {
        return Err(taken(&identity.username, holder));
    }
    drop(conn);
    let fetched = fetch_documents(state, &token, identity).await?;
    let account = store(
        state,
        id,
        &fetched,
        Write::Link {
            sealed: &sealed,
            connection,
        },
    )
    .await?;
    tracing::info!(
        collection = id,
        user = user.id,
        discogs_user = account.discogs_user_id,
        through_connection = connection.is_some(),
        "linked a Collection to Discogs"
    );
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    Ok(account)
}

/// How [`store`] treats the Collection's token.
#[derive(Clone, Copy)]
enum Write<'a> {
    /// Link it, or link it again, with this newly sealed token (or marker,
    /// through the User `connection`'s Discogs connection).
    Link {
        sealed: &'a [u8],
        connection: Option<i64>,
    },
    /// Refresh it with what was fetched with this sealed token, read from
    /// its row, if the Collection is still linked with exactly that one.
    /// Linking again meanwhile, even with the same token, seals it anew,
    /// so a refresh that asked Discogs about the old link is dropped.
    Refresh(&'a [u8]),
}

/// Keep what Discogs said about the Collection `id`'s account, with its
/// token as `write` says. `NotFound` when the Collection is gone,
/// `Conflict` when another Collection has the account, or a refreshed one
/// was unlinked or linked again meanwhile.
async fn store(
    state: &AppState,
    id: i64,
    fetched: &Fetched,
    write: Write<'_>,
) -> Result<Account, ApiError> {
    let model::Identity {
        id: discogs_user_id,
        username,
    } = &fetched.identity;
    let mut tx = state.db.begin().await?;
    // The Collection can't go while its link is written.
    collections::owner(&mut tx, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &[id]).await?;
    if let Some(holder) = holder(&mut tx, *discogs_user_id, id).await? {
        return Err(taken(username, holder));
    }
    if let Write::Link { .. } = write {
        // Linking to another account: the suggested Copies, the import,
        // accepting them, the condition mapping and the conflicts were the old account's. The link's row is
        // locked first, as its new account id needs: the import takes it
        // before its suggested Copies too.
        sqlx::query!(
            r#"
            WITH old AS (
                SELECT collection_id FROM discogs_accounts
                WHERE collection_id = $1 AND discogs_user_id <> $2
                FOR UPDATE
            ), suggestions AS (
                DELETE FROM suggested_copies
                WHERE collection_id = (SELECT collection_id FROM old)
            ), mappings AS (
                DELETE FROM discogs_condition_mappings
                WHERE collection_id = (SELECT collection_id FROM old)
            ), pushes AS (
                DELETE FROM discogs_condition_pushes
                WHERE collection_id = (SELECT collection_id FROM old)
            ), accepts AS (
                DELETE FROM suggested_copy_accepts
                WHERE collection_id = (SELECT collection_id FROM old)
            ), conflicts AS (
                DELETE FROM discogs_conflicts
                WHERE collection_id = (SELECT collection_id FROM old)
            ), folder_mappings AS (
                DELETE FROM discogs_folder_mappings
                WHERE collection_id = (SELECT collection_id FROM old)
            ), dropped_mappings AS (
                DELETE FROM discogs_folder_mappings_dropped
                WHERE collection_id = (SELECT collection_id FROM old)
            )
            DELETE FROM discogs_imports WHERE collection_id = (SELECT collection_id FROM old)
            "#,
            id,
            discogs_user_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    let written = match write {
        Write::Link { sealed, connection } => sqlx::query!(
            r#"
            INSERT INTO discogs_accounts
                (collection_id, discogs_user_id, username, token, verified_at, refreshed_at,
                 through_connection, connection_user_id)
            VALUES ($1, $2, $3, $4, now(), now(), $5, $6)
            ON CONFLICT (collection_id) DO UPDATE SET
                discogs_user_id = excluded.discogs_user_id,
                username = excluded.username,
                token = excluded.token,
                through_connection = excluded.through_connection,
                connection_user_id = excluded.connection_user_id,
                linked_at = now(),
                verified_at = now(),
                refreshed_at = now(),
                -- The import filter's folders were the old account's.
                import_folder_ids = CASE
                    WHEN discogs_accounts.discogs_user_id = excluded.discogs_user_id
                    THEN discogs_accounts.import_folder_ids ELSE '{}' END,
                import_filter_revision = discogs_accounts.import_filter_revision + CASE
                    WHEN discogs_accounts.discogs_user_id <> excluded.discogs_user_id
                        AND discogs_accounts.import_folder_ids <> '{}'
                    THEN 1 ELSE 0 END
            "#,
            id,
            discogs_user_id,
            username,
            sealed,
            connection.is_some(),
            connection,
        )
        .execute(&mut *tx)
        .await
        .map(|done| done.rows_affected()),
        // The row's lock, taken here, keeps a relink from writing until
        // this commits, and a relink that committed first doesn't match.
        Write::Refresh(read) => sqlx::query!(
            r#"
            UPDATE discogs_accounts SET
                discogs_user_id = $2, username = $3, verified_at = now(), refreshed_at = now()
            WHERE collection_id = $1 AND token = $4
            "#,
            id,
            discogs_user_id,
            username,
            read,
        )
        .execute(&mut *tx)
        .await
        .map(|done| done.rows_affected()),
    };
    match written {
        Ok(0) => {
            let linked = account(&mut tx, id).await?.is_some();
            return Err(if linked { relinked() } else { not_linked() });
        }
        Ok(_) => {}
        Err(sqlx::Error::Database(error))
            if error.constraint() == Some("discogs_accounts_account") =>
        {
            // Linked elsewhere meanwhile.
            drop(tx);
            let mut conn = state.db.acquire().await?;
            let holder = holder(&mut conn, *discogs_user_id, id).await?;
            return Err(match holder {
                Some(holder) => taken(username, holder),
                None => ApiError::Conflict(format!(
                    "the Discogs account {username} was being linked to another Collection"
                )),
            });
        }
        Err(error) => return Err(error.into()),
    }
    sqlx::query!("DELETE FROM discogs_folders WHERE collection_id = $1", id)
        .execute(&mut *tx)
        .await?;
    for (position, folder) in fetched.folders.iter().enumerate() {
        sqlx::query!(
            r#"
            INSERT INTO discogs_folders (collection_id, id, name, count, position)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (collection_id, id) DO NOTHING
            "#,
            id,
            folder.id,
            folder.name.trim(),
            i32::try_from(folder.count).unwrap_or(i32::MAX),
            position as i32,
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!("DELETE FROM discogs_fields WHERE collection_id = $1", id)
        .execute(&mut *tx)
        .await?;
    for field in &fetched.fields {
        let Ok(field_id) = i32::try_from(field.id) else {
            tracing::warn!(collection = id, field = field.id, "skipped a Discogs field");
            continue;
        };
        sqlx::query!(
            r#"
            INSERT INTO discogs_fields
                (collection_id, id, name, kind, position, public, options, lines)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (collection_id, id) DO NOTHING
            "#,
            id,
            field_id,
            field.name.trim(),
            field.kind.trim(),
            i32::try_from(field.position).unwrap_or(i32::MAX),
            field.public,
            field.options.as_deref(),
            field.lines.and_then(|lines| i32::try_from(lines).ok()),
        )
        .execute(&mut *tx)
        .await?;
    }
    // Options that are gone or changed take what was chosen for them along,
    // and folders that are gone their Locations' mappings (#88).
    conditions::prune(&mut tx, id).await?;
    super::folders::drop_gone(&mut tx, id).await?;
    history.record(&mut tx).await?;
    let account = account(&mut tx, id).await?.ok_or_else(not_linked)?;
    tx.commit().await?;
    Ok(account)
}

/// Ask Discogs about the Collection `id`'s account again with its token:
/// whether it still accepts it, its username, folders and fields. `NotFound`
/// when there is no such Collection; `Conflict` when it isn't linked, the
/// token doesn't open, or Discogs no longer accepts it.
pub async fn refresh(state: &AppState, user: &User, id: i64) -> Result<Account, ApiError> {
    {
        let mut conn = state.db.acquire().await?;
        require(&mut conn, user, id, Action::Edit).await?;
    }
    let account = renew(state, id).await?;
    tracing::info!(
        collection = id,
        user = user.id,
        "refreshed a Collection's Discogs account"
    );
    Ok(account)
}

/// [`refresh`] without the access check, publishing `collection_changed`.
/// What Discogs says is dropped when the Collection is linked again before
/// it is kept (a `Conflict`): the new link's is newer.
async fn renew(state: &AppState, id: i64) -> Result<Account, ApiError> {
    let (sealed, token) = sealed_token(state, id).await?;
    let fetched = match fetch(state, &token).await {
        Err(Error::Unauthorized) => {
            return Err(ApiError::Conflict(
                "Discogs no longer accepts the token the Collection was linked with: link it \
                 again with a new one"
                    .to_owned(),
            ));
        }
        result => result?,
    };
    let account = store(state, id, &fetched, Write::Refresh(&sealed)).await?;
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    Ok(account)
}

/// Unlink the Collection `id` from its Discogs account, forgetting the
/// token, folders and fields. `NotFound` when there is no such Collection;
/// unlinking one that isn't linked does nothing.
pub async fn unlink(state: &AppState, user: &User, id: i64) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    let level = collections::access(&mut tx, user, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::Edit)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &[id]).await?;
    let removed = sqlx::query!("DELETE FROM discogs_accounts WHERE collection_id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    history.record(&mut tx).await?;
    tx.commit().await?;
    if removed > 0 {
        tracing::info!(
            collection = id,
            user = user.id,
            "unlinked a Collection from Discogs"
        );
        state
            .events
            .publish(LiveEvent::CollectionChanged { collection_id: id });
    }
    Ok(())
}

/// Refresh the Collection `id`'s account when what is kept is older than
/// [`STALE_AFTER`]; a refresh that fails is logged, and what is kept stays.
/// `Conflict` when it isn't linked.
pub(crate) async fn fresh(state: &AppState, id: i64) -> Result<Option<DateTime<Utc>>, ApiError> {
    let mut conn = state.db.acquire().await?;
    let account = account(&mut conn, id).await?.ok_or_else(not_linked)?;
    drop(conn);
    let stale = account.refreshed_at.is_none_or(|at| {
        Utc::now()
            .signed_duration_since(at)
            .to_std()
            .unwrap_or_default()
            > STALE_AFTER
    });
    if !stale {
        return Ok(account.refreshed_at);
    }
    match renew(state, id).await {
        Ok(account) => Ok(account.refreshed_at),
        Err(error) => {
            tracing::warn!(
                collection = id,
                error = %error,
                "couldn't refresh the Collection's Discogs folders and fields; serving what is kept"
            );
            Ok(account.refreshed_at)
        }
    }
}

/// The folders of the Collection `id`'s account, refreshed first when
/// stale. `NotFound` when there is no such Collection, `Conflict` when it
/// isn't linked.
pub async fn folders(state: &AppState, user: &User, id: i64) -> Result<FolderList, ApiError> {
    {
        let mut conn = state.db.acquire().await?;
        require(&mut conn, user, id, Action::View).await?;
    }
    let refreshed_at = fresh(state, id).await?;
    let folders = sqlx::query!(
        r#"
        SELECT id, name, count
        FROM discogs_folders
        WHERE collection_id = $1
        ORDER BY position, id
        "#,
        id,
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| Folder {
        id: row.id,
        name: row.name,
        count: row.count.into(),
    })
    .collect();
    Ok(FolderList {
        folders,
        refreshed_at,
    })
}

/// The fields of the Collection `id`'s account, refreshed first when
/// stale. `NotFound` when there is no such Collection, `Conflict` when it
/// isn't linked.
pub async fn fields(state: &AppState, user: &User, id: i64) -> Result<FieldList, ApiError> {
    {
        let mut conn = state.db.acquire().await?;
        require(&mut conn, user, id, Action::View).await?;
    }
    let refreshed_at = fresh(state, id).await?;
    let mut conn = state.db.acquire().await?;
    Ok(FieldList {
        fields: kept_fields(&mut conn, id).await?,
        refreshed_at,
    })
}

/// The fields kept of the Collection `id`'s account, in Discogs' order,
/// with what each condition option means by its text or the User's
/// mapping, and which option each grade is pushed as.
pub async fn kept_fields(db: &mut PgConnection, id: i64) -> sqlx::Result<Vec<Field>> {
    let mut fields = stored_fields(&mut *db, id).await?;
    let mapping = conditions::mapping(db, id).await?;
    conditions::resolve(&mut fields, &mapping);
    Ok(fields)
}

/// The fields kept of the Collection `id`'s account as Discogs has them, in
/// its order: only their text says what the options mean.
pub(crate) async fn stored_fields(db: &mut PgConnection, id: i64) -> sqlx::Result<Vec<Field>> {
    let fields = sqlx::query!(
        r#"
        SELECT id, name, kind, position, public, options, lines
        FROM discogs_fields
        WHERE collection_id = $1
        ORDER BY position, id
        "#,
        id,
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| Field {
        id: row.id.into(),
        role: FieldRole::of(&row.name),
        name: row.name,
        kind: row.kind,
        position: row.position.into(),
        public: row.public,
        options: row
            .options
            .unwrap_or_default()
            .into_iter()
            .map(FieldOption::new)
            .collect(),
        lines: row.lines.map(Into::into),
    })
    .collect();
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_name_their_grades() {
        let cases = [
            ("Mint (M)", Some(SleeveCondition::Mint)),
            ("Near Mint (NM or M-)", Some(SleeveCondition::NearMint)),
            ("Very Good Plus (VG+)", Some(SleeveCondition::VeryGoodPlus)),
            ("Very Good (VG)", Some(SleeveCondition::VeryGood)),
            ("Good Plus (G+)", Some(SleeveCondition::GoodPlus)),
            ("Good (G)", Some(SleeveCondition::Good)),
            ("Fair (F)", Some(SleeveCondition::Fair)),
            ("Poor (P)", Some(SleeveCondition::Poor)),
            ("Generic", Some(SleeveCondition::Generic)),
            (" no cover ", Some(SleeveCondition::NoCover)),
            ("Not Graded", None),
            ("OK", None),
            ("Needs Cleaning", None),
            ("CD: Digipak", None),
            ("Something (else)", None),
            ("(", None),
        ];
        for (option, expected) in cases {
            assert_eq!(grade(option), expected, "{option}");
        }
    }

    #[test]
    fn fields_are_known_by_name() {
        assert_eq!(
            FieldRole::of("Media Condition"),
            Some(FieldRole::MediaCondition)
        );
        assert_eq!(
            FieldRole::of(" sleeve condition"),
            Some(FieldRole::SleeveCondition)
        );
        assert_eq!(FieldRole::of("Sleeve Type"), Some(FieldRole::SleeveType));
        assert_eq!(FieldRole::of("Notes"), Some(FieldRole::Notes));
        assert_eq!(FieldRole::of("Purchase price"), None);
    }

    #[test]
    fn tokens_are_sealed_for_their_collection() {
        let key = SecretKey::generate();
        let sealed = key.seal(b"swordfish", &place(1));
        assert!(open(&key, 1, &sealed).is_ok());
        assert!(matches!(open(&key, 2, &sealed), Err(ApiError::Conflict(_))));
        assert!(matches!(
            open(&SecretKey::generate(), 1, &sealed),
            Err(ApiError::Conflict(_))
        ));
    }
}
