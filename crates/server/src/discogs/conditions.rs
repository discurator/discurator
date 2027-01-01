//! What the options of a Collection's Discogs account's condition fields
//! mean, in both directions: reading an item's Media Condition or Sleeve
//! Condition as a grade (the import, [`read`]), and picking the option a
//! Copy's grade is pushed as (the Discogs sync, #41,
//! [`Conditions::option_for_grade`]).
//!
//! # Reading an option
//!
//! An option's text usually says what it means: the abbreviation in its
//! last parentheses ("Very Good Plus (VG+)"), `Generic` or `No Cover`
//! (sleeves only), or "Not Graded". An account can replace them with its
//! own ("OK", "Needs Cleaning"), which say nothing, and Discurator doesn't
//! guess: the User maps each such option to a grade or to not graded
//! ([`set`]). The mapping is kept per Collection, because the options are
//! its account's. An option whose text says what it means can't be mapped
//! to anything else. Until an option is mapped, the import leaves the
//! condition empty and reports it among the suggestion's problems; the
//! next run after mapping it fills it in.
//!
//! # Pushing a grade
//!
//! Each grade is pushed as one option: the only option of the field that
//! means it, or, when several do (an account's own "OK" mapped to VG+
//! beside "Very Good Plus (VG+)"), the one the User picked. An item whose
//! option already means the Copy's grade is left alone. A grade no option
//! means, or one several do with none picked, is a [`PushProblem`].
//!
//! # When the options change
//!
//! Choices are kept by the option's text. Refreshing the account's fields
//! ([`prune`], from `accounts::store`) drops those whose option is gone or
//! no longer means what was chosen, so a renamed option shows as a new,
//! unmapped one. Linking the Collection to another account drops them all.
//!
//! # Locks
//!
//! [`set`] locks the Collection `FOR KEY SHARE`, then its link
//! `FOR NO KEY UPDATE`, the order a refresh takes them in, so a mapping and
//! a refresh of the fields it is checked against never interleave.

use std::{collections::HashMap, fmt};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::accounts::{self, Field, FieldOption, FieldRole};
use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections,
    condition::SleeveCondition,
    error::ApiError,
    events::LiveEvent,
    revision::Expected,
};

/// One of the two condition fields every Discogs account has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConditionField {
    /// "Media Condition": a Copy's `media_condition`.
    Media,
    /// "Sleeve Condition": a Copy's `sleeve_condition`.
    Sleeve,
}

impl ConditionField {
    /// The condition field a field with `role` is, if it is one.
    pub fn of(role: Option<FieldRole>) -> Option<Self> {
        match role? {
            FieldRole::MediaCondition => Some(Self::Media),
            FieldRole::SleeveCondition => Some(Self::Sleeve),
            FieldRole::SleeveType | FieldRole::Notes => None,
        }
    }

    pub fn role(self) -> FieldRole {
        match self {
            Self::Media => FieldRole::MediaCondition,
            Self::Sleeve => FieldRole::SleeveCondition,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Media => "Media Condition",
            Self::Sleeve => "Sleeve Condition",
        }
    }

    /// Whether a value of the field can mean `grade` (`None` is not
    /// graded): a disc is never `Generic` or `No Cover`.
    pub fn holds(self, grade: Option<SleeveCondition>) -> bool {
        self == Self::Sleeve || grade.is_none_or(|grade| grade.grade().is_some())
    }
}

/// What an option of Media Condition or Sleeve Condition means to
/// Discurator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsOptionCondition)]
pub struct OptionCondition {
    /// The grade; `null` is not graded.
    pub grade: Option<SleeveCondition>,
    /// Whether the User's mapping says so, rather than the option's text.
    pub mapped: bool,
}

/// Whether an option says, in Discogs' words, that nothing was graded.
pub fn not_graded(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("Not Graded")
}

/// What the text `value` says it means as a value of `field`: `Some(None)`
/// for not graded, `None` when it says nothing the field can hold.
pub fn from_text(field: ConditionField, value: &str) -> Option<Option<SleeveCondition>> {
    let grade = match accounts::grade(value) {
        Some(grade) => Some(grade),
        None if not_graded(value) => None,
        None => return None,
    };
    field.holds(grade).then_some(grade)
}

/// What an item's `value` of the condition field `field` (as
/// [`accounts::kept_fields`] gives it, with the User's mapping) means:
/// `Some(None)` for not graded, `None` when it means nothing yet (an option
/// the User hasn't mapped, or a value that isn't one of the options).
pub fn read(which: ConditionField, field: &Field, value: &str) -> Option<Option<SleeveCondition>> {
    let value = value.trim();
    from_text(which, value).or_else(|| {
        option(field, value)?
            .condition
            .map(|condition| condition.grade)
    })
}

/// The option of `field` that is `value`, ignoring surrounding space.
fn option<'a>(field: &'a Field, value: &str) -> Option<&'a FieldOption> {
    let value = value.trim();
    field
        .options
        .iter()
        .find(|option| option.value.trim() == value)
}

/// A grade for people: its abbreviation, or "not graded".
fn grade_name(grade: Option<SleeveCondition>) -> String {
    grade
        .and_then(|grade| serde_json::to_value(grade).ok())
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "not graded".to_owned())
}

// --- The mapping ---

/// What a Collection's User says its Discogs account's own condition
/// options mean, and which option each grade is pushed as.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsConditionMapping)]
pub struct Mapping {
    /// The account's own options, each with what it means. Only an option
    /// of Media Condition or Sleeve Condition whose text says nothing (one
    /// whose `condition` is `null`, or `mapped`, in the fields) is mapped;
    /// one left out is unmapped.
    #[serde(default)]
    pub options: Vec<MappedOption>,
    /// Which option a grade is pushed as, for grades several options of a
    /// field mean. A grade only one option means is pushed as that one
    /// without a pick.
    #[serde(default)]
    pub pushed: Vec<PushedOption>,
}

/// A Collection's mapping as kept, with its revision: it starts at 1 and
/// goes up with every replace. Its `ETag` is `"<revision>"`, and a replace
/// with `If-Match` is refused when the mapping has changed since (#283).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsKeptConditionMapping)]
pub struct KeptMapping {
    #[serde(flatten)]
    pub mapping: Mapping,
    pub revision: i64,
}

/// An option of the account's own, and the grade it means.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsMappedOption)]
pub struct MappedOption {
    /// The field's Discogs id: Media Condition's or Sleeve Condition's.
    #[schema(example = 2)]
    pub field_id: i64,
    /// The option, as Discogs has it.
    #[schema(example = "Needs Cleaning")]
    pub value: String,
    /// The grade it means; `null` (or left out) is not graded. A Media
    /// Condition option can't mean `Generic` or `No Cover`.
    pub grade: Option<SleeveCondition>,
}

/// The option a grade is pushed to Discogs as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsPushedOption)]
pub struct PushedOption {
    /// The field's Discogs id: Media Condition's or Sleeve Condition's.
    #[schema(example = 2)]
    pub field_id: i64,
    /// The grade; `null` (or left out) is not graded.
    pub grade: Option<SleeveCondition>,
    /// The option, one that means the grade.
    #[schema(example = "OK")]
    pub value: String,
}

/// Fill in each option of `fields`' condition fields: what it means
/// (`condition`), from its text or `mapping`, and whether it is what its
/// grade is pushed as (`pushed`). Other fields' options mean nothing.
pub(crate) fn resolve(fields: &mut [Field], mapping: &Mapping) {
    for field in fields {
        let which = ConditionField::of(field.role);
        let field_id = field.id;
        for option in &mut field.options {
            option.pushed = false;
            option.condition = which.and_then(|which| match from_text(which, &option.value) {
                Some(grade) => Some(OptionCondition {
                    grade,
                    mapped: false,
                }),
                None => mapping
                    .options
                    .iter()
                    .find(|mapped| {
                        mapped.field_id == field_id
                            && mapped.value == option.value
                            && which.holds(mapped.grade)
                    })
                    .map(|mapped| OptionCondition {
                        grade: mapped.grade,
                        mapped: true,
                    }),
            });
        }
        let mut meaning: HashMap<Option<SleeveCondition>, Vec<usize>> = HashMap::new();
        for (index, option) in field.options.iter().enumerate() {
            if let Some(condition) = option.condition {
                meaning.entry(condition.grade).or_default().push(index);
            }
        }
        for (grade, indices) in meaning {
            let pushed = match indices[..] {
                [only] => Some(only),
                _ => mapping
                    .pushed
                    .iter()
                    .find(|pushed| pushed.field_id == field.id && pushed.grade == grade)
                    .and_then(|pushed| {
                        indices
                            .iter()
                            .copied()
                            .find(|&index| field.options[index].value == pushed.value)
                    }),
            };
            if let Some(index) = pushed {
                field.options[index].pushed = true;
            }
        }
    }
}

/// The condition field of `fields` with the id `field_id`, or why there is
/// none.
fn condition_field(fields: &[Field], field_id: i64) -> Result<(ConditionField, &Field), String> {
    fields
        .iter()
        .find(|field| field.id == field_id)
        .and_then(|field| ConditionField::of(field.role).map(|which| (which, field)))
        .ok_or_else(|| {
            format!(
                "field {field_id} isn't the Discogs account's Media Condition or Sleeve Condition"
            )
        })
}

/// `mapped` as kept: with the option's own text, if it may be mapped so.
fn check_mapped(fields: &[Field], mapped: &MappedOption) -> Result<MappedOption, String> {
    let (which, field) = condition_field(fields, mapped.field_id)?;
    let option = option(field, &mapped.value)
        .ok_or_else(|| format!("{} has no option {:?}", field.name, mapped.value))?;
    if from_text(which, &option.value).is_some() {
        return Err(format!(
            "the {} option {:?} says what it means, so it can't be mapped",
            field.name, option.value
        ));
    }
    if !which.holds(mapped.grade) {
        return Err(format!(
            "a Media Condition can't be {}, so the {} option {:?} can't mean it",
            grade_name(mapped.grade),
            field.name,
            option.value
        ));
    }
    Ok(MappedOption {
        field_id: mapped.field_id,
        value: option.value.clone(),
        grade: mapped.grade,
    })
}

/// `pushed` as kept, if its option means its grade in `resolved` (fields
/// [`resolve`]d with the options of the mapping it belongs to).
fn check_pushed(resolved: &[Field], pushed: &PushedOption) -> Result<PushedOption, String> {
    let (_, field) = condition_field(resolved, pushed.field_id)?;
    let option = option(field, &pushed.value)
        .ok_or_else(|| format!("{} has no option {:?}", field.name, pushed.value))?;
    if option.condition.map(|condition| condition.grade) != Some(pushed.grade) {
        return Err(format!(
            "the {} option {:?} doesn't mean {}, so it can't be what that is pushed as",
            field.name,
            option.value,
            grade_name(pushed.grade)
        ));
    }
    Ok(PushedOption {
        field_id: pushed.field_id,
        grade: pushed.grade,
        value: option.value.clone(),
    })
}

/// The mapping `input` as it is kept for `fields` (as stored, before
/// [`resolve`]), or why it can't be.
fn validate(fields: &[Field], input: &Mapping) -> Result<Mapping, String> {
    let mut mapping = Mapping::default();
    for mapped in &input.options {
        let mapped = check_mapped(fields, mapped)?;
        let twice = mapping
            .options
            .iter()
            .any(|other| other.field_id == mapped.field_id && other.value == mapped.value);
        if twice {
            return Err(format!("the option {:?} is mapped twice", mapped.value));
        }
        mapping.options.push(mapped);
    }
    let mut resolved = fields.to_vec();
    resolve(&mut resolved, &mapping);
    for pushed in &input.pushed {
        let pushed = check_pushed(&resolved, pushed)?;
        let twice = mapping
            .pushed
            .iter()
            .any(|other| other.field_id == pushed.field_id && other.grade == pushed.grade);
        if twice {
            return Err(format!(
                "{} is given two options to be pushed as",
                grade_name(pushed.grade)
            ));
        }
        mapping.pushed.push(pushed);
    }
    Ok(mapping)
}

/// What of `mapping` still applies to `fields` (as stored): mappings of
/// options that are still there and still say nothing themselves, and
/// picks of options that still mean their grade.
fn applicable(fields: &[Field], mapping: &Mapping) -> Mapping {
    let options: Vec<MappedOption> = mapping
        .options
        .iter()
        .filter_map(|mapped| check_mapped(fields, mapped).ok())
        .collect();
    let mut resolved = fields.to_vec();
    resolve(
        &mut resolved,
        &Mapping {
            options: options.clone(),
            pushed: Vec::new(),
        },
    );
    let pushed = mapping
        .pushed
        .iter()
        .filter_map(|pushed| check_pushed(&resolved, pushed).ok())
        .collect();
    Mapping { options, pushed }
}

/// The Collection `collection_id`'s mapping, as kept.
pub(crate) async fn mapping(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<Mapping> {
    let options = sqlx::query_as!(
        MappedOption,
        r#"
        SELECT field_id::int8 AS "field_id!", option AS value,
               grade AS "grade: SleeveCondition"
        FROM discogs_condition_mappings
        WHERE collection_id = $1
        ORDER BY field_id, option
        "#,
        collection_id,
    )
    .fetch_all(&mut *db)
    .await?;
    let pushed = sqlx::query_as!(
        PushedOption,
        r#"
        SELECT field_id::int8 AS "field_id!", grade AS "grade: SleeveCondition",
               option AS value
        FROM discogs_condition_pushes
        WHERE collection_id = $1
        ORDER BY field_id, grade NULLS FIRST
        "#,
        collection_id,
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(Mapping { options, pushed })
}

/// Replace the Collection `collection_id`'s mapping with `mapping`.
async fn write(db: &mut PgConnection, collection_id: i64, mapping: &Mapping) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM discogs_condition_mappings WHERE collection_id = $1",
        collection_id,
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "DELETE FROM discogs_condition_pushes WHERE collection_id = $1",
        collection_id,
    )
    .execute(&mut *db)
    .await?;
    for mapped in &mapping.options {
        let Ok(field_id) = i32::try_from(mapped.field_id) else {
            continue;
        };
        sqlx::query!(
            r#"
            INSERT INTO discogs_condition_mappings (collection_id, field_id, option, grade)
            VALUES ($1, $2, $3, $4)
            "#,
            collection_id,
            field_id,
            mapped.value,
            mapped.grade as Option<SleeveCondition>,
        )
        .execute(&mut *db)
        .await?;
    }
    for pushed in &mapping.pushed {
        let Ok(field_id) = i32::try_from(pushed.field_id) else {
            continue;
        };
        sqlx::query!(
            r#"
            INSERT INTO discogs_condition_pushes (collection_id, field_id, grade, option)
            VALUES ($1, $2, $3, $4)
            "#,
            collection_id,
            field_id,
            pushed.grade as Option<SleeveCondition>,
            pushed.value,
        )
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

/// Drop what no longer applies of the Collection `collection_id`'s mapping
/// once its fields have been replaced, inside the transaction that did it.
pub(crate) async fn prune(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<()> {
    let fields = accounts::stored_fields(&mut *db, collection_id).await?;
    let kept = mapping(&mut *db, collection_id).await?;
    let applies = applicable(&fields, &kept);
    if applies != kept {
        tracing::info!(
            collection = collection_id,
            options = kept.options.len() - applies.options.len(),
            pushed = kept.pushed.len() - applies.pushed.len(),
            "dropped condition mappings of Discogs options that changed"
        );
        write(db, collection_id, &applies).await?;
    }
    Ok(())
}

fn not_linked() -> ApiError {
    ApiError::Conflict("the Collection isn't linked to a Discogs account".to_owned())
}

/// The Collection `id`'s mapping. `NotFound` when there is no such
/// Collection, `Conflict` when it isn't linked.
pub async fn get(state: &AppState, user: &User, id: i64) -> Result<KeptMapping, ApiError> {
    let mut conn = state.db.acquire().await?;
    let level = collections::access(&mut conn, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::View)?;
    let revision = sqlx::query_scalar!(
        "SELECT condition_mapping_revision FROM discogs_accounts WHERE collection_id = $1",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_linked)?;
    Ok(KeptMapping {
        mapping: mapping(&mut conn, id).await?,
        revision,
    })
}

/// Replace the Collection `id`'s mapping with `input`, checked against its
/// account's fields as kept; the answer is the mapping as kept now.
/// `NotFound` when there is no such Collection; `BadRequest` when an option
/// isn't one of the account's own condition options, or a pick isn't an
/// option meaning its grade; `Conflict` when it isn't linked;
/// `PreconditionFailed` when it has changed since a revision `expected`
/// allows.
pub async fn set(
    state: &AppState,
    user: &User,
    id: i64,
    input: &Mapping,
    expected: Expected<'_>,
) -> Result<KeptMapping, ApiError> {
    let mut tx = state.db.begin().await?;
    let level = collections::access(&mut tx, user, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::Edit)?;
    // A refresh replacing the fields waits, or is waited for (see the module
    // docs), and so does another replace.
    let revision = sqlx::query_scalar!(
        "SELECT condition_mapping_revision FROM discogs_accounts
         WHERE collection_id = $1 FOR NO KEY UPDATE",
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_linked)?;
    expected.check("Condition mapping", revision)?;
    let fields = accounts::stored_fields(&mut tx, id).await?;
    let valid = validate(&fields, input).map_err(ApiError::BadRequest)?;
    write(&mut tx, id, &valid).await?;
    let revision = sqlx::query_scalar!(
        "UPDATE discogs_accounts SET condition_mapping_revision = condition_mapping_revision + 1
         WHERE collection_id = $1 RETURNING condition_mapping_revision",
        id,
    )
    .fetch_one(&mut *tx)
    .await?;
    // In the order `get` gives it.
    let mapping = KeptMapping {
        mapping: mapping(&mut tx, id).await?,
        revision,
    };
    tx.commit().await?;
    tracing::info!(
        collection = id,
        user = user.id,
        options = mapping.mapping.options.len(),
        pushed = mapping.mapping.pushed.len(),
        revision = mapping.revision,
        "mapped a Collection's Discogs condition options"
    );
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    Ok(mapping)
}

// --- Pushing ---

/// What pushing a grade does to a collection item's condition field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Push<'a> {
    /// The item's option means the grade already: leave it as it is.
    Keep,
    /// Set the field `field_id` to `option`.
    Set { field_id: i64, option: &'a str },
}

/// Why a grade can't be pushed: for people, through `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushProblem {
    /// The account has no such field.
    NoField(ConditionField),
    /// None of the field's options means the grade.
    NoOption {
        field: String,
        grade: Option<SleeveCondition>,
    },
    /// Several do, and the User hasn't picked which one it is pushed as.
    Unpicked {
        field: String,
        grade: Option<SleeveCondition>,
        options: Vec<String>,
    },
}

impl fmt::Display for PushProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoField(which) => {
                write!(f, "the Discogs account has no {} field", which.name())
            }
            Self::NoOption { field, grade } => write!(
                f,
                "none of the Discogs account's {field} options means {}: map one of its own \
                 options to it",
                grade_name(*grade)
            ),
            Self::Unpicked {
                field,
                grade,
                options,
            } => write!(
                f,
                "several of the Discogs account's {field} options mean {} ({}): pick the one it \
                 is pushed as",
                grade_name(*grade),
                options
                    .iter()
                    .map(|option| format!("{option:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl std::error::Error for PushProblem {}

/// The condition fields of a Collection's Discogs account, with what each
/// option means and which one each grade is pushed as: what the Discogs
/// sync (#41) pushes a Copy's conditions with. Load it once for many items.
#[derive(Debug, Clone)]
pub struct Conditions {
    fields: Vec<Field>,
}

impl Conditions {
    /// The Collection `collection_id`'s, as kept: call
    /// `accounts::fresh` first for today's fields.
    pub async fn load(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<Self> {
        Ok(Self::new(accounts::kept_fields(db, collection_id).await?))
    }

    /// From fields as [`accounts::kept_fields`] gives them.
    pub fn new(fields: Vec<Field>) -> Self {
        Self {
            fields: fields
                .into_iter()
                .filter(|field| ConditionField::of(field.role).is_some())
                .collect(),
        }
    }

    /// The field `which` is on the account, if it has it.
    pub fn field(&self, which: ConditionField) -> Option<&Field> {
        self.fields
            .iter()
            .find(|field| ConditionField::of(field.role) == Some(which))
    }

    /// What pushing `grade` (`None`: not graded) to an item's `which` field
    /// does, when the item has `current` there now (`None` or empty when it
    /// has nothing): [`Push::Keep`] when `current` means `grade` already
    /// (nothing means not graded), else [`Push::Set`] the option `grade` is
    /// pushed as. A Copy's `media_condition` goes in as
    /// `condition.map(SleeveCondition::from)`.
    pub fn option_for_grade(
        &self,
        which: ConditionField,
        grade: Option<SleeveCondition>,
        current: Option<&str>,
    ) -> Result<Push<'_>, PushProblem> {
        let field = self.field(which).ok_or(PushProblem::NoField(which))?;
        match current.map(str::trim).filter(|current| !current.is_empty()) {
            None if grade.is_none() => return Ok(Push::Keep),
            Some(current) if read(which, field, current) == Some(grade) => return Ok(Push::Keep),
            _ => {}
        }
        let meaning: Vec<&FieldOption> = field
            .options
            .iter()
            .filter(|option| {
                option
                    .condition
                    .is_some_and(|condition| condition.grade == grade)
            })
            .collect();
        if let Some(option) = meaning.iter().find(|option| option.pushed) {
            return Ok(Push::Set {
                field_id: field.id,
                option: &option.value,
            });
        }
        Err(if meaning.is_empty() {
            PushProblem::NoOption {
                field: field.name.clone(),
                grade,
            }
        } else {
            PushProblem::Unpicked {
                field: field.name.clone(),
                grade,
                options: meaning.iter().map(|option| option.value.clone()).collect(),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::condition::SleeveCondition::*;

    fn dropdown(id: i64, name: &str, options: &[&str]) -> Field {
        Field {
            id,
            name: name.to_owned(),
            kind: "dropdown".to_owned(),
            position: id,
            public: false,
            role: FieldRole::of(name),
            options: options
                .iter()
                .map(|option| FieldOption::new((*option).to_owned()))
                .collect(),
            lines: None,
        }
    }

    /// An invented account: grades for media, plus an option of its own;
    /// its own options for sleeves, and one grade.
    fn fields() -> Vec<Field> {
        vec![
            dropdown(
                1,
                "Media Condition",
                &[
                    "Mint (M)",
                    "Very Good Plus (VG+)",
                    "Not Graded",
                    "Scratched",
                    "Generic",
                ],
            ),
            dropdown(
                2,
                "Sleeve Condition",
                &[
                    "OK",
                    "Needs Cleaning",
                    "Damaged",
                    "Missing",
                    "Very Good (VG)",
                ],
            ),
            dropdown(4, "Sleeve Type", &["CD: Digipak"]),
        ]
    }

    fn mapped(field_id: i64, value: &str, grade: Option<SleeveCondition>) -> MappedOption {
        MappedOption {
            field_id,
            value: value.to_owned(),
            grade,
        }
    }

    fn pushed(field_id: i64, grade: Option<SleeveCondition>, value: &str) -> PushedOption {
        PushedOption {
            field_id,
            grade,
            value: value.to_owned(),
        }
    }

    fn resolved(mapping: &Mapping) -> Vec<Field> {
        let mut fields = fields();
        resolve(&mut fields, mapping);
        fields
    }

    fn conditions(mapping: &Mapping) -> Conditions {
        Conditions::new(resolved(mapping))
    }

    /// Sleeve "OK" and "Needs Cleaning" are VG, "Damaged" G, "Missing"
    /// No Cover; media "Scratched" G and "Generic" not graded.
    fn mapping() -> Mapping {
        Mapping {
            options: vec![
                mapped(2, "OK", Some(VeryGood)),
                mapped(2, "Needs Cleaning", Some(VeryGood)),
                mapped(2, "Damaged", Some(Good)),
                mapped(2, "Missing", Some(NoCover)),
                mapped(1, "Scratched", Some(Good)),
                mapped(1, "Generic", None),
            ],
            pushed: vec![pushed(2, Some(VeryGood), "OK")],
        }
    }

    #[test]
    fn text_says_what_an_option_means() {
        use ConditionField::*;
        assert_eq!(from_text(Media, "Mint (M)"), Some(Some(Mint)));
        assert_eq!(from_text(Media, " not graded "), Some(None));
        assert_eq!(from_text(Media, "Generic"), None);
        assert_eq!(from_text(Media, "No Cover"), None);
        assert_eq!(from_text(Sleeve, "Generic"), Some(Some(Generic)));
        assert_eq!(from_text(Sleeve, "OK"), None);
    }

    #[test]
    fn options_mean_their_text_or_their_mapping() {
        let unmapped = resolved(&Mapping::default());
        let meaning = |fields: &[Field], field: usize| -> Vec<Option<OptionCondition>> {
            fields[field]
                .options
                .iter()
                .map(|option| option.condition)
                .collect()
        };
        let text = |grade| {
            Some(OptionCondition {
                grade,
                mapped: false,
            })
        };
        let user = |grade| {
            Some(OptionCondition {
                grade,
                mapped: true,
            })
        };
        assert_eq!(
            meaning(&unmapped, 1),
            [None, None, None, None, text(Some(VeryGood))]
        );
        let fields = resolved(&mapping());
        assert_eq!(
            meaning(&fields, 0),
            [
                text(Some(Mint)),
                text(Some(VeryGoodPlus)),
                text(None),
                user(Some(Good)),
                user(None),
            ]
        );
        assert_eq!(
            meaning(&fields, 1),
            [
                user(Some(VeryGood)),
                user(Some(VeryGood)),
                user(Some(Good)),
                user(Some(NoCover)),
                text(Some(VeryGood)),
            ]
        );
        // Options of other fields mean nothing.
        assert_eq!(meaning(&fields, 2), [None]);
        // Each grade is pushed as one option: the only one, or the pick.
        let pushed: Vec<&str> = fields
            .iter()
            .flat_map(|field| &field.options)
            .filter(|option| option.pushed)
            .map(|option| option.value.as_str())
            .collect();
        assert_eq!(
            pushed,
            [
                "Mint (M)",
                "Very Good Plus (VG+)",
                "Scratched",
                "OK",
                "Damaged",
                "Missing"
            ]
        );
        // Media "Not Graded" and "Generic" both mean not graded, and
        // neither was picked.
        assert!(!fields[0].options[2].pushed && !fields[0].options[4].pushed);
    }

    #[test]
    fn values_read_through_the_mapping() {
        let fields = resolved(&mapping());
        let (media, sleeve) = (&fields[0], &fields[1]);
        assert_eq!(
            read(ConditionField::Sleeve, sleeve, " Needs Cleaning"),
            Some(Some(VeryGood))
        );
        assert_eq!(
            read(ConditionField::Media, media, "Scratched"),
            Some(Some(Good))
        );
        assert_eq!(read(ConditionField::Media, media, "Generic"), Some(None));
        // A value that isn't an option still reads by its text.
        assert_eq!(
            read(ConditionField::Sleeve, sleeve, "Near Mint (NM or M-)"),
            Some(Some(NearMint))
        );
        assert_eq!(read(ConditionField::Sleeve, sleeve, "Torn"), None);
        let unmapped = resolved(&Mapping::default());
        assert_eq!(read(ConditionField::Sleeve, &unmapped[1], "OK"), None);
    }

    #[test]
    fn a_mapping_is_checked_against_the_fields() {
        let fields = fields();
        assert_eq!(validate(&fields, &mapping()), Ok(mapping()));
        // The option's own text is kept.
        let spaced = Mapping {
            options: vec![mapped(2, " OK ", Some(Good))],
            pushed: Vec::new(),
        };
        assert_eq!(validate(&fields, &spaced).unwrap().options[0].value, "OK");
        let refused = [
            (mapped(3, "OK", Some(Good)), "isn't the Discogs account's"),
            (
                mapped(4, "CD: Digipak", None),
                "isn't the Discogs account's",
            ),
            (mapped(2, "Torn", Some(Good)), "has no option"),
            (
                mapped(2, "Very Good (VG)", Some(Good)),
                "says what it means",
            ),
            (mapped(1, "Not Graded", Some(Good)), "says what it means"),
            (mapped(1, "Scratched", Some(Generic)), "can't be Generic"),
        ];
        for (mapped, message) in refused {
            let input = Mapping {
                options: vec![mapped.clone()],
                pushed: Vec::new(),
            };
            let error = validate(&fields, &input).unwrap_err();
            assert!(error.contains(message), "{mapped:?}: {error}");
        }
        let twice = Mapping {
            options: vec![mapped(2, "OK", Some(Good)), mapped(2, "OK", None)],
            pushed: Vec::new(),
        };
        assert!(validate(&fields, &twice).unwrap_err().contains("twice"));
        // A pick must mean its grade, by the mapping it comes with.
        let picks = [
            (pushed(2, Some(Good), "OK"), "doesn't mean G"),
            (pushed(2, Some(VeryGood), "Torn"), "has no option"),
            (pushed(1, None, "Scratched"), "doesn't mean not graded"),
        ];
        for (pick, message) in picks {
            let input = Mapping {
                pushed: vec![pick.clone()],
                ..mapping()
            };
            let error = validate(&fields, &input).unwrap_err();
            assert!(error.contains(message), "{pick:?}: {error}");
        }
        let two_picks = Mapping {
            pushed: vec![
                pushed(2, Some(VeryGood), "OK"),
                pushed(2, Some(VeryGood), "Needs Cleaning"),
            ],
            ..mapping()
        };
        assert!(
            validate(&fields, &two_picks)
                .unwrap_err()
                .contains("two options")
        );
    }

    #[test]
    fn what_no_longer_applies_is_dropped() {
        // The account renamed "OK", made "Damaged" a grade of its own, and
        // dropped "Needs Cleaning".
        let mut fields = fields();
        fields[1] = dropdown(
            2,
            "Sleeve Condition",
            &["Fine", "Damaged (G)", "Missing", "Very Good (VG)"],
        );
        let applies = applicable(&fields, &mapping());
        assert_eq!(
            applies.options,
            [
                mapped(2, "Missing", Some(NoCover)),
                mapped(1, "Scratched", Some(Good)),
                mapped(1, "Generic", None),
            ]
        );
        // The pick of "OK" for VG went with it.
        assert_eq!(applies.pushed, []);
        assert_eq!(applicable(&self::fields(), &mapping()), mapping());
    }

    #[test]
    fn grades_push_as_one_option() {
        let conditions = conditions(&mapping());
        let push = |which, grade, current| conditions.option_for_grade(which, grade, current);
        use ConditionField::*;
        // The only option meaning it, or the one picked.
        assert_eq!(
            push(Sleeve, Some(Good), Some("OK")),
            Ok(Push::Set {
                field_id: 2,
                option: "Damaged"
            })
        );
        assert_eq!(
            push(Sleeve, Some(VeryGood), None),
            Ok(Push::Set {
                field_id: 2,
                option: "OK"
            })
        );
        assert_eq!(
            push(Media, Some(VeryGoodPlus), Some("Mint (M)")),
            Ok(Push::Set {
                field_id: 1,
                option: "Very Good Plus (VG+)"
            })
        );
        // An item whose option means the grade already is left alone, even
        // when another option is what the grade is pushed as.
        assert_eq!(
            push(Sleeve, Some(VeryGood), Some("Needs Cleaning")),
            Ok(Push::Keep)
        );
        assert_eq!(
            push(Sleeve, Some(VeryGood), Some("Very Good (VG)")),
            Ok(Push::Keep)
        );
        assert_eq!(push(Media, None, None), Ok(Push::Keep));
        assert_eq!(push(Media, None, Some(" ")), Ok(Push::Keep));
        assert_eq!(push(Media, None, Some("Generic")), Ok(Push::Keep));
        // A grade no option means.
        assert_eq!(
            push(Sleeve, Some(Mint), Some("OK")),
            Err(PushProblem::NoOption {
                field: "Sleeve Condition".to_owned(),
                grade: Some(Mint),
            })
        );
        assert_eq!(
            push(Media, Some(NoCover), None),
            Err(PushProblem::NoOption {
                field: "Media Condition".to_owned(),
                grade: Some(NoCover),
            })
        );
        // One several mean, with none picked.
        let problem = push(Media, None, Some("Mint (M)")).unwrap_err();
        assert_eq!(
            problem,
            PushProblem::Unpicked {
                field: "Media Condition".to_owned(),
                grade: None,
                options: vec!["Not Graded".to_owned(), "Generic".to_owned()],
            }
        );
        assert_eq!(
            problem.to_string(),
            "several of the Discogs account's Media Condition options mean not graded \
             (\"Not Graded\", \"Generic\"): pick the one it is pushed as"
        );
        // Without the mapping, the account's own options mean nothing.
        let unmapped = self::conditions(&Mapping::default());
        assert_eq!(
            unmapped.option_for_grade(Sleeve, Some(Good), Some("OK")),
            Err(PushProblem::NoOption {
                field: "Sleeve Condition".to_owned(),
                grade: Some(Good),
            })
        );
        assert_eq!(
            unmapped
                .option_for_grade(Sleeve, Some(Mint), None)
                .unwrap_err()
                .to_string(),
            "none of the Discogs account's Sleeve Condition options means M: map one of its own \
             options to it"
        );
        let no_sleeve = Conditions::new(vec![fields().remove(0)]);
        assert_eq!(
            no_sleeve.option_for_grade(Sleeve, None, Some("OK")),
            Err(PushProblem::NoField(Sleeve))
        );
    }
}
