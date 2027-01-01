//! Listing Releases and Copies: filtering, sorting, paging and search, all
//! in SQL, so a page of a few thousand Copies costs one page's worth of
//! loading.
//!
//! Both lists are built by one query builder ([`Listing`]): the Release
//! filters and the search are the same for both, and the Copy list adds the
//! Copy's own (Collection, Location, conditions). Each request is two
//! queries, the page's ids and the total, which share their `FROM` and
//! `WHERE`; the ids are then loaded with `releases::summaries` or
//! `copies::load_many`. The SQL is assembled from fixed fragments only
//! ([`Sql::push`] takes `&'static str`): every value a client sends is a
//! bound parameter.
//!
//! **Search** compares folded forms (`search_fold`: lower case, accents
//! removed, full-width Latin as ASCII) of every Original and Variant of the
//! Release's title and of its Media's and Tracks' titles; of every Original
//! and Variant of the names of the Artists credited on the Release or on a
//! Track of its own, and of the names they are credited as, and the
//! Artists' sort names; and every catalogue number and the barcode as
//! `search_code` has them (folded, letters and digits only). A form matches
//! when it contains the query, or is similar to it word by word (pg_trgm's
//! `<%`, for queries of at least three characters); a catalogue number or
//! barcode only when it contains it, and only for queries of at least three
//! letters and digits.
//!
//! **What describes it.** A search also finds Releases by their Labels'
//! names and their Genres, and Copies by the Collection and the Location
//! they are in (any Location above it too) and by their notes (#1231).
//! These match only by containing the whole search, folded, never by being
//! similar: a Label or a Genre is on hundreds of Releases, so one slip
//! would bring all of them. What only a Copy has finds that Copy, not its
//! Release's others, and never a Release in the Release list. It is looked
//! for in the Collections listed alone ([`push_copy_matches`]), so a search
//! says nothing about a Copy the User may not see.
//!
//! **A title and an artist together.** No one form has both, so a search of
//! two words or more also finds the Releases that have each of its words in
//! their own title or their own Artist credit, in any order
//! ([`Search::across`]): any Original, Variant, sort name or credited name
//! of either. A word is found where a form contains it, or has one that is
//! much like it ([`WORD_SIMILARITY_MIN`]), but one of the search's two
//! longest words has to be there as typed: those pick the Releases to look
//! at, so that common words don't make it look at every one. A Release with
//! one form that has every word is left to the comparison above, and found
//! and ranked by it alone. Words are what spaces separate, so a Japanese
//! title and name typed without a space between them are one word, compared
//! whole. Codes, labels, Media and Tracks take no part.
//!
//! **Ranking.** A Release scores its best hit. How well the form matches
//! counts first: 12 for a form that is the query, 8 for one that starts
//! with it, 4 for one that contains it, 0 for one merely similar. Where it
//! matched counts next: 2 more for the Release's own title, credit and
//! codes than for a Medium's or Track's title or a Track's credit. The word
//! similarity (0 to 1) breaks ties. So a Track that is the search ranks its
//! Release above one whose title only starts with it, and a Release titled
//! as the search ranks above one with a Track titled so. A Release found by
//! its title and its credit together scores between 3 and 4, by how like
//! its words are: below any form that has the whole search, and above any
//! merely similar one. What describes it scores 3 ([`DESCRIBED_SCORE`]),
//! just below those, so the albums titled Rock come before every Release of
//! that Genre, which are then in the order of their titles.
//!
//! **What matched.** When searching, each Release on the page says which of
//! its Media and Tracks found it ([`SearchMatch`]): those that rank it
//! above its own title, credit and codes, best first, at most
//! [`MATCHED_MAX`]. Empty when the Release's own fields matched as well, so
//! a client shows it only when the reason isn't on the face of the Release.
//!
//! **Indexes.** The folded forms are stored, as generated columns
//! (`texts.original_folded`, `text_variants.value_folded`,
//! `artists.sort_name_folded`, `release_labels.catalogue_number_code`,
//! `releases.barcode_code`, `release_labels.label_folded`,
//! `releases.genres_folded` and `copies.notes_folded`), each with a trigram
//! index (the `listing_search` and `filter_labels_genres_notes`
//! migrations). Collections and Locations are few, and folded as they are
//! read. Every title is a row of `texts`, so those
//! two text indexes find Media and Track titles too; the hits reach their
//! Medium or Track, and its Release, through the unique `title_id` and
//! `artist_credit_id` columns and the primary keys.
//!
//! **Sorting** always ends with the id, so pages never overlap. Unknown
//! values (no date, no media condition, no Location, no rip state) come last
//! in either direction. Conditions and rip states go from worst to best in
//! ascending order. A title sorts by the form the User is shown, ignoring case:
//! the first of their preferred Variants the title has, else the Original
//! ([`Listing::push_title_key`]). An Artist credit sorts by its
//! Artists' sort names in credit order: by the first Artist's, then the
//! second's (so "A" before "A & B" before "B"), then by date and title.
//! The sort name is one plain string per Artist on purpose: one order holds
//! for everyone, whatever form of the name they see.
//!
//! **Paging** is limit and offset with a total. At a household's scale (a
//! few thousand Copies) the database reads and sorts every match anyway,
//! for the total and for sorts on derived values (relevance, the media
//! condition, the Location path), so keyset paging would save nothing
//! measurable and would cost cursors over composite, computed keys, and the
//! jump to an arbitrary page that a table view has.
//!
//! **Rip state** is the Copy's, its worst Disc's best Rip
//! ([`crate::rips`]), worked out in SQL only when filtered on or sorted by.
//! **Holdings** are the Release's, so `has_holdings` and `media_library_id`
//! are Release filters, in both lists: whether some Media library has a
//! Holding of it, and whether one of those named has. So is `format`: a
//! Release with a Medium of one of the Formats named, and `release_type`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sqlx::{Acquire, Encode, PgConnection, PgPool, Postgres, QueryBuilder, Type};
use utoipa::{IntoParams, ToSchema};

use crate::{
    artist_credits::{self, ArtistCreditId},
    artists::{self, Page},
    auth::User,
    collections,
    condition::{Condition, SleeveCondition},
    copies::{self, CopyKind, CopyPage, GenreCount},
    db,
    error::ApiError,
    formats::Format,
    packaging::{Packaging, Part as ReleasePart, ReleaseStatus},
    release_types::ReleaseType,
    releases::{self, FIELD_MAX_CHARS, ReleaseCopies, ReleaseListSummary, ReleasePage, Track},
    rips::RipState,
    text::{self, Preference, Preferences, Text, TextId},
};

/// The most values one filter takes (`collection_id=1&collection_id=2…`).
pub const VALUES_MAX: usize = 100;

/// How short a search may be, in letters and digits, and still be looked for
/// in catalogue numbers and barcodes: shorter ones would match most of them.
const CODE_MIN_CHARS: usize = 3;

/// How short a search may be, in characters, and still match forms that are
/// merely similar to it. A shorter one has too few trigrams to be similar to
/// anything, and too few for the index to narrow the search down, so it
/// only matches forms that contain it (a two-character Japanese title).
const FUZZY_MIN_CHARS: usize = 3;

/// How alike a word of a search and a form's words are, at least, for the
/// word to count as misspelt rather than absent, when the search is looked
/// for across a title and a credit: the share of its trigrams the form has.
/// Lower than pg_trgm's 0.6, which a whole search is held to, because one
/// slip costs a single word more of its trigrams: `lantrens` has 5 of the 9
/// of `lanterns`, and a wrong letter leaves a word of six 3 of its 7. Above
/// 0.4, where words of four that only begin alike (`mina`, `mika`) pass.
const WORD_SIMILARITY_MIN: f32 = 0.42;

/// How short a word may be, in bytes, and still pick the Releases a search
/// across titles and credits looks at, if it has a longer one: `no` or `of`
/// is in a great many of them, but one kanji (three bytes) in few.
const LEAD_MIN_BYTES: usize = 3;

/// The score, as SQL, of a Release or Copy found by what describes it (a
/// Label, a Genre, a Collection, a Location, notes) and not by its titles,
/// Artists or codes: that of the best form merely similar to the search, and
/// below a title and credit that have it together ([`Search::across`]).
const DESCRIBED_SCORE: &str = "3";

/// The `random_page_cost` a search is planned with, in place of the
/// server's (4 by default, priced for spinning disks). With every Track
/// title's Variants in `text_variants`, PostgreSQL's default costs make a
/// sequential scan look cheaper than the trigram index, because pg_trgm
/// prices `<%` like `=`; but the scan computes the word similarity of every
/// row, some 4 µs each, and on the seed takes 40 to 150 ms where the index
/// takes 1 to 20. A household's database is a few megabytes and stays in
/// memory, where a random page costs about what a sequential one does, and
/// 1.1 is the usual setting for that (or for SSDs). Set for the search's
/// transaction only ([`Listing::start_search`]), not for the server.
const SEARCH_RANDOM_PAGE_COST: &str = "SET LOCAL random_page_cost = 1.1";

/// How many Media and Tracks a Release found by them names in `matched`.
pub const MATCHED_MAX: i64 = 5;

/// Which part of a Release below the Release itself a search matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchedField {
    /// The Medium's title.
    MediumTitle,
    /// The Track's title.
    TrackTitle,
    /// The Track's own Artist credit: a credited Artist's name or sort
    /// name, or the name they are credited as.
    TrackArtistCredit,
}

impl MatchedField {
    fn parse(field: &str) -> Option<Self> {
        match field {
            "medium_title" => Some(Self::MediumTitle),
            "track_title" => Some(Self::TrackTitle),
            "track_artist_credit" => Some(Self::TrackArtistCredit),
            _ => None,
        }
    }
}

/// A Medium or Track that a search found its Release by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SearchMatch {
    /// What of it matched.
    pub field: MatchedField,
    /// The Medium, or the Track's Medium.
    pub medium_id: i64,
    /// Its position in the Release, from 1.
    pub medium_position: i16,
    /// The Medium's title, if it has one.
    pub medium_title: Option<Text>,
    /// The Track, with its own Artist credit if it has one; `null` when the
    /// Medium's title matched.
    pub track: Option<Track>,
}

/// Where an `artist_id` filter looks for its Artists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArtistRole {
    /// In the Release's own Artist credit.
    #[default]
    Release,
    /// In a Track's Artist credit and not in the Release's own: the
    /// Releases the Artist appears on, such as compilations and guest
    /// spots.
    Track,
}

/// How to order a list of Releases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ReleaseSort)]
pub enum ReleaseSort {
    /// Best matches first when searching, otherwise by title. Always best
    /// first, whatever the order.
    #[default]
    Relevance,
    /// By the title in the form the User is shown (their display
    /// preferences' pick, else the Original), ignoring case.
    Title,
    /// By the Artist credit's sort names, in credit order; then by date and
    /// title.
    Artist,
    /// By date, unknown dates last; then by title.
    Date,
    /// By when it was added to Discurator.
    CreatedAt,
    /// By Original date, unknown ones last; then by title (#878).
    OriginalDate,
    /// By Packaging's name, unset last; then by title (#878).
    Packaging,
    /// By country code, unset last; then by title. Since 1.10, as those
    /// below.
    Country,
    /// By release status's name, unset last; then by title.
    Status,
    /// By how many Copies it has in the Collections `collection_id` names,
    /// or in every one the User may see (`copies.count`); then by title.
    Copies,
    /// By the best rip state among those Copies (`copies.rip_state`), worst
    /// first in ascending order (`not_ripped`, `suspect`, `secure`,
    /// `accurate`), Releases without one last; then by title.
    RipState,
}

/// How to order a list of Copies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = CopySort)]
pub enum CopySort {
    /// Best matches first when searching, otherwise by title. Always best
    /// first, whatever the order.
    #[default]
    Relevance,
    /// By the Release's title in the form the User is shown (their display
    /// preferences' pick, else the Original), ignoring case.
    Title,
    /// By the Release's Artist credit's sort names, in credit order; then
    /// by date and title.
    Artist,
    /// By the Release's date, unknown dates last; then by title.
    Date,
    /// By when the Copy was added.
    CreatedAt,
    /// By the media condition (the worst Disc's), worst first in
    /// ascending order, Copies not graded last; then by title.
    MediaCondition,
    /// By the Location's path from the top (by name, ignoring case, level
    /// by level), Copies without one last; then by title.
    Location,
    /// By the Collection's name, ignoring case; then by title. Since 1.10,
    /// as those below.
    Collection,
    /// By the sleeve condition, worst first in ascending order. After the
    /// grades, in either order, come `Generic`, `No Cover` and the Copies
    /// without one; then by title.
    SleeveCondition,
    /// By kind, its name: `digital` before `physical` in ascending order;
    /// then by title.
    Kind,
    /// By the rip state, worst first in ascending order (`not_ripped`,
    /// `suspect`, `secure`, `accurate`), Digital Copies, which have none,
    /// last; then by title.
    RipState,
}

/// Ascending or descending.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SortOrder)]
pub enum Order {
    #[default]
    Asc,
    Desc,
}

impl Order {
    pub(crate) fn sql(self) -> &'static str {
        match self {
            Self::Asc => " ASC",
            Self::Desc => " DESC",
        }
    }
}

/// Which Releases to list, and in what order. Every filter given must hold;
/// a filter given several times (`genre=Rock&genre=Pop`) holds for any of
/// its values.
#[derive(Debug, Default, Clone, Deserialize, IntoParams, ToSchema)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ReleaseListParams {
    /// Search the title (its Original and every Variant), the Media's and
    /// Tracks' titles (likewise), the Artists credited on the Release or on
    /// a Track (their names likewise, their sort names, and the names they
    /// are credited as), the catalogue number and the barcode, ignoring case
    /// and accents. Fuzzy: a form that contains the search or is similar to
    /// it word by word matches. Also the Labels' names and the Genres, where
    /// they contain the search; those come after the titles, Artists and
    /// codes that do (since 1.10). So does a Release with each of several
    /// words in its own title or its Artist credit, in any order: a title
    /// and an artist typed together. Best matches first; at the same match,
    /// the Release's own fields before its Media's and Tracks'. Each
    /// Release then says in `matched` which Media and Tracks found it. At
    /// most 200 characters.
    #[param(example = "hatsukoi")]
    pub q: Option<String>,
    /// `relevance` by default: best matches first when searching, and by
    /// title otherwise.
    pub sort: Option<ReleaseSort>,
    /// `asc` by default. Doesn't apply to `relevance`, which is always best
    /// first.
    pub order: Option<Order>,
    /// How many to return: 1 to 200, 50 by default.
    #[param(minimum = 1, maximum = 200)]
    pub limit: Option<i64>,
    /// How many to skip, for the following pages. 0 by default.
    #[param(minimum = 0)]
    pub offset: Option<i64>,
    /// Releases with this genre among theirs, ignoring case. Repeat for any
    /// of several.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["Pop"]))]
    pub genre: Vec<String>,
    /// Releases from this country, an ISO 3166-1 alpha-2 code (or `XE`,
    /// `XW`…). Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["JP"]))]
    pub country: Vec<String>,
    /// Releases from this year or later. Releases without a date are left
    /// out.
    #[param(minimum = 1, maximum = 9999, example = 1990)]
    pub year_min: Option<i32>,
    /// Releases from this year or earlier. Releases without a date are left
    /// out.
    #[param(minimum = 1, maximum = 9999, example = 1999)]
    pub year_max: Option<i32>,
    /// Releases on this label, ignoring case: any of their Labels.
    pub label: Option<String>,
    /// Releases with this catalogue number, ignoring case, spaces and
    /// punctuation (`toct 24065` is `TOCT-24065`): any of their Labels'.
    /// `q` finds partial ones.
    #[param(example = "TOCT-24065")]
    pub catalogue_number: Option<String>,
    /// Releases with this barcode, ignoring spaces and punctuation.
    #[param(example = "4988006123456")]
    pub barcode: Option<String>,
    /// Releases credited to this Artist, alone or with others. Repeat for
    /// any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub artist_id: Vec<i64>,
    /// Where `artist_id` looks: `release` (the default) for the Release's
    /// own Artist credit, `track` for Releases where a Track's credit names
    /// the Artist and the Release's own doesn't. With `track`, each Release
    /// says in `matched` which of its Tracks credit the Artist, after what a
    /// search found. Needs `artist_id`.
    pub artist_role: Option<ArtistRole>,
    /// Releases with a Copy in this Collection. Repeat for any of several.
    /// One the User may not see, or that doesn't exist, holds nothing.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub collection_id: Vec<i64>,
    /// `true` for only Releases linked to a Discogs release, `false` for
    /// only those that aren't.
    pub has_discogs: Option<bool>,
    /// `true` for only Releases linked to a MusicBrainz release, `false`
    /// for only those that aren't.
    pub has_musicbrainz: Option<bool>,
    /// `true` for only Releases some Media library has a Holding of,
    /// `false` for only those none has.
    pub has_holdings: Option<bool>,
    /// Releases this Media library has a Holding of. Repeat for any of
    /// several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub media_library_id: Vec<i64>,
    /// Releases with a Medium of this Format. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub format: Vec<Format>,
    /// Releases of this type. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub release_type: Vec<ReleaseType>,
    /// Releases in this Packaging (#878). Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub packaging: Vec<Packaging>,
    /// `true` for Releases whose Packaging isn't set, alone or besides those
    /// `packaging` names (unlike `none`, a Release published without
    /// packaging).
    pub packaging_unset: Option<bool>,
    /// Releases of this release status. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub status: Vec<ReleaseStatus>,
    /// `true` for Releases whose release status isn't set, alone or besides
    /// those `status` names.
    pub status_unset: Option<bool>,
    /// Releases that come with this, an obi or a slipcase. Repeat for any of
    /// several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub comes_with: Vec<ReleasePart>,
    /// `true` for Releases that come with nothing, alone or besides those
    /// `comes_with` names.
    pub comes_with_nothing: Option<bool>,
    /// `true` for only Releases with a ripped Copy (one with a Rip of every
    /// Disc, whatever its Verdict), `false` for only those without one: in
    /// the Collections `collection_id` names, or in every Collection the
    /// User may see.
    pub has_ripped_copy: Option<bool>,
}

/// Which Copies to list, and in what order: those in the Collections the
/// signed-in User may see. Every filter given must hold; a filter given
/// several times (`collection_id=1&collection_id=2`) holds for any of its
/// values. The Release filters are the Release list's.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct CopyListParams {
    /// Search the Copy's Release, as the Release list's `q` does, and the
    /// Copy's own Collection, Location (and those above it) and notes, where
    /// they contain the search, ignoring case and accents (since 1.10). At
    /// most 200 characters.
    #[param(example = "hatsukoi")]
    pub q: Option<String>,
    /// `relevance` by default: best matches first when searching, and by
    /// title otherwise.
    pub sort: Option<CopySort>,
    /// `asc` by default. Doesn't apply to `relevance`, which is always best
    /// first.
    pub order: Option<Order>,
    /// How many to return: 1 to 200, 50 by default.
    #[param(minimum = 1, maximum = 200)]
    pub limit: Option<i64>,
    /// How many to skip, for the following pages. 0 by default.
    #[param(minimum = 0)]
    pub offset: Option<i64>,
    /// Copies in this Collection. Repeat for any of several. Left out,
    /// every Collection the User may see; one they may not see, or that
    /// doesn't exist, holds nothing.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub collection_id: Vec<i64>,
    /// Copies in this Location, and (unless `sub_locations` is `false`) in
    /// every Location under it. Repeat for any of several. One that doesn't
    /// exist holds nothing.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub location_id: Vec<i64>,
    /// `false` to take `location_id` as that Location alone, without the
    /// Locations under it. `true` by default.
    pub sub_locations: Option<bool>,
    /// `true` for only Copies kept in a Location, `false` for only those
    /// that aren't.
    pub has_location: Option<bool>,
    /// `physical` or `digital` Copies only. Repeat for either.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub kind: Vec<CopyKind>,
    /// Copies whose media condition (their worst Disc's) is this or
    /// better. Copies not graded, which includes any with an ungraded
    /// Disc, are left out.
    pub media_condition_min: Option<Condition>,
    /// Copies whose media condition is this or worse. Copies not graded
    /// are left out.
    pub media_condition_max: Option<Condition>,
    /// `true` for only Copies whose media condition is graded (every Disc
    /// is), `false` for only physical ones not graded: the Copies to grade.
    pub media_graded: Option<bool>,
    /// Copies whose sleeve is graded this or better. Ungraded sleeves,
    /// `Generic` and `No Cover` are left out.
    pub sleeve_condition_min: Option<Condition>,
    /// Copies whose sleeve is graded this or worse. Ungraded sleeves,
    /// `Generic` and `No Cover` are left out.
    pub sleeve_condition_max: Option<Condition>,
    /// Copies whose sleeve condition is exactly this, such as `Generic` or
    /// `No Cover`. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub sleeve_condition: Vec<SleeveCondition>,
    /// Copies whose rip state is this: their worst Disc's best Rip, so
    /// `accurate` is every Disc ripped Accurate, and `not_ripped` is any
    /// Disc without a Rip. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["not_ripped", "suspect"]))]
    pub rip_state: Vec<RipState>,
    /// Copies missing this part, one their Release comes with: `obi` or
    /// `slipcase` (#864). Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["obi"]))]
    pub missing_part: Vec<ReleasePart>,
    /// As for Releases.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["Pop"]))]
    pub genre: Vec<String>,
    /// As for Releases.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["JP"]))]
    pub country: Vec<String>,
    /// As for Releases.
    #[param(minimum = 1, maximum = 9999, example = 1990)]
    pub year_min: Option<i32>,
    /// As for Releases.
    #[param(minimum = 1, maximum = 9999, example = 1999)]
    pub year_max: Option<i32>,
    /// As for Releases.
    pub label: Option<String>,
    /// As for Releases.
    #[param(example = "TOCT-24065")]
    pub catalogue_number: Option<String>,
    /// As for Releases.
    #[param(example = "4988006123456")]
    pub barcode: Option<String>,
    /// As for Releases.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub artist_id: Vec<i64>,
    /// As for Releases: with `track`, each Copy's Release says in `matched`
    /// which of its Tracks credit the Artist.
    pub artist_role: Option<ArtistRole>,
    /// As for Releases.
    pub has_discogs: Option<bool>,
    /// As for Releases.
    pub has_musicbrainz: Option<bool>,
    /// As for Releases: the Copy's Release.
    pub has_holdings: Option<bool>,
    /// As for Releases: the Copy's Release.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub media_library_id: Vec<i64>,
    /// As for Releases: the Copy's Release has a Medium of this Format.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub format: Vec<Format>,
    /// As for Releases: the Copy's Release is of this type.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub release_type: Vec<ReleaseType>,
    /// Releases in this Packaging (#878). Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub packaging: Vec<Packaging>,
    /// `true` for Releases whose Packaging isn't set, alone or besides those
    /// `packaging` names (unlike `none`, a Release published without
    /// packaging).
    pub packaging_unset: Option<bool>,
    /// Releases of this release status. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub status: Vec<ReleaseStatus>,
    /// `true` for Releases whose release status isn't set, alone or besides
    /// those `status` names.
    pub status_unset: Option<bool>,
    /// Releases that come with this, an obi or a slipcase. Repeat for any of
    /// several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub comes_with: Vec<ReleasePart>,
    /// `true` for Releases that come with nothing, alone or besides those
    /// `comes_with` names.
    pub comes_with_nothing: Option<bool>,
}

// --- Filters, checked ---

/// The filters on Release fields, which both lists have.
#[derive(Debug, Default)]
pub struct ReleaseFilter {
    /// Lower case.
    genres: Vec<String>,
    /// Upper case.
    countries: Vec<String>,
    /// Four digits each, as `releases.date` starts.
    year_min: Option<String>,
    year_max: Option<String>,
    label: Option<String>,
    catalogue_number: Option<String>,
    barcode: Option<String>,
    artist_ids: Vec<i64>,
    /// Where `artist_ids` are looked for.
    artist_role: ArtistRole,
    has_discogs: Option<bool>,
    has_musicbrainz: Option<bool>,
    /// Whether some Media library has a Holding of the Release.
    has_holdings: Option<bool>,
    /// The Media libraries one of which has a Holding of the Release.
    media_libraries: Vec<i64>,
    /// The Formats one of which a Medium of the Release has.
    formats: Vec<Format>,
    /// The Release's type, one of these.
    release_types: Vec<ReleaseType>,
    /// Its Packaging, one of these, or (with `packaging_unset`) none set.
    packagings: Vec<Packaging>,
    packaging_unset: bool,
    /// Its release status, one of these, or (with `status_unset`) none.
    statuses: Vec<ReleaseStatus>,
    status_unset: bool,
    /// What it comes with, one of these, or (with `comes_with_nothing`)
    /// nothing.
    comes_with: Vec<ReleasePart>,
    comes_with_nothing: bool,
    /// The Collections one of which has a Copy of the Release, for the
    /// Release list: those asked for that the User may see.
    collections: Option<Vec<i64>>,
    /// Whether one of the Release's Copies in `scope` is ripped.
    has_ripped_copy: Option<bool>,
    /// The Collections the Release list counts Copies in: `collections`, or
    /// every one the User may see.
    scope: Vec<i64>,
}

/// SQL: whether the Copy `c` is ripped: it has a CD Disc, and each CD Disc a
/// Rip. Discs of other Formats can't be ripped, and missing ones don't count
/// (#506).
const COPY_RIPPED: &str = "EXISTS (SELECT 1 FROM discs d \
     JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd' \
     WHERE d.copy_id = c.id AND NOT d.missing) \
     AND NOT EXISTS (SELECT 1 FROM discs d \
     JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd' \
     WHERE d.copy_id = c.id AND NOT d.missing \
     AND NOT EXISTS (SELECT 1 FROM rips x WHERE x.disc_id = d.id))";

/// SQL: each Copy's rip state, as text, by `copy_id`, of those with a CD
/// Disc that isn't missing. [`Listing::push_from_where`] says how.
const COPY_RIP_STATES: &str = "SELECT d.copy_id, CASE WHEN count(*) = count(b.best) \
     THEN max(b.best)::text ELSE 'not_ripped' END AS state \
     FROM discs d JOIN media m ON m.id = d.medium_id AND m.format = 'cd' \
     LEFT JOIN (SELECT disc_id, min(verdict) AS best FROM rips GROUP BY disc_id) b \
     ON b.disc_id = d.id WHERE NOT d.missing GROUP BY d.copy_id";

impl ReleaseFilter {
    /// The Artists whose Track credits `matched` names, when it does.
    fn crediting_artists(&self) -> Option<&[i64]> {
        (self.artist_role == ArtistRole::Track && !self.artist_ids.is_empty())
            .then_some(self.artist_ids.as_slice())
    }
}

/// The filters on a Copy's own fields.
#[derive(Debug, Default)]
pub struct CopyFilter {
    /// The Collections to list from: those asked for that the User may
    /// see, or every one they may see.
    collections: Vec<i64>,
    locations: Vec<i64>,
    sub_locations: bool,
    has_location: Option<bool>,
    kinds: Vec<CopyKind>,
    media_condition_min: Option<Condition>,
    media_condition_max: Option<Condition>,
    media_graded: Option<bool>,
    sleeve_condition_min: Option<SleeveCondition>,
    sleeve_condition_max: Option<SleeveCondition>,
    sleeve_conditions: Vec<SleeveCondition>,
    /// The Copy's rip state, any of these.
    rip_states: Vec<RipState>,
    /// Missing any of these parts its Release comes with.
    missing_parts: Vec<ReleasePart>,
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn many<T>(values: Vec<T>, what: &str) -> Result<Vec<T>, ApiError> {
    if values.len() > VALUES_MAX {
        return Err(bad(format!("{what} is given more than {VALUES_MAX} times")));
    }
    Ok(values)
}

/// A plain-text filter value, normalised as stored values are; `None` when
/// blank.
fn plain(value: Option<&str>, what: &str) -> Result<Option<String>, ApiError> {
    let Some(value) = value.and_then(text::normalise) else {
        return Ok(None);
    };
    if value.chars().count() > FIELD_MAX_CHARS {
        return Err(bad(format!(
            "the {what} is longer than {FIELD_MAX_CHARS} characters"
        )));
    }
    Ok(Some(value))
}

fn year(value: Option<i32>, what: &str) -> Result<Option<String>, ApiError> {
    match value {
        None => Ok(None),
        Some(year @ 1..=9999) => Ok(Some(format!("{year:04}"))),
        Some(_) => Err(bad(format!("{what} is a year from 1 to 9999"))),
    }
}

/// The parts of the Release filters both parameter lists have.
struct ReleaseFields {
    packaging: Vec<Packaging>,
    packaging_unset: Option<bool>,
    status: Vec<ReleaseStatus>,
    status_unset: Option<bool>,
    comes_with: Vec<ReleasePart>,
    comes_with_nothing: Option<bool>,
    genre: Vec<String>,
    country: Vec<String>,
    year_min: Option<i32>,
    year_max: Option<i32>,
    label: Option<String>,
    catalogue_number: Option<String>,
    barcode: Option<String>,
    artist_id: Vec<i64>,
    artist_role: Option<ArtistRole>,
    has_discogs: Option<bool>,
    has_musicbrainz: Option<bool>,
    has_holdings: Option<bool>,
    media_library_id: Vec<i64>,
    format: Vec<Format>,
    release_type: Vec<ReleaseType>,
}

impl ReleaseFilter {
    fn new(fields: ReleaseFields) -> Result<Self, ApiError> {
        if fields.artist_role.is_some() && fields.artist_id.is_empty() {
            return Err(bad("artist_role needs an artist_id to look for"));
        }
        let mut genres = Vec::new();
        for genre in many(fields.genre, "genre")? {
            if let Some(genre) = plain(Some(&genre), "Genre")? {
                genres.push(genre.to_lowercase());
            }
        }
        let mut countries = Vec::new();
        for country in many(fields.country, "country")? {
            let country = country.trim().to_ascii_uppercase();
            if country.is_empty() {
                continue;
            }
            if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(bad(format!(
                    "{country:?} isn't an ISO 3166-1 alpha-2 country code"
                )));
            }
            countries.push(country);
        }
        if let (Some(min), Some(max)) = (fields.year_min, fields.year_max)
            && min > max
        {
            return Err(bad("the first year is after the last"));
        }
        Ok(Self {
            genres,
            countries,
            year_min: year(fields.year_min, "year_min")?,
            year_max: year(fields.year_max, "year_max")?,
            label: plain(fields.label.as_deref(), "Label")?,
            catalogue_number: plain(fields.catalogue_number.as_deref(), "catalogue number")?,
            barcode: plain(fields.barcode.as_deref(), "barcode")?,
            artist_ids: many(fields.artist_id, "artist_id")?,
            artist_role: fields.artist_role.unwrap_or_default(),
            has_discogs: fields.has_discogs,
            has_musicbrainz: fields.has_musicbrainz,
            has_holdings: fields.has_holdings,
            media_libraries: many(fields.media_library_id, "media_library_id")?,
            formats: many(fields.format, "format")?,
            release_types: many(fields.release_type, "release_type")?,
            packagings: many(fields.packaging, "packaging")?,
            packaging_unset: fields.packaging_unset == Some(true),
            statuses: many(fields.status, "status")?,
            status_unset: fields.status_unset == Some(true),
            comes_with: many(fields.comes_with, "comes_with")?,
            comes_with_nothing: fields.comes_with_nothing == Some(true),
            collections: None,
            has_ripped_copy: None,
            scope: Vec::new(),
        })
    }
}

fn range<T: PartialOrd>(min: Option<T>, max: Option<T>, what: &str) -> Result<(), ApiError> {
    match (min, max) {
        (Some(min), Some(max)) if min > max => {
            Err(bad(format!("{what}_min is better than {what}_max")))
        }
        _ => Ok(()),
    }
}

// --- Search ---

/// A search, folded as the indexes have the forms it is compared with.
/// Artist search ([`artists::search`]) uses it too.
pub(crate) struct Search {
    /// The query as `search_fold` has it.
    pub(crate) folded: String,
    /// Forms containing it.
    pub(crate) contains: String,
    /// Forms starting with it.
    starts: String,
    /// Whether forms merely similar to it match too.
    fuzzy: bool,
    /// The query as `search_code` has it, and patterns as above, if it is
    /// long enough to look for in catalogue numbers and barcodes.
    code: Option<(String, String, String)>,
    /// Its words, if it has several, to look for across a Release's title
    /// and Artist credit.
    words: Option<Words>,
}

/// The words of a search of several, folded, each once.
#[derive(Debug, PartialEq, Eq)]
struct Words {
    words: Vec<String>,
    /// Forms containing each.
    contains: Vec<String>,
    /// Forms containing one of the two longest, one of which a Release has
    /// to have as typed. Twice the same when only one is long enough.
    leads: [String; 2],
}

impl Words {
    /// The words of `folded`, or `None` if it has fewer than two. The
    /// punctuation around them is left out, and so is a word of nothing
    /// else (`Title - Artist`).
    fn of(folded: &str) -> Option<Self> {
        let mut words: Vec<String> = Vec::new();
        for word in folded.split_whitespace() {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            if !word.is_empty() && !words.iter().any(|had| had == word) {
                words.push(word.to_owned());
            }
        }
        if words.len() < 2 {
            return None;
        }
        // By bytes, so that a short Japanese word, which says more than a
        // Latin one of its length, counts for more. The sort is stable.
        let mut longest: Vec<&String> = words.iter().collect();
        longest.sort_by_key(|word| std::cmp::Reverse(word.len()));
        let second = if longest[1].len() >= LEAD_MIN_BYTES {
            longest[1]
        } else {
            longest[0]
        };
        let leads = [containing(longest[0]), containing(second)];
        Some(Self {
            contains: words.iter().map(|word| containing(word)).collect(),
            leads,
            words,
        })
    }
}

/// The pattern of the forms that contain `value`.
fn containing(value: &str) -> String {
    format!("%{}%", db::escape_like(value))
}

/// The Releases a search finds by its title and its Artist credit together,
/// with their scores.
#[derive(Default)]
struct Across {
    release_ids: Vec<i64>,
    scores: Vec<f32>,
}

impl Search {
    /// The search `query` asks for, or `None` for a blank one. `BadRequest`
    /// for one longer than [`artists::QUERY_MAX_CHARS`].
    pub(crate) async fn new(
        db: &mut PgConnection,
        query: Option<&str>,
    ) -> Result<Option<Self>, ApiError> {
        let Some(query) = query.and_then(text::normalise) else {
            return Ok(None);
        };
        if query.chars().count() > artists::QUERY_MAX_CHARS {
            return Err(bad(format!(
                "the search is longer than {} characters",
                artists::QUERY_MAX_CHARS
            )));
        }
        // Folded by the database, so it is folded exactly as the indexed
        // forms are.
        let folded = sqlx::query!(
            r#"SELECT search_fold($1) AS "fold!", search_code($1) AS "code!""#,
            query,
        )
        .fetch_one(db)
        .await?;
        // Escaped after folding, in case folding makes a wildcard of
        // something ('％' is '%').
        let patterns = |value: &str| {
            let escaped = db::escape_like(value);
            (format!("%{escaped}%"), format!("{escaped}%"))
        };
        let (contains, starts) = patterns(&folded.fold);
        let code = (folded.code.chars().count() >= CODE_MIN_CHARS).then(|| {
            let (contains, starts) = patterns(&folded.code);
            (folded.code, contains, starts)
        });
        Ok(Some(Self {
            fuzzy: folded.fold.chars().count() >= FUZZY_MIN_CHARS,
            words: Words::of(&folded.fold),
            folded: folded.fold,
            contains,
            starts,
            code,
        }))
    }

    /// The Releases that have each of the search's words in their own title
    /// or their own Artist credit, and no one form with all of them, scored
    /// from 3.1 to 3.9 by how like the words are. None for a search of one
    /// word. Asked once for a request, before the list's own queries, which
    /// take the answer as it is ([`push_hits`]).
    ///
    /// The Releases with one of the two longest words come first, through
    /// the text indexes, and only their forms are compared with every word.
    /// The subqueries are arrays on purpose: PostgreSQL can't tell how few
    /// rows a word finds, and for an array it reaches them by their indexes,
    /// where a join would have it read every text.
    async fn across(&self, db: &mut PgConnection) -> sqlx::Result<Across> {
        let Some(words) = &self.words else {
            return Ok(Across::default());
        };
        let rows = sqlx::query!(
            r#"
            WITH lead_texts (id) AS MATERIALIZED (
                SELECT t.id FROM texts t
                WHERE t.original_folded LIKE $3 OR t.original_folded LIKE $4
                UNION ALL
                SELECT v.text_id FROM text_variants v
                WHERE v.value_folded LIKE $3 OR v.value_folded LIKE $4
            ), lead_artists (id) AS MATERIALIZED (
                SELECT a.id FROM artists a
                WHERE a.name_id = ANY (ARRAY(SELECT id FROM lead_texts))
                   OR a.sort_name_folded LIKE $3 OR a.sort_name_folded LIKE $4
            ), looked_at (release_id, title_id, credit_id) AS MATERIALIZED (
                SELECT r.id, r.title_id, r.artist_credit_id FROM releases r
                WHERE r.title_id = ANY (ARRAY(SELECT id FROM lead_texts))
                   OR r.artist_credit_id = ANY (ARRAY(
                       SELECT e.credit_id FROM artist_credit_entries e
                       WHERE e.artist_id = ANY (ARRAY(SELECT id FROM lead_artists))
                          OR e.credited_name_id = ANY (ARRAY(SELECT id FROM lead_texts))))
            ), entries (release_id, name_id, credited_name_id, sort_name) AS MATERIALIZED (
                SELECT l.release_id, a.name_id, e.credited_name_id, a.sort_name_folded
                FROM looked_at l JOIN artist_credit_entries e ON e.credit_id = l.credit_id
                JOIN artists a ON a.id = e.artist_id
            ), own_texts (release_id, text_id) AS MATERIALIZED (
                SELECT release_id, title_id FROM looked_at
                UNION ALL
                SELECT release_id, name_id FROM entries
                UNION ALL
                SELECT release_id, credited_name_id FROM entries
                WHERE credited_name_id IS NOT NULL
            ), forms (release_id, form) AS MATERIALIZED (
                SELECT o.release_id, t.original_folded
                FROM own_texts o JOIN texts t ON t.id = o.text_id
                UNION ALL
                SELECT o.release_id, v.value_folded
                FROM own_texts o JOIN text_variants v ON v.text_id = o.text_id
                UNION ALL
                SELECT release_id, sort_name FROM entries
            ), compared (form, n, score) AS MATERIALIZED (
                SELECT f.form, w.n,
                       CASE WHEN f.form LIKE w.contains THEN 1
                            WHEN char_length(w.word) >= $5 THEN word_similarity(w.word, f.form)
                            ELSE 0 END
                FROM (SELECT DISTINCT form FROM forms) f
                CROSS JOIN unnest($1::text[], $2::text[])
                    WITH ORDINALITY AS w (word, contains, n)
            ), found (form, n, score, words) AS (
                SELECT form, n, score, count(*) OVER (PARTITION BY form)
                FROM compared WHERE score >= $6
            ), best (release_id, score, words) AS (
                SELECT f.release_id, max(w.score), max(w.words)
                FROM forms f JOIN found w ON w.form = f.form
                GROUP BY f.release_id, w.n
            )
            SELECT release_id AS "release_id!", (3.1 + 0.8 * avg(score))::real AS "score!"
            FROM best
            GROUP BY release_id
            HAVING count(*) = cardinality($1::text[]) AND max(words) < cardinality($1::text[])
            "#,
            &words.words,
            &words.contains,
            words.leads[0],
            words.leads[1],
            FUZZY_MIN_CHARS as i32,
            WORD_SIMILARITY_MIN,
        )
        .fetch_all(db)
        .await?;
        Ok(Across {
            release_ids: rows.iter().map(|row| row.release_id).collect(),
            scores: rows.iter().map(|row| row.score).collect(),
        })
    }
}

// --- Building the queries ---

/// A query being built from fixed SQL and bound values. Only `&'static str`
/// can be pushed as SQL, so nothing a client sends can become SQL.
struct Sql(QueryBuilder<Postgres>);

impl Sql {
    fn new() -> Self {
        Self(QueryBuilder::new(""))
    }

    fn push(&mut self, sql: &'static str) -> &mut Self {
        self.0.push(sql);
        self
    }

    fn bind<'t, T: Encode<'t, Postgres> + Type<Postgres>>(&mut self, value: T) -> &mut Self {
        self.0.push_bind(value);
        self
    }
}

/// What to sort by, for either list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Relevance,
    Title,
    Artist,
    Date,
    CreatedAt,
    MediaCondition,
    Location,
    OriginalDate,
    Packaging,
    Country,
    Status,
    Copies,
    /// A Copy's own, or the best among a Release's Copies.
    RipState,
    Collection,
    SleeveCondition,
    Kind,
}

impl From<ReleaseSort> for Key {
    fn from(sort: ReleaseSort) -> Self {
        match sort {
            ReleaseSort::Relevance => Self::Relevance,
            ReleaseSort::Title => Self::Title,
            ReleaseSort::Artist => Self::Artist,
            ReleaseSort::Date => Self::Date,
            ReleaseSort::CreatedAt => Self::CreatedAt,
            ReleaseSort::OriginalDate => Self::OriginalDate,
            ReleaseSort::Packaging => Self::Packaging,
            ReleaseSort::Country => Self::Country,
            ReleaseSort::Status => Self::Status,
            ReleaseSort::Copies => Self::Copies,
            ReleaseSort::RipState => Self::RipState,
        }
    }
}

impl From<CopySort> for Key {
    fn from(sort: CopySort) -> Self {
        match sort {
            CopySort::Relevance => Self::Relevance,
            CopySort::Title => Self::Title,
            CopySort::Artist => Self::Artist,
            CopySort::Date => Self::Date,
            CopySort::CreatedAt => Self::CreatedAt,
            CopySort::MediaCondition => Self::MediaCondition,
            CopySort::Location => Self::Location,
            CopySort::Collection => Self::Collection,
            CopySort::SleeveCondition => Self::SleeveCondition,
            CopySort::Kind => Self::Kind,
            CopySort::RipState => Self::RipState,
        }
    }
}

/// One list request, checked: what to list, filtered, searched and sorted
/// how. Builds both of its queries.
struct Listing {
    search: Option<Search>,
    /// What the search finds across titles and credits, once
    /// [`Listing::start_search`] has asked.
    across: Across,
    release: ReleaseFilter,
    /// The Copy filters for the Copy list, `None` for the Release list.
    copies: Option<CopyFilter>,
    key: Key,
    order: Order,
    /// The Variant tags the User's display preferences pick a title's form
    /// from, best first (`Preferences::rank`). Empty, titles sort by their
    /// Original.
    title_tags: Vec<String>,
}

/// Which query of the two to build.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The page's ids, sorted.
    Page,
    /// How many match.
    Total,
}

impl Listing {
    /// Prepares the transaction `db` is in for the search, if there is one:
    /// before any of the list's queries, plans them as searches are, with
    /// [`SEARCH_RANDOM_PAGE_COST`], and finds the Releases it matches
    /// across their title and credit.
    async fn start_search(&mut self, db: &mut PgConnection) -> sqlx::Result<()> {
        if let Some(search) = &self.search {
            sqlx::raw_sql(SEARCH_RANDOM_PAGE_COST)
                .execute(&mut *db)
                .await?;
            self.across = search.across(db).await?;
        }
        Ok(())
    }

    /// `r.id` or `c.id`: what the list is of.
    fn id(&self) -> &'static str {
        if self.copies.is_some() {
            "c.id"
        } else {
            "r.id"
        }
    }

    fn needs_media_condition(&self, part: Part) -> bool {
        self.copies.as_ref().is_some_and(|filter| {
            filter.media_condition_min.is_some()
                || filter.media_condition_max.is_some()
                || filter.media_graded.is_some()
        }) || (part == Part::Page && self.key == Key::MediaCondition)
    }

    fn needs_rip_state(&self, part: Part) -> bool {
        self.copies.as_ref().is_some_and(|filter| {
            !filter.rip_states.is_empty() || (part == Part::Page && self.key == Key::RipState)
        })
    }

    fn needs_located(&self) -> bool {
        self.copies
            .as_ref()
            .is_some_and(|filter| filter.sub_locations && !filter.locations.is_empty())
    }

    /// The query for `part`, after `prefix` (`EXPLAIN …`, or nothing).
    fn query(&self, prefix: &'static str, part: Part, page: Page) -> Sql {
        let mut sql = Sql::new();
        sql.push(prefix);
        self.push_ctes(&mut sql, part);
        match part {
            Part::Page => sql.push("SELECT ").push(self.id()),
            Part::Total => sql.push("SELECT count(*)"),
        };
        self.push_from_where(&mut sql, part);
        if part == Part::Page {
            self.push_order(&mut sql);
            sql.push(" LIMIT ")
                .bind(page.limit)
                .push(" OFFSET ")
                .bind(page.offset);
        }
        sql
    }

    /// The query, after `prefix`, for the Media and Tracks that found the
    /// Releases `release_ids` (see [`SearchMatch`]): `(release_id,
    /// medium_id, track_id, field)`, best first within each Release, at
    /// most [`MATCHED_MAX`] each. Those that rank the Release no better
    /// than its own fields are left out. `None` when not searching.
    fn matches_query(&self, prefix: &'static str, release_ids: &[i64]) -> Option<Sql> {
        let search = self.search.as_ref()?;
        let mut sql = Sql::new();
        sql.push(prefix).push("WITH ");
        push_search_ctes(&mut sql, search, &self.across);
        // One row per Medium or Track and field, whichever form matched
        // best; `own` is the Release's own best, from its rows without a
        // Medium.
        sql.push(
            " SELECT release_id, medium_id, track_id, field FROM (\
                 SELECT g.release_id, g.medium_id, g.track_id, g.field, row_number() OVER (\
                     PARTITION BY g.release_id \
                     ORDER BY g.score DESC, m.position, tr.position NULLS FIRST, g.field) AS n \
                 FROM (\
                     SELECT release_id, medium_id, track_id, field, max(score) AS score, \
                            max(max(score) FILTER (WHERE medium_id IS NULL)) \
                                OVER (PARTITION BY release_id) AS own \
                     FROM hits WHERE release_id = ANY (",
        )
        .bind(release_ids.to_vec())
        .push(
            ") GROUP BY release_id, medium_id, track_id, field) g \
                 JOIN media m ON m.id = g.medium_id \
                 LEFT JOIN tracks tr ON tr.id = g.track_id \
                 WHERE g.own IS NULL OR g.score > g.own\
             ) ranked WHERE n <= ",
        )
        .bind(MATCHED_MAX)
        .push(" ORDER BY release_id, n");
        Some(sql)
    }

    fn push_ctes(&self, sql: &mut Sql, part: Part) {
        let mut first = true;
        let mut cte = |sql: &mut Sql, head: &'static str| {
            sql.push(if first { "WITH RECURSIVE " } else { ", " })
                .push(head);
            first = false;
        };
        if let Some(search) = &self.search {
            cte(sql, "");
            push_search_ctes(sql, search, &self.across);
            match &self.copies {
                None => {
                    sql.push(
                        ", matched (release_id, score) AS (\
                         SELECT release_id, max(score) FROM hits GROUP BY release_id)",
                    );
                }
                Some(filter) => push_copy_matches(sql, search, filter),
            }
        }
        if self.needs_located() {
            let filter = self.copies.as_ref().expect("a Copy list");
            cte(
                sql,
                "located (id) AS (SELECT id FROM locations WHERE id = ANY (",
            );
            sql.bind(filter.locations.clone())
                .push(") UNION SELECT l.id FROM locations l JOIN located s ON l.parent_id = s.id)");
        }
        if part == Part::Page && self.key == Key::Location {
            cte(
                sql,
                "paths (id, path) AS (\
                     SELECT id, ARRAY[lower(name)] FROM locations WHERE parent_id IS NULL \
                     UNION ALL \
                     SELECT l.id, p.path || lower(l.name) \
                     FROM locations l JOIN paths p ON l.parent_id = p.id)",
            );
        }
        if !first {
            sql.push(" ");
        }
    }

    fn push_from_where(&self, sql: &mut Sql, part: Part) {
        if self.copies.is_some() {
            sql.push(" FROM copies c JOIN releases r ON r.id = c.release_id");
        } else {
            sql.push(" FROM releases r");
        }
        if part == Part::Page {
            sql.push(" JOIN texts t ON t.id = r.title_id");
        }
        if self.search.is_some() {
            sql.push(if self.copies.is_some() {
                " JOIN matched s ON s.copy_id = c.id"
            } else {
                " JOIN matched s ON s.release_id = r.id"
            });
        }
        if self.needs_media_condition(part) {
            // A Copy's media condition is its worst Disc's (the enum is
            // worst to best), or not graded while any Disc isn't: `count`
            // of the column skips the ungraded ones, `count(*)` doesn't.
            // A Copy without Discs isn't graded either, as `min` of none
            // is `NULL`. Missing Discs are left out (#506).
            sql.push(
                " LEFT JOIN LATERAL (SELECT CASE WHEN count(*) = count(d.media_condition) \
                 THEN min(d.media_condition) END AS worst \
                 FROM discs d WHERE d.copy_id = c.id AND NOT d.missing) mc ON true",
            );
        }
        if self.needs_rip_state(part) {
            // A Copy's rip state is its worst CD Disc's best Rip (the enum
            // is best to worst, so `min` is a Disc's best and `max` the
            // worst of those), or `not_ripped` while any has none: `count`
            // of the column skips those, `count(*)` doesn't. Other Formats
            // can't be ripped, so they don't count. A Copy without CD Discs
            // has no row here, and isn't ripped either, nor do missing
            // Discs count (#506). Worked out for every Copy at once and
            // hash-joined, which on the seed is faster than a lateral probe
            // per Copy.
            sql.push(" LEFT JOIN (")
                .push(COPY_RIP_STATES)
                .push(") rs ON rs.copy_id = c.id");
        }
        if part == Part::Page {
            match self.key {
                Key::Location => {
                    sql.push(" LEFT JOIN paths p ON p.id = c.location_id");
                }
                Key::Collection => {
                    sql.push(" JOIN collections kc ON kc.id = c.collection_id");
                }
                Key::Copies => {
                    sql.push(
                        " LEFT JOIN (SELECT release_id, count(*) AS count FROM copies \
                         WHERE collection_id = ANY (",
                    )
                    .bind(self.release.scope.clone())
                    .push(") GROUP BY release_id) n ON n.release_id = r.id");
                }
                Key::RipState if self.copies.is_none() => {
                    // The best among the Copies the list counts, as
                    // `release_copies` works it out: a physical Copy without
                    // a state is `not_ripped`, a Digital one has none.
                    sql.push(" LEFT JOIN (SELECT c.release_id, max(");
                    push_rip_rank(sql);
                    sql.push(") AS rank FROM copies c LEFT JOIN (")
                        .push(COPY_RIP_STATES)
                        .push(
                            ") rs ON rs.copy_id = c.id \
                             WHERE c.kind = 'physical' AND c.collection_id = ANY (",
                        )
                        .bind(self.release.scope.clone())
                        .push(") GROUP BY c.release_id) b ON b.release_id = r.id");
                }
                Key::Artist => {
                    // The credit's sort names in credit order, as an array,
                    // which compares element by element.
                    sql.push(
                        " LEFT JOIN LATERAL (\
                             SELECT array_agg(lower(a.sort_name) ORDER BY e.position) AS names \
                             FROM artist_credit_entries e JOIN artists a ON a.id = e.artist_id \
                             WHERE e.credit_id = r.artist_credit_id) k ON true",
                    );
                }
                _ => {}
            }
        }

        sql.push(" WHERE true");
        if let Some(filter) = &self.copies {
            push_copy_filter(sql, filter);
        }
        push_release_filter(sql, &self.release);
    }

    /// The sort key of the Release's title: the form the User is shown,
    /// the title's Variant whose tag ranks first in `title_tags`, else its
    /// Original. One probe of `text_variants`' primary key per row, and
    /// none when the User prefers the Original.
    fn push_title_key(&self, sql: &mut Sql) {
        if self.title_tags.is_empty() {
            sql.push("lower(t.original)");
            return;
        }
        sql.push(
            "lower(coalesce((SELECT v.value FROM text_variants v \
             WHERE v.text_id = t.id AND v.tag = ANY (",
        )
        .bind(self.title_tags.clone())
        .push("::text[]) ORDER BY array_position(")
        .bind(self.title_tags.clone())
        .push("::text[], v.tag) LIMIT 1), t.original))");
    }

    fn push_order(&self, sql: &mut Sql) {
        let order = self.order.sql();
        let id = self.id();
        sql.push(" ORDER BY ");
        let key = match self.key {
            Key::Relevance if self.search.is_none() => Key::Title,
            key => key,
        };
        match key {
            Key::Relevance => {
                sql.push("s.score DESC, ");
            }
            Key::Title => {
                self.push_title_key(sql);
                sql.push(order).push(", ").push(id).push(order);
                return;
            }
            Key::Artist => {
                sql.push("k.names")
                    .push(order)
                    .push(" NULLS LAST, r.date ASC NULLS LAST, ");
            }
            Key::Date => {
                sql.push("r.date").push(order).push(" NULLS LAST, ");
            }
            Key::CreatedAt => {
                sql.push(if self.copies.is_some() {
                    "c.created_at"
                } else {
                    "r.created_at"
                })
                .push(order)
                .push(", ")
                .push(id)
                .push(order);
                return;
            }
            Key::MediaCondition => {
                sql.push("mc.worst").push(order).push(" NULLS LAST, ");
            }
            Key::Location => {
                sql.push("p.path").push(order).push(" NULLS LAST, ");
            }
            Key::OriginalDate => {
                sql.push("r.original_date")
                    .push(order)
                    .push(" NULLS LAST, ");
            }
            Key::Packaging => {
                sql.push("r.packaging::text")
                    .push(order)
                    .push(" NULLS LAST, ");
            }
            Key::Country => {
                sql.push("r.country").push(order).push(" NULLS LAST, ");
            }
            Key::Status => {
                sql.push("r.status::text").push(order).push(" NULLS LAST, ");
            }
            Key::Copies => {
                sql.push("coalesce(n.count, 0)").push(order).push(", ");
            }
            Key::RipState if self.copies.is_none() => {
                sql.push("b.rank").push(order).push(" NULLS LAST, ");
            }
            Key::RipState => {
                sql.push("CASE WHEN c.kind = 'physical' THEN ");
                push_rip_rank(sql);
                sql.push(" END").push(order).push(" NULLS LAST, ");
            }
            Key::Collection => {
                // Two of one name (each someone's "CDs") apart.
                sql.push("lower(kc.name)")
                    .push(order)
                    .push(", kc.id")
                    .push(order)
                    .push(", ");
            }
            Key::SleeveCondition => {
                // `Generic` and `No Cover` aren't better than Mint, though
                // the enum has them after it.
                sql.push("CASE WHEN c.sleeve_condition <= 'M' THEN c.sleeve_condition END")
                    .push(order)
                    .push(" NULLS LAST, c.sleeve_condition ASC NULLS LAST, ");
            }
            Key::Kind => {
                sql.push("c.kind::text").push(order).push(", ");
            }
        }
        self.push_title_key(sql);
        sql.push(", ").push(id);
    }
}

/// The rip state of a physical Copy, `rs.state` of [`COPY_RIP_STATES`], as
/// a number: the better, the higher.
fn push_rip_rank(sql: &mut Sql) {
    sql.push(
        "CASE rs.state WHEN 'accurate' THEN 3 WHEN 'secure' THEN 2 \
         WHEN 'suspect' THEN 1 ELSE 0 END",
    );
}

/// The search's common table expressions, `text_hits`, `credit_hits` and
/// `hits` (see [`push_hits`]), after `WITH`.
fn push_search_ctes(sql: &mut Sql, search: &Search, across: &Across) {
    sql.push("text_hits (text_id, score) AS (");
    push_text_hits(sql, search);
    sql.push(", credit_hits (credit_id, score) AS (");
    push_credit_hits(sql, search);
    sql.push(", hits (release_id, medium_id, track_id, field, score) AS (");
    push_hits(sql, search, across);
}

/// The Copies a search finds, with their scores, as `matched`, after
/// [`push_search_ctes`]: those of the Releases it finds, and those in a
/// Collection or a Location whose name contains it (or under such a
/// Location) and those whose notes do. The last three are asked only of the
/// Collections the list is from, so what the User may not see is never
/// looked at. Each is an array on purpose, as in [`Search::across`].
fn push_copy_matches(sql: &mut Sql, search: &Search, filter: &CopyFilter) {
    sql.push(", kept_in (id) AS (SELECT id FROM locations WHERE search_fold(name) LIKE ")
        .bind(search.contains.clone())
        .push(
            " UNION SELECT l.id FROM locations l JOIN kept_in k ON l.parent_id = k.id), \
             matched (copy_id, score) AS (SELECT x.id, max(x.score) FROM (\
                 SELECT c.id, h.score \
                 FROM (SELECT release_id, max(score) FROM hits GROUP BY release_id) \
                     AS h (release_id, score) \
                 JOIN copies c ON c.release_id = h.release_id",
        );
    let within = |sql: &mut Sql| {
        sql.push(" UNION ALL SELECT c.id, ")
            .push(DESCRIBED_SCORE)
            .push(" FROM copies c WHERE c.collection_id = ANY (")
            .bind(filter.collections.clone())
            .push(")");
    };
    within(sql);
    sql.push(" AND c.notes_folded LIKE ")
        .bind(search.contains.clone());
    within(sql);
    sql.push(
        " AND c.collection_id = ANY (ARRAY(\
         SELECT id FROM collections WHERE search_fold(name) LIKE ",
    )
    .bind(search.contains.clone())
    .push("))");
    within(sql);
    sql.push(
        " AND c.location_id = ANY (ARRAY(SELECT id FROM kept_in))\
         ) AS x (id, score) GROUP BY x.id)",
    );
}

/// Every text (title, name, credited name; Original or Variant) one of
/// whose forms matches, with its best form's score. Searched once, through
/// the two text indexes, and joined to its owners in [`push_credit_hits`]
/// and [`push_hits`].
fn push_text_hits(sql: &mut Sql, search: &Search) {
    sql.push("SELECT t.id, ");
    push_score(sql, "t.original_folded", search);
    sql.push(" FROM texts t WHERE ");
    push_hit(sql, "t.original_folded", search);
    sql.push(" UNION ALL SELECT v.text_id, ");
    push_score(sql, "v.value_folded", search);
    sql.push(" FROM text_variants v WHERE ");
    push_hit(sql, "v.value_folded", search);
    sql.push(")");
}

/// Every Artist credit (a Release's or a Track's) one of whose entries
/// matches: the Artist's name, its sort name or the name it is credited as.
fn push_credit_hits(sql: &mut Sql, search: &Search) {
    sql.push(
        "SELECT e.credit_id, h.score \
         FROM text_hits h JOIN artists a ON a.name_id = h.text_id \
         JOIN artist_credit_entries e ON e.artist_id = a.id \
         UNION ALL \
         SELECT e.credit_id, h.score \
         FROM text_hits h JOIN artist_credit_entries e ON e.credited_name_id = h.text_id \
         UNION ALL SELECT e.credit_id, ",
    );
    push_score(sql, "a.sort_name_folded", search);
    sql.push(" FROM artists a JOIN artist_credit_entries e ON e.artist_id = a.id WHERE ");
    push_hit(sql, "a.sort_name_folded", search);
    sql.push(")");
}

/// Every hit, with the Release it finds: by the Release's own title,
/// credit or codes (no Medium or Track, and 2 more), or by a Medium's
/// title, a Track's title or a Track's own credit (with the Medium, the
/// Track and which `field`, as [`MatchedField`] names it), or by a Label's
/// name or a Genre ([`DESCRIBED_SCORE`]). `across` has those found by their
/// own title and credit together, already scored.
fn push_hits(sql: &mut Sql, search: &Search, across: &Across) {
    sql.push(
        "SELECT r.id, NULL::bigint, NULL::bigint, NULL::text, h.score + 2 \
         FROM text_hits h JOIN releases r ON r.title_id = h.text_id \
         UNION ALL \
         SELECT r.id, NULL, NULL, NULL, c.score + 2 \
         FROM credit_hits c JOIN releases r ON r.artist_credit_id = c.credit_id \
         UNION ALL \
         SELECT m.release_id, m.id, NULL, 'medium_title', h.score \
         FROM text_hits h JOIN media m ON m.title_id = h.text_id \
         UNION ALL \
         SELECT m.release_id, m.id, tr.id, 'track_title', h.score \
         FROM text_hits h JOIN tracks tr ON tr.title_id = h.text_id \
         JOIN media m ON m.id = tr.medium_id \
         UNION ALL \
         SELECT m.release_id, m.id, tr.id, 'track_artist_credit', c.score \
         FROM credit_hits c JOIN tracks tr ON tr.artist_credit_id = c.credit_id \
         JOIN media m ON m.id = tr.medium_id",
    );
    sql.push(" UNION ALL SELECT l.release_id, NULL, NULL, NULL, ")
        .push(DESCRIBED_SCORE)
        .push(" FROM release_labels l WHERE l.label_folded LIKE ")
        .bind(search.contains.clone())
        .push(" UNION ALL SELECT r.id, NULL, NULL, NULL, ")
        .push(DESCRIBED_SCORE)
        .push(" FROM releases r WHERE r.genres_folded LIKE ")
        .bind(search.contains.clone());
    if let Some(code) = &search.code {
        // Every one of its Labels' catalogue numbers, and its barcode.
        for (column, from) in [
            ("l.catalogue_number_code", "SELECT l.release_id"),
            ("r.barcode_code", "SELECT r.id"),
        ] {
            sql.push(" UNION ALL ")
                .push(from)
                .push(", NULL, NULL, NULL, 2 + ");
            push_code_score(sql, column, code);
            sql.push(if from == "SELECT r.id" {
                " FROM releases r WHERE "
            } else {
                " FROM release_labels l WHERE "
            })
            .push(column)
            .push(" LIKE ")
            .bind(code.1.clone());
        }
    }
    if !across.release_ids.is_empty() {
        sql.push(" UNION ALL SELECT x.id, NULL, NULL, NULL, x.score FROM unnest(")
            .bind(across.release_ids.clone())
            .push("::bigint[], ")
            .bind(across.scores.clone())
            .push("::real[]) AS x (id, score)");
    }
    sql.push(")");
}

/// Whether the folded form `form` matches: contains the search, or is
/// similar to it word by word. Both use `form`'s trigram index.
fn push_hit(sql: &mut Sql, form: &'static str, search: &Search) {
    sql.push("(")
        .push(form)
        .push(" LIKE ")
        .bind(search.contains.clone());
    if search.fuzzy {
        sql.push(" OR ")
            .bind(search.folded.clone())
            .push(" <% ")
            .push(form);
    }
    sql.push(")");
}

/// The folded form `form`'s score: 12 for the search itself, 8 for a form
/// starting with it, 4 for one containing it, 0 otherwise; plus their word
/// similarity, from 0 to 1. The gaps leave room for where it matched (see
/// [`push_hits`]).
fn push_score(sql: &mut Sql, form: &'static str, search: &Search) {
    sql.push("(CASE WHEN ")
        .push(form)
        .push(" = ")
        .bind(search.folded.clone())
        .push(" THEN 12 WHEN ")
        .push(form)
        .push(" LIKE ")
        .bind(search.starts.clone())
        .push(" THEN 8 WHEN ")
        .push(form)
        .push(" LIKE ")
        .bind(search.contains.clone())
        .push(" THEN 4 ELSE 0 END + word_similarity(")
        .bind(search.folded.clone())
        .push(", ")
        .push(form)
        .push("))");
}

/// A catalogue number's or barcode's score, as [`push_score`]'s, for codes,
/// which only match by containing the search.
fn push_code_score(sql: &mut Sql, form: &'static str, code: &(String, String, String)) {
    sql.push("(CASE WHEN ")
        .push(form)
        .push(" = ")
        .bind(code.0.clone())
        .push(" THEN 12 WHEN ")
        .push(form)
        .push(" LIKE ")
        .bind(code.2.clone())
        .push(" THEN 8 ELSE 4 END + similarity(")
        .bind(code.0.clone())
        .push(", ")
        .push(form)
        .push("))");
}

fn push_copy_filter(sql: &mut Sql, filter: &CopyFilter) {
    sql.push(" AND c.collection_id = ANY (")
        .bind(filter.collections.clone())
        .push(")");
    if !filter.locations.is_empty() {
        if filter.sub_locations {
            sql.push(" AND c.location_id IN (SELECT id FROM located)");
        } else {
            sql.push(" AND c.location_id = ANY (")
                .bind(filter.locations.clone())
                .push(")");
        }
    }
    match filter.has_location {
        Some(true) => {
            sql.push(" AND c.location_id IS NOT NULL");
        }
        Some(false) => {
            sql.push(" AND c.location_id IS NULL");
        }
        None => {}
    }
    if !filter.kinds.is_empty() {
        sql.push(" AND c.kind = ANY (")
            .bind(filter.kinds.clone())
            .push(")");
    }
    if let Some(min) = filter.media_condition_min {
        sql.push(" AND mc.worst >= ").bind(min);
    }
    if let Some(max) = filter.media_condition_max {
        sql.push(" AND mc.worst <= ").bind(max);
    }
    match filter.media_graded {
        Some(true) => {
            sql.push(" AND mc.worst IS NOT NULL");
        }
        Some(false) => {
            // A Digital Copy has nothing to grade.
            sql.push(" AND mc.worst IS NULL AND c.kind = 'physical'");
        }
        None => {}
    }
    if filter.sleeve_condition_min.is_some() || filter.sleeve_condition_max.is_some() {
        // The non-grades sort after the grades in the enum, but aren't
        // better than Mint.
        sql.push(" AND c.sleeve_condition BETWEEN ")
            .bind(filter.sleeve_condition_min.unwrap_or(SleeveCondition::Poor))
            .push(" AND ")
            .bind(filter.sleeve_condition_max.unwrap_or(SleeveCondition::Mint));
    }
    if !filter.sleeve_conditions.is_empty() {
        sql.push(" AND c.sleeve_condition = ANY (")
            .bind(filter.sleeve_conditions.clone())
            .push(")");
    }
    if !filter.missing_parts.is_empty() {
        let parts: Vec<String> = filter
            .missing_parts
            .iter()
            .map(|part| part.sql().to_owned())
            .collect();
        sql.push(
            " AND EXISTS (SELECT 1 FROM unnest(c.missing_parts) AS p \
             WHERE p::text = ANY (",
        )
        .bind(parts)
        .push(") AND p = ANY (r.comes_with))");
    }
    if !filter.rip_states.is_empty() {
        let states: Vec<String> = filter
            .rip_states
            .iter()
            .map(|state| state.sql().to_owned())
            .collect();
        // A Digital Copy has no rip state.
        sql.push(" AND c.kind = 'physical' AND coalesce(rs.state, 'not_ripped') = ANY (")
            .bind(states)
            .push(")");
    }
}

fn push_release_filter(sql: &mut Sql, filter: &ReleaseFilter) {
    if !filter.genres.is_empty() {
        sql.push(" AND EXISTS (SELECT 1 FROM unnest(r.genres) AS g WHERE lower(g) = ANY (")
            .bind(filter.genres.clone())
            .push("))");
    }
    if !filter.countries.is_empty() {
        sql.push(" AND r.country = ANY (")
            .bind(filter.countries.clone())
            .push(")");
    }
    if let Some(min) = &filter.year_min {
        sql.push(" AND left(r.date, 4) >= ").bind(min.clone());
    }
    if let Some(max) = &filter.year_max {
        sql.push(" AND left(r.date, 4) <= ").bind(max.clone());
    }
    if let Some(label) = &filter.label {
        sql.push(
            " AND EXISTS (SELECT 1 FROM release_labels l WHERE l.release_id = r.id \
             AND lower(l.label) = lower(",
        )
        .bind(label.clone())
        .push("))");
    }
    if let Some(number) = &filter.catalogue_number {
        sql.push(
            " AND EXISTS (SELECT 1 FROM release_labels l WHERE l.release_id = r.id \
             AND l.catalogue_number_code = search_code(",
        )
        .bind(number.clone())
        .push("))");
    }
    if let Some(barcode) = &filter.barcode {
        sql.push(" AND r.barcode_code = search_code(")
            .bind(barcode.clone())
            .push(")");
    }
    if !filter.artist_ids.is_empty() {
        let own = match filter.artist_role {
            ArtistRole::Release => " AND EXISTS (",
            ArtistRole::Track => " AND NOT EXISTS (",
        };
        sql.push(own)
            .push(
                "SELECT 1 FROM artist_credit_entries e \
                 WHERE e.credit_id = r.artist_credit_id AND e.artist_id = ANY (",
            )
            .bind(filter.artist_ids.clone())
            .push("))");
        if filter.artist_role == ArtistRole::Track {
            sql.push(
                " AND EXISTS (SELECT 1 FROM media m JOIN tracks tr ON tr.medium_id = m.id \
                 JOIN artist_credit_entries e ON e.credit_id = tr.artist_credit_id \
                 WHERE m.release_id = r.id AND e.artist_id = ANY (",
            )
            .bind(filter.artist_ids.clone())
            .push("))");
        }
    }
    if let Some(collections) = &filter.collections {
        sql.push(
            " AND EXISTS (SELECT 1 FROM copies c \
             WHERE c.release_id = r.id AND c.collection_id = ANY (",
        )
        .bind(collections.clone())
        .push("))");
    }
    for (column, given) in [
        (" AND r.discogs_id IS", filter.has_discogs),
        (" AND r.musicbrainz_id IS", filter.has_musicbrainz),
    ] {
        match given {
            Some(true) => {
                sql.push(column).push(" NOT NULL");
            }
            Some(false) => {
                sql.push(column).push(" NULL");
            }
            None => {}
        }
    }
    // Both on `holdings_release_id`, (release_id, media_library_id). A
    // following library's Holdings are its source's again, so not counted.
    match filter.has_holdings {
        Some(true) => {
            sql.push(" AND EXISTS (SELECT 1 FROM ordinary_holdings h WHERE h.release_id = r.id)");
        }
        Some(false) => {
            sql.push(
                " AND NOT EXISTS (SELECT 1 FROM ordinary_holdings h WHERE h.release_id = r.id)",
            );
        }
        None => {}
    }
    if !filter.media_libraries.is_empty() {
        sql.push(
            " AND EXISTS (SELECT 1 FROM ordinary_holdings h \
             WHERE h.release_id = r.id AND h.media_library_id = ANY (",
        )
        .bind(filter.media_libraries.clone())
        .push("))");
    }
    // On `media_format`, (format, release_id).
    if !filter.formats.is_empty() {
        sql.push(
            " AND EXISTS (SELECT 1 FROM media fm WHERE fm.release_id = r.id AND fm.format = ANY (",
        )
        .bind(filter.formats.clone())
        .push("))");
    }
    if !filter.release_types.is_empty() {
        sql.push(" AND r.release_type = ANY (")
            .bind(filter.release_types.clone())
            .push(")");
    }
    match (filter.packagings.is_empty(), filter.packaging_unset) {
        (true, false) => {}
        (true, true) => {
            sql.push(" AND r.packaging IS NULL");
        }
        (false, unset) => {
            sql.push(" AND (r.packaging = ANY (")
                .bind(filter.packagings.clone())
                .push(if unset {
                    ") OR r.packaging IS NULL)"
                } else {
                    "))"
                });
        }
    }
    match (filter.statuses.is_empty(), filter.status_unset) {
        (true, false) => {}
        (true, true) => {
            sql.push(" AND r.status IS NULL");
        }
        (false, unset) => {
            sql.push(" AND (r.status = ANY (")
                .bind(filter.statuses.clone())
                .push(if unset {
                    ") OR r.status IS NULL)"
                } else {
                    "))"
                });
        }
    }
    match (filter.comes_with.is_empty(), filter.comes_with_nothing) {
        (true, false) => {}
        (true, true) => {
            sql.push(" AND cardinality(r.comes_with) = 0");
        }
        (false, nothing) => {
            sql.push(" AND (r.comes_with && ")
                .bind(filter.comes_with.clone())
                .push(if nothing {
                    "::release_part[] OR cardinality(r.comes_with) = 0)"
                } else {
                    "::release_part[])"
                });
        }
    }
    if let Some(ripped) = filter.has_ripped_copy {
        sql.push(if ripped {
            " AND EXISTS ("
        } else {
            " AND NOT EXISTS ("
        })
        .push("SELECT 1 FROM copies c WHERE c.release_id = r.id AND c.collection_id = ANY (")
        .bind(filter.scope.clone())
        .push(") AND ")
        .push(COPY_RIPPED)
        .push(")");
    }
}

/// The ids of a page and how many match in all.
async fn run(
    db: &mut PgConnection,
    listing: &Listing,
    page: Page,
) -> sqlx::Result<(Vec<i64>, i64)> {
    let ids = listing
        .query("", Part::Page, page)
        .0
        .build_query_scalar::<i64>()
        .fetch_all(&mut *db)
        .await?;
    let total = listing
        .query("", Part::Total, page)
        .0
        .build_query_scalar::<i64>()
        .fetch_one(&mut *db)
        .await?;
    Ok((ids, total))
}

/// The Media and Tracks that found each of the Releases `release_ids`, by
/// Release (see [`SearchMatch`]); a Release they didn't find has none.
/// With `artist_role=track`, the Tracks that credit the Artists follow, in
/// tracklist order. `None` when neither applies.
async fn matched(
    db: &mut PgConnection,
    listing: &Listing,
    release_ids: &[i64],
) -> sqlx::Result<Option<HashMap<i64, Vec<SearchMatch>>>> {
    let search = listing.matches_query("", release_ids);
    let crediting = listing.release.crediting_artists();
    if search.is_none() && crediting.is_none() {
        return Ok(None);
    }
    if release_ids.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    let mut found = match search {
        Some(mut query) => {
            query
                .0
                .build_query_as::<(i64, i64, Option<i64>, String)>()
                .fetch_all(&mut *db)
                .await?
        }
        None => Vec::new(),
    };
    if let Some(artists) = crediting {
        let credited = sqlx::query!(
            r#"
            SELECT m.release_id, m.id AS medium_id, tr.id AS track_id
            FROM tracks tr JOIN media m ON m.id = tr.medium_id
            WHERE m.release_id = ANY ($1)
              AND EXISTS (SELECT 1 FROM artist_credit_entries e
                          WHERE e.credit_id = tr.artist_credit_id AND e.artist_id = ANY ($2))
            ORDER BY m.release_id, m.position, tr.position
            "#,
            release_ids,
            artists,
        )
        .fetch_all(&mut *db)
        .await?;
        let field = "track_artist_credit";
        for row in credited {
            let had = found
                .iter()
                .any(|f| f.2 == Some(row.track_id) && f.3 == field);
            if !had {
                found.push((
                    row.release_id,
                    row.medium_id,
                    Some(row.track_id),
                    field.to_owned(),
                ));
            }
        }
    }
    let medium_ids: Vec<i64> = found.iter().map(|row| row.1).collect();
    let track_ids: Vec<i64> = found.iter().filter_map(|row| row.2).collect();
    let media: HashMap<i64, (i16, Option<TextId>)> = sqlx::query!(
        r#"SELECT id, position, title_id AS "title_id: TextId" FROM media WHERE id = ANY ($1)"#,
        &medium_ids,
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .map(|row| (row.id, (row.position, row.title_id)))
    .collect();
    let tracks = sqlx::query!(
        r#"
        SELECT id, position, number, title_id AS "title_id: TextId",
               artist_credit_id AS "artist_credit_id: ArtistCreditId", length_ms,
               musicbrainz_recording_id, musicbrainz_track_id, isrcs
        FROM tracks WHERE id = ANY ($1)
        "#,
        &track_ids,
    )
    .fetch_all(&mut *db)
    .await?;
    let text_ids: Vec<TextId> = media
        .values()
        .filter_map(|medium| medium.1)
        .chain(tracks.iter().map(|track| track.title_id))
        .collect();
    let credit_ids: Vec<ArtistCreditId> = tracks
        .iter()
        .filter_map(|track| track.artist_credit_id)
        .collect();
    let texts = text::store::load_many(&mut *db, &text_ids).await?;
    let credits = artist_credits::load_many(db, &credit_ids).await?;
    let text = |id: TextId| texts.get(&id).cloned().ok_or(sqlx::Error::RowNotFound);
    let tracks: HashMap<i64, Track> = tracks
        .into_iter()
        .map(|track| {
            let artist_credit = match track.artist_credit_id {
                Some(id) => Some(credits.get(&id).cloned().ok_or(sqlx::Error::RowNotFound)?),
                None => None,
            };
            Ok((
                track.id,
                Track {
                    id: track.id,
                    position: track.position,
                    number: track.number,
                    title: text(track.title_id)?,
                    artist_credit,
                    length_ms: track.length_ms,
                    musicbrainz_recording_id: track.musicbrainz_recording_id,
                    musicbrainz_track_id: track.musicbrainz_track_id,
                    isrcs: track.isrcs,
                },
            ))
        })
        .collect::<sqlx::Result<_>>()?;

    let mut by_release: HashMap<i64, Vec<SearchMatch>> = HashMap::new();
    for (release_id, medium_id, track_id, field) in found {
        let field = MatchedField::parse(&field).ok_or_else(|| {
            sqlx::Error::Decode(format!("{field:?} isn't a field a search matches").into())
        })?;
        let (medium_position, medium_title) =
            *media.get(&medium_id).ok_or(sqlx::Error::RowNotFound)?;
        let track = match track_id {
            Some(id) => Some(tracks.get(&id).cloned().ok_or(sqlx::Error::RowNotFound)?),
            None => None,
        };
        by_release.entry(release_id).or_default().push(SearchMatch {
            field,
            medium_id,
            medium_position,
            medium_title: medium_title.map(text).transpose()?,
            track,
        });
    }
    Ok(Some(by_release))
}

// --- The lists ---

/// A page of Releases, filtered, searched and sorted as `params` say.
/// `BadRequest` for a parameter out of range.
pub async fn releases(
    db: &PgPool,
    user: &User,
    params: ReleaseListParams,
) -> Result<ReleasePage, ApiError> {
    let mut conn = db.acquire().await?;
    let preferences = &user.preferences.display_variants;
    let visible = collections::visible(&mut conn, user).await?;
    let (mut listing, page) = plan_releases(&mut conn, preferences, &visible, params).await?;
    // One transaction, so the page, the total and what matched agree.
    let mut tx = conn.begin().await?;
    listing.start_search(&mut tx).await?;
    let (ids, total) = run(&mut tx, &listing, page).await?;
    let found = matched(&mut tx, &listing, &ids).await?;
    let mut summaries = releases::summaries(&mut tx, &ids).await?;
    let mut copies = release_copies(&mut tx, &ids, &listing.release.scope).await?;
    tx.commit().await?;
    let mut releases: Vec<_> = ids.iter().filter_map(|id| summaries.remove(id)).collect();
    if let Some(mut found) = found {
        for release in &mut releases {
            release.matched = Some(found.remove(&release.id).unwrap_or_default());
        }
    }
    let copies = releases
        .iter()
        .map(|release| copies.remove(&release.id).unwrap_or_default())
        .collect();
    // On the connection this already holds: a second one from the pool,
    // while every list request holds one, starved the pool until it timed
    // out (#933).
    let waiting = crate::suggested_links::waiting(
        &mut conn,
        crate::suggested_links::SuggestedLinkKind::Release,
        &ids,
    )
    .await?;
    let suggested_links = releases
        .iter()
        .map(|release| waiting.get(&release.id).copied())
        .collect();
    Ok(ReleasePage {
        releases,
        total,
        copies,
        suggested_links,
    })
}

/// The ids of every Release `params` match, whatever its `limit` and
/// `offset`, in the list's order: what "all that match" takes (a Link
/// search, #697). `BadRequest` for a parameter out of range.
pub async fn release_ids(
    db: &PgPool,
    user: &User,
    mut params: ReleaseListParams,
) -> Result<Vec<i64>, ApiError> {
    params.limit = None;
    params.offset = None;
    let mut conn = db.acquire().await?;
    let preferences = &user.preferences.display_variants;
    let visible = collections::visible(&mut conn, user).await?;
    let (mut listing, _) = plan_releases(&mut conn, preferences, &visible, params).await?;
    let mut tx = conn.begin().await?;
    listing.start_search(&mut tx).await?;
    let every = Page {
        limit: i64::MAX,
        offset: 0,
    };
    let ids = listing
        .query("", Part::Page, every)
        .0
        .build_query_scalar::<i64>()
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ids)
}

/// The Copies in the Collections `scope` of each of the Releases
/// `release_ids` that has one: how many, and the best rip state among them
/// (each Copy's as the Copy list derives it).
async fn release_copies(
    db: &mut PgConnection,
    release_ids: &[i64],
    scope: &[i64],
) -> sqlx::Result<HashMap<i64, ReleaseCopies>> {
    let rows = sqlx::query!(
        r#"
        SELECT c.release_id, c.kind = 'digital' AS "digital!",
               (SELECT CASE WHEN count(*) > 0 AND count(*) = count(b.best)
                       THEN max(b.best)::text ELSE 'not_ripped' END
                FROM discs d JOIN media m ON m.id = d.medium_id AND m.format = 'cd'
                LEFT JOIN LATERAL (SELECT min(x.verdict) AS best FROM rips x
                                   WHERE x.disc_id = d.id) b ON true
                WHERE d.copy_id = c.id AND NOT d.missing) AS "state!"
        FROM copies c
        WHERE c.release_id = ANY ($1) AND c.collection_id = ANY ($2)
        "#,
        release_ids,
        scope,
    )
    .fetch_all(db)
    .await?;
    let mut copies: HashMap<i64, ReleaseCopies> = HashMap::new();
    for row in rows {
        let state = match row.state.as_str() {
            "accurate" => RipState::Accurate,
            "secure" => RipState::Secure,
            "suspect" => RipState::Suspect,
            _ => RipState::NotRipped,
        };
        let entry = copies.entry(row.release_id).or_default();
        entry.count += 1;
        // A Digital Copy has no rip state.
        if row.digital {
            continue;
        }
        // The enum runs best to worst.
        entry.rip_state = Some(entry.rip_state.map_or(state, |best| best.min(state)));
    }
    Ok(copies)
}

/// How many Releases, and Copies of them, there are in the Collections
/// `asked` (those the User may see), or in all when none are asked for.
pub async fn release_summary(
    db: &PgPool,
    user: &User,
    asked: &[i64],
) -> sqlx::Result<ReleaseListSummary> {
    let mut conn = db.acquire().await?;
    let mut scope = collections::visible(&mut conn, user).await?;
    if !asked.is_empty() {
        scope.retain(|id| asked.contains(id));
    }
    let scoped = !asked.is_empty();
    // One snapshot, so the counts and the genres agree.
    let mut tx = sqlx::Acquire::begin(&mut *conn).await?;
    let row = sqlx::query!(
        r#"
        SELECT count(*) AS "releases!",
               count(*) FILTER (WHERE r.musicbrainz_id IS NULL) AS "without_musicbrainz!",
               count(*) FILTER (WHERE NOT EXISTS (
                   SELECT 1 FROM copies c
                   WHERE c.release_id = r.id AND c.collection_id = ANY ($1)
                     AND EXISTS (SELECT 1 FROM discs d
                                 JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                                 WHERE d.copy_id = c.id AND NOT d.missing)
                     AND NOT EXISTS (SELECT 1 FROM discs d
                         JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                         WHERE d.copy_id = c.id AND NOT d.missing
                         AND NOT EXISTS (SELECT 1 FROM rips x WHERE x.disc_id = d.id))
               )) AS "without_ripped_copy!",
               count(*) FILTER (WHERE EXISTS (
                   SELECT 1 FROM suggested_links s
                   WHERE s.release_id = r.id AND NOT s.dismissed
                     AND CASE s.source WHEN 'musicbrainz' THEN r.musicbrainz_id IS NULL
                                       ELSE r.discogs_id IS NULL END
               )) AS "suggested_links!",
               (SELECT count(*) FROM copies c WHERE c.collection_id = ANY ($1)) AS "copies!",
               min(substr(r.date, 1, 4)::int) AS year_min,
               max(substr(r.date, 1, 4)::int) AS year_max
        FROM releases r
        WHERE NOT $2 OR EXISTS (
            SELECT 1 FROM copies c WHERE c.release_id = r.id AND c.collection_id = ANY ($1))
        "#,
        &scope,
        scoped,
    )
    .fetch_one(&mut *tx)
    .await?;
    let genres = sqlx::query_as!(
        GenreCount,
        r#"
        SELECT min(g) AS "genre!", count(*) AS "count!"
        FROM releases r, unnest(r.genres) AS g
        WHERE (NOT $2 OR EXISTS (
            SELECT 1 FROM copies c WHERE c.release_id = r.id AND c.collection_id = ANY ($1)))
        GROUP BY lower(g)
        ORDER BY count(*) DESC, lower(g)
        "#,
        &scope,
        scoped,
    )
    .fetch_all(&mut *tx)
    .await?;
    let packagings = sqlx::query_as!(
        crate::releases::PackagingCount,
        r#"
        SELECT r.packaging AS "packaging: Packaging", count(*) AS "count!"
        FROM releases r
        WHERE (NOT $2 OR EXISTS (
            SELECT 1 FROM copies c WHERE c.release_id = r.id AND c.collection_id = ANY ($1)))
        GROUP BY r.packaging
        ORDER BY count(*) DESC, r.packaging
        "#,
        &scope,
        scoped,
    )
    .fetch_all(&mut *tx)
    .await?;
    let statuses = sqlx::query_as!(
        crate::releases::StatusCount,
        r#"
        SELECT r.status AS "status: ReleaseStatus", count(*) AS "count!"
        FROM releases r
        WHERE (NOT $2 OR EXISTS (
            SELECT 1 FROM copies c WHERE c.release_id = r.id AND c.collection_id = ANY ($1)))
        GROUP BY r.status
        ORDER BY count(*) DESC, r.status
        "#,
        &scope,
        scoped,
    )
    .fetch_all(&mut *tx)
    .await?;
    let parts = sqlx::query!(
        r#"
        SELECT count(*) FILTER (WHERE 'obi' = ANY (r.comes_with)) AS "obi!",
               count(*) FILTER (WHERE 'slipcase' = ANY (r.comes_with)) AS "slipcase!",
               count(*) FILTER (WHERE cardinality(r.comes_with) = 0) AS "nothing!"
        FROM releases r
        WHERE (NOT $2 OR EXISTS (
            SELECT 1 FROM copies c WHERE c.release_id = r.id AND c.collection_id = ANY ($1)))
        "#,
        &scope,
        scoped,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let part = |part, count| crate::releases::PartCount { part, count };
    Ok(ReleaseListSummary {
        packagings,
        statuses,
        comes_with: vec![
            part(Some(ReleasePart::Obi), parts.obi),
            part(Some(ReleasePart::Slipcase), parts.slipcase),
            part(None, parts.nothing),
        ],
        releases: row.releases,
        copies: row.copies,
        without_musicbrainz: row.without_musicbrainz,
        without_ripped_copy: row.without_ripped_copy,
        suggested_links: row.suggested_links,
        genres,
        year_min: row.year_min,
        year_max: row.year_max,
    })
}

/// The Release list `params` ask for, checked.
async fn plan_releases(
    db: &mut PgConnection,
    preferences: &Preferences,
    // The Collections the User may see, needed when `collection_id` is given.
    visible: &[i64],
    params: ReleaseListParams,
) -> Result<(Listing, Page), ApiError> {
    let page = Page::new(params.limit, params.offset)?;
    let mut release = ReleaseFilter::new(ReleaseFields {
        genre: params.genre,
        country: params.country,
        year_min: params.year_min,
        year_max: params.year_max,
        label: params.label,
        catalogue_number: params.catalogue_number,
        barcode: params.barcode,
        artist_id: params.artist_id,
        artist_role: params.artist_role,
        has_discogs: params.has_discogs,
        has_musicbrainz: params.has_musicbrainz,
        has_holdings: params.has_holdings,
        media_library_id: params.media_library_id,
        format: params.format,
        release_type: params.release_type,
        packaging: params.packaging,
        packaging_unset: params.packaging_unset,
        status: params.status,
        status_unset: params.status_unset,
        comes_with: params.comes_with,
        comes_with_nothing: params.comes_with_nothing,
    })?;
    if !params.collection_id.is_empty() {
        let asked = many(params.collection_id, "collection_id")?;
        release.collections = Some(
            asked
                .into_iter()
                .filter(|id| visible.contains(id))
                .collect(),
        );
    }
    release.scope = release
        .collections
        .clone()
        .unwrap_or_else(|| visible.to_vec());
    release.has_ripped_copy = params.has_ripped_copy;
    let listing = Listing {
        search: Search::new(db, params.q.as_deref()).await?,
        across: Across::default(),
        release,
        copies: None,
        key: params.sort.unwrap_or_default().into(),
        order: params.order.unwrap_or_default(),
        title_tags: title_tags(db, preferences).await?,
    };
    Ok((listing, page))
}

/// A page of the Copies in the Collections `user` may see, filtered,
/// searched and sorted as `params` say. `BadRequest` for a parameter out of
/// range.
pub async fn copies(
    db: &PgPool,
    user: &User,
    params: CopyListParams,
) -> Result<CopyPage, ApiError> {
    let mut conn = db.acquire().await?;
    // Access is decided by `access` in Rust, for every Collection; the
    // Collections it allows are bound as an array, so paging stays in SQL.
    let visible = collections::visible(&mut conn, user).await?;
    let preferences = &user.preferences.display_variants;
    let (mut listing, page) = plan_copies(&mut conn, visible, preferences, params).await?;
    // One transaction, so the page, the total and what matched agree.
    let mut tx = conn.begin().await?;
    listing.start_search(&mut tx).await?;
    let (ids, total) = run(&mut tx, &listing, page).await?;
    let mut copies = copies::load_many(&mut tx, &ids).await?;
    let release_ids: Vec<i64> = copies.iter().map(|copy| copy.release.id).collect();
    let found = matched(&mut tx, &listing, &release_ids).await?;
    tx.commit().await?;
    if let Some(found) = found {
        for copy in &mut copies {
            copy.release.matched = Some(found.get(&copy.release.id).cloned().unwrap_or_default());
        }
    }
    Ok(CopyPage { copies, total })
}

/// The Copy list `params` ask for, checked, from the Collections `visible`.
async fn plan_copies(
    db: &mut PgConnection,
    mut visible: Vec<i64>,
    preferences: &Preferences,
    params: CopyListParams,
) -> Result<(Listing, Page), ApiError> {
    let page = Page::new(params.limit, params.offset)?;
    let release = ReleaseFilter::new(ReleaseFields {
        genre: params.genre,
        country: params.country,
        year_min: params.year_min,
        year_max: params.year_max,
        label: params.label,
        catalogue_number: params.catalogue_number,
        barcode: params.barcode,
        artist_id: params.artist_id,
        artist_role: params.artist_role,
        has_discogs: params.has_discogs,
        has_musicbrainz: params.has_musicbrainz,
        has_holdings: params.has_holdings,
        media_library_id: params.media_library_id,
        format: params.format,
        release_type: params.release_type,
        packaging: params.packaging,
        packaging_unset: params.packaging_unset,
        status: params.status,
        status_unset: params.status_unset,
        comes_with: params.comes_with,
        comes_with_nothing: params.comes_with_nothing,
    })?;
    range(
        params.media_condition_min,
        params.media_condition_max,
        "media_condition",
    )?;
    range(
        params.sleeve_condition_min,
        params.sleeve_condition_max,
        "sleeve_condition",
    )?;
    let asked = many(params.collection_id, "collection_id")?;
    let locations = many(params.location_id, "location_id")?;
    let sleeve_conditions = many(params.sleeve_condition, "sleeve_condition")?;
    let rip_states = many(params.rip_state, "rip_state")?;
    let missing_parts = many(params.missing_part, "missing_part")?;
    if !asked.is_empty() {
        visible.retain(|id| asked.contains(id));
    }
    let filter = CopyFilter {
        collections: visible,
        locations,
        sub_locations: params.sub_locations.unwrap_or(true),
        has_location: params.has_location,
        kinds: many(params.kind, "kind")?,
        media_condition_min: params.media_condition_min,
        media_condition_max: params.media_condition_max,
        media_graded: params.media_graded,
        sleeve_condition_min: params.sleeve_condition_min.map(SleeveCondition::from),
        sleeve_condition_max: params.sleeve_condition_max.map(SleeveCondition::from),
        sleeve_conditions,
        rip_states,
        missing_parts,
    };
    let listing = Listing {
        search: Search::new(db, params.q.as_deref()).await?,
        across: Across::default(),
        release,
        copies: Some(filter),
        key: params.sort.unwrap_or_default().into(),
        order: params.order.unwrap_or_default(),
        title_tags: title_tags(db, preferences).await?,
    };
    Ok((listing, page))
}

/// The tags `preferences` pick titles' forms from, best first, of those
/// any Variant has. None for a list that shows the Original, without asking
/// the database.
pub(crate) async fn title_tags(
    db: &mut PgConnection,
    preferences: &Preferences,
) -> Result<Vec<String>, ApiError> {
    if !matches!(preferences.entries().first(), Some(Preference::Variant(_))) {
        return Ok(Vec::new());
    }
    let tags = text::store::tags(&mut *db).await?;
    Ok(preferences
        .rank(&tags)
        .into_iter()
        .map(|tag| tag.as_str().to_owned())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(copies: bool) -> Listing {
        Listing {
            search: Some(Search {
                folded: "x".to_owned(),
                contains: "%x%".to_owned(),
                starts: "x%".to_owned(),
                fuzzy: true,
                code: Some(("xyz".to_owned(), "%xyz%".to_owned(), "xyz%".to_owned())),
                words: None,
            }),
            across: Across {
                release_ids: vec![4321],
                scores: vec![3.5],
            },
            release: ReleaseFilter::new(ReleaseFields {
                genre: vec!["Rock'); DROP TABLE releases; --".to_owned()],
                country: vec!["jp".to_owned()],
                year_min: Some(1990),
                year_max: Some(1999),
                label: Some("L".to_owned()),
                catalogue_number: Some("C".to_owned()),
                barcode: Some("B".to_owned()),
                artist_id: vec![1],
                artist_role: Some(ArtistRole::Track),
                has_discogs: Some(true),
                has_musicbrainz: Some(false),
                has_holdings: Some(true),
                media_library_id: vec![3],
                format: vec![Format::Vinyl],
                release_type: vec![ReleaseType::Live],
                packaging: vec![Packaging::Digipak],
                packaging_unset: Some(true),
                status: vec![ReleaseStatus::Official],
                status_unset: Some(true),
                comes_with: vec![ReleasePart::Obi],
                comes_with_nothing: Some(true),
            })
            .unwrap(),
            copies: copies.then(|| CopyFilter {
                collections: vec![1],
                locations: vec![2],
                sub_locations: true,
                has_location: Some(true),
                kinds: vec![CopyKind::Digital],
                media_condition_min: Some(Condition::Good),
                media_condition_max: Some(Condition::Mint),
                media_graded: Some(true),
                sleeve_condition_min: Some(SleeveCondition::Good),
                sleeve_condition_max: None,
                sleeve_conditions: vec![SleeveCondition::Generic],
                rip_states: vec![RipState::NotRipped, RipState::Suspect],
                missing_parts: vec![ReleasePart::Obi],
            }),
            key: Key::Artist,
            order: Order::Desc,
            title_tags: vec!["ja-Latn'); DROP TABLE texts; --".to_owned()],
        }
    }

    #[test]
    fn values_are_bound_never_pasted() {
        for copies in [false, true] {
            let sql = listing(copies).query("", Part::Page, Page::new(None, None).unwrap());
            let sql = sql.0.into_string();
            assert!(!sql.contains("DROP TABLE"), "{sql}");
            assert!(!sql.contains("JP"), "{sql}");
            assert!(!sql.contains("1990"), "{sql}");
            assert!(!sql.contains("4321"), "{sql}");
        }
    }

    #[test]
    fn a_search_of_several_words_is_split_into_them() {
        let words = |folded: &str| {
            let words = Words::of(folded)?;
            assert_eq!(words.words.len(), words.contains.len());
            let leads = words.leads.map(|lead| lead.replace('%', ""));
            Some((words.words, leads))
        };
        let expected = |words: &[&str], leads: [&str; 2]| {
            Some((
                words.iter().map(|&word| word.to_owned()).collect(),
                leads.map(str::to_owned),
            ))
        };
        for one in ["", "love", "love love", "- love!", "夜の空宇多田ヒカル"] {
            assert_eq!(words(one), None, "{one}");
        }
        // The two longest lead, by what they say rather than by letters.
        assert_eq!(
            words("paper lanterns mina kurosawa"),
            expected(
                &["paper", "lanterns", "mina", "kurosawa"],
                ["lanterns", "kurosawa"]
            )
        );
        assert_eq!(
            words("初恋 love utada"),
            expected(&["初恋", "love", "utada"], ["初恋", "utada"])
        );
        // Punctuation around words doesn't count, inside them it does.
        assert_eq!(
            words("“back in black” - ac/dc, 1980"),
            expected(
                &["back", "in", "black", "ac/dc", "1980"],
                ["black", "ac/dc"]
            )
        );
        // One in a great many forms doesn't lead when another can.
        assert_eq!(
            words("hikaru no"),
            expected(&["hikaru", "no"], ["hikaru"; 2])
        );
        assert_eq!(words("u2 go"), expected(&["u2", "go"], ["u2"; 2]));
        assert_eq!(
            Words::of("50% 100%_a").unwrap().contains,
            ["%50%", "%100\\%\\_a%"]
        );
    }

    #[test]
    fn reversed_ranges_are_refused() {
        assert!(
            range(
                Some(Condition::Mint),
                Some(Condition::Poor),
                "media_condition"
            )
            .is_err()
        );
        assert!(
            range(
                Some(Condition::Poor),
                Some(Condition::Poor),
                "media_condition"
            )
            .is_ok()
        );
        let fields = |year_min, year_max, country: &str| ReleaseFields {
            genre: vec![],
            country: vec![country.to_owned()],
            year_min,
            year_max,
            label: None,
            catalogue_number: None,
            barcode: None,
            artist_id: vec![],
            artist_role: None,
            has_discogs: None,
            has_musicbrainz: None,
            has_holdings: None,
            media_library_id: vec![],
            format: vec![],
            release_type: vec![],
            packaging: vec![],
            packaging_unset: None,
            status: vec![],
            status_unset: None,
            comes_with: vec![],
            comes_with_nothing: None,
        };
        assert!(ReleaseFilter::new(fields(Some(2000), Some(1999), "")).is_err());
        assert!(ReleaseFilter::new(fields(Some(0), None, "")).is_err());
        assert!(ReleaseFilter::new(fields(None, None, "JPN")).is_err());
        assert!(ReleaseFilter::new(fields(None, None, "j1")).is_err());
        let filter = ReleaseFilter::new(fields(Some(5), None, " jp ")).unwrap();
        assert_eq!(filter.year_min.as_deref(), Some("0005"));
        assert_eq!(filter.countries, ["JP"]);
    }

    /// Access can't refuse anyone yet (household access), so the HTTP tests
    /// can't show a Collection being left out; this shows the SQL keeps to
    /// the Collections `access` allows, whatever else is asked.
    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn only_the_visible_collections_are_listed(pool: PgPool) {
        sqlx::raw_sql(
            "INSERT INTO users (issuer, subject, name) VALUES ('t', 'kim', 'Kim');
             INSERT INTO collections (owner_id, name) VALUES (1, 'Seen'), (1, 'Hidden');
             INSERT INTO texts (original) VALUES ('Someone'), ('Title');
             INSERT INTO artists (name_id, sort_name) VALUES (1, 'Someone');
             INSERT INTO artist_credits DEFAULT VALUES;
             INSERT INTO artist_credit_entries (credit_id, position, artist_id) VALUES (1, 0, 1);
             INSERT INTO releases (title_id, artist_credit_id) VALUES (2, 1);
             INSERT INTO copies (collection_id, release_id) VALUES (1, 1), (2, 1), (1, 1);",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let page = Page::new(None, None).unwrap();
        let mut listing = listing(true);
        listing.search = None;
        listing.release = ReleaseFilter::default();
        for (visible, expected) in [(vec![1], vec![1, 3]), (vec![2], vec![2]), (vec![], vec![])] {
            listing.copies = Some(CopyFilter {
                collections: visible,
                sub_locations: true,
                ..CopyFilter::default()
            });
            listing.key = Key::CreatedAt;
            listing.order = Order::Asc;
            let (ids, total) = run(&mut conn, &listing, page).await.unwrap();
            assert_eq!(ids, expected);
            assert_eq!(total, expected.len() as i64);
        }
    }

    /// Prints the plans of typical list queries, run with EXPLAIN ANALYZE
    /// against the database at `DISCURATOR_EXPLAIN_DATABASE_URL`, which
    /// should hold `tests/fixtures/seed.sql`'s household:
    ///
    /// ```text
    /// DISCURATOR_EXPLAIN_DATABASE_URL=postgres://… cargo test -p discurator-server \
    ///     --lib listing::tests::explain -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "needs a seeded database"]
    async fn explain() {
        use serde_json::json;
        let url = std::env::var("DISCURATOR_EXPLAIN_DATABASE_URL")
            .expect("DISCURATOR_EXPLAIN_DATABASE_URL names a seeded database");
        let pool = PgPool::connect(&url).await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let visible: Vec<i64> = sqlx::query_scalar!("SELECT id FROM collections")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
        let room: i64 = sqlx::query_scalar!(
            "SELECT id FROM locations WHERE parent_id IS NULL ORDER BY lower(name) LIMIT 1"
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        // Romaji first: titles sort by their `ja-Latn` Variant where they
        // have one.
        let romaji = Preferences::parse(&["ja-Latn", "*-Latn"]).unwrap();
        let original = Preferences::default();
        let copies = [
            json!({}),
            json!({"preferences": ["ja-Latn", "*-Latn"]}),
            json!({"sort": "date", "offset": 1000, "preferences": ["ja-Latn", "*-Latn"]}),
            json!({"q": "yoru no sora"}),
            json!({"q": "hikaru", "sort": "artist"}),
            json!({"q": "初恋"}),
            // A Track's title, by its Original and its romaji: mostly
            // found by Tracks, a few by Release titles.
            json!({"q": "夜の空"}),
            json!({"q": "yume no hikari"}),
            json!({"q": "deja vu"}),
            json!({"q": "paper hearts anna muller"}),
            // A Genre many have, a Label, and what only the Copy has: its
            // Location and its Collection.
            json!({"q": "rock"}),
            json!({"q": "toshiba"}),
            json!({"q": "shelf"}),
            json!({"q": "attic"}),
            json!({"location_id": [room], "media_condition_min": "VG", "sort": "media_condition"}),
            json!({"media_graded": false, "sort": "media_condition"}),
            json!({"rip_state": ["not_ripped"]}),
            json!({"rip_state": ["accurate", "secure"], "sort": "date"}),
            json!({"genre": ["Rock"], "country": ["JP"], "year_min": 1990, "year_max": 1999,
                   "sort": "date", "order": "desc"}),
            json!({"sort": "location", "offset": 1000}),
            json!({"sort": "collection", "offset": 1000}),
            json!({"sort": "sleeve_condition"}),
            json!({"sort": "kind"}),
            json!({"sort": "rip_state"}),
            json!({"has_holdings": false}),
            json!({"media_library_id": [1], "sort": "artist"}),
        ];
        let releases = [
            json!({"q": "toct-00008"}),
            json!({"sort": "title", "preferences": ["ja-Latn", "*-Latn"]}),
            json!({"q": "hikaru", "preferences": ["ja-Latn", "*-Latn"]}),
            json!({"sort": "artist"}),
            json!({"q": "fantome", "has_discogs": true}),
            // A Medium's title, and an Artist credited on Tracks.
            json!({"q": "tokuten-ban"}),
            json!({"q": "kobayashi ai", "limit": 200}),
            // A title and an Artist together: Western, romanised, in
            // Japanese, partly typed, misspelt, and of common words only.
            json!({"q": "paper hearts anna muller"}),
            json!({"q": "utada hikaru yoru no sora"}),
            json!({"q": "夜の空 宇多田ヒカル"}),
            json!({"q": "velv oce lind"}),
            json!({"q": "electirc dreams olaf holm"}),
            json!({"q": "the blue the golden"}),
            json!({"q": "of the"}),
            // A Genre many have, and a Label.
            json!({"q": "rock"}),
            json!({"q": "toshiba"}),
            json!({"sort": "country"}),
            json!({"sort": "status"}),
            json!({"sort": "copies", "order": "desc"}),
            json!({"sort": "rip_state"}),
        ];
        let mut plans = vec![];
        // The params, and the preferences they are listed for.
        let split = |mut params: serde_json::Value| {
            let preferences = match params.as_object_mut().unwrap().remove("preferences") {
                Some(_) => &romaji,
                None => &original,
            };
            (params, preferences)
        };
        for described in copies {
            let (params, preferences) = split(described.clone());
            let parsed = serde_json::from_value(params).unwrap();
            let (listing, page) = plan_copies(&mut conn, visible.clone(), preferences, parsed)
                .await
                .unwrap();
            plans.push((format!("copies {described}"), listing, page));
        }
        for described in releases {
            let (params, preferences) = split(described.clone());
            let parsed = serde_json::from_value(params).unwrap();
            let (listing, page) = plan_releases(&mut conn, preferences, &visible, parsed)
                .await
                .unwrap();
            plans.push((format!("releases {described}"), listing, page));
        }
        for (what, mut listing, page) in plans {
            // As the lists run them.
            let mut tx = conn.begin().await.unwrap();
            let conn = &mut *tx;
            // Its plan isn't printed, being a checked query, but its time
            // is, from a warm cache too.
            let mut took = std::time::Duration::ZERO;
            for _ in 0..3 {
                let start = std::time::Instant::now();
                listing.start_search(conn).await.unwrap();
                took = start.elapsed();
            }
            println!(
                "=== {what}: across titles and credits, {} found in {took:?}\n",
                listing.across.release_ids.len()
            );
            for part in [Part::Page, Part::Total] {
                // Twice, so the second run is from a warm cache.
                for _ in 0..2 {
                    listing
                        .query("EXPLAIN (ANALYZE, BUFFERS) ", part, page)
                        .0
                        .build_query_scalar::<String>()
                        .fetch_all(&mut *conn)
                        .await
                        .unwrap();
                }
                let plan = listing
                    .query("EXPLAIN (ANALYZE, BUFFERS) ", part, page)
                    .0
                    .build_query_scalar::<String>()
                    .fetch_all(&mut *conn)
                    .await
                    .unwrap();
                let part = if part == Part::Page { "page" } else { "total" };
                println!("=== {what}: {part}\n{}\n", plan.join("\n"));
            }
            // Which Media and Tracks found the page's Releases.
            let (ids, _) = run(&mut *conn, &listing, page).await.unwrap();
            let release_ids: Vec<i64> = if listing.copies.is_some() {
                sqlx::query_scalar!(
                    r#"SELECT release_id AS "id!" FROM copies WHERE id = ANY ($1)"#,
                    &ids
                )
                .fetch_all(&mut *conn)
                .await
                .unwrap()
            } else {
                ids
            };
            let explain = || {
                listing
                    .matches_query("EXPLAIN (ANALYZE, BUFFERS) ", &release_ids)
                    .map(|query| query.0)
            };
            let Some(_) = explain() else { continue };
            for _ in 0..2 {
                explain()
                    .unwrap()
                    .build_query_scalar::<String>()
                    .fetch_all(&mut *conn)
                    .await
                    .unwrap();
            }
            let plan = explain()
                .unwrap()
                .build_query_scalar::<String>()
                .fetch_all(&mut *conn)
                .await
                .unwrap();
            println!("=== {what}: matched\n{}\n", plan.join("\n"));
        }
    }
}
