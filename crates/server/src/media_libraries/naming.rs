//! Naming patterns: how a Media library names the folders and files of a
//! Release.
//!
//! A library has three patterns. The **folder pattern** names the Release's
//! folder under the library's root, and may have several levels separated
//! by `/` (`{album_artist}/<{year} - >{album}`). The **Medium pattern** names
//! a subfolder for each Medium, used only when the Release has more than one
//! (`CD{disc}`); empty, a Release's Media share its folder, and the track
//! pattern must tell them apart with `{disc}`. The **track pattern** names
//! each Track's file, without its extension (`{track:02} - {title}`).
//!
//! # The template language
//!
//! - `{field}` is replaced by the field's value ([`Field`] lists them). A
//!   number can be padded with zeroes to a width: `{track:02}` is `01`.
//! - `<…>` is an optional part, left out when any field in it has no value:
//!   `<{year} - >{album}` is `1999 - First Love`, or `First Love` without a
//!   date. `<` and `>` are free for this because no filesystem allows them
//!   in names. Optional parts don't nest and hold at least one field.
//! - `{{` and `}}` are a literal `{` and `}`.
//! - `/` separates folder levels, in the folder pattern only.
//! - Anything else is literal text, except the characters some filesystem
//!   reserves (`\ : * ? " |`) and control characters, which a pattern
//!   can't have.
//!
//! Patterns are checked when they are saved ([`Naming::parse`]): unknown
//! fields, fields the pattern can't use (a Track's title in the folder
//! pattern), and patterns that would give two files the same name are
//! refused. Values are made safe with [`super::sanitise`] before they go in,
//! so a `/` in a title never becomes a folder, and each name the pattern
//! renders is made safe as a whole afterwards.
//!
//! # Holdings side by side
//!
//! When a library keeps more than one Holding that renders to the same
//! folder (two pressings of one album, say), every one after the first gets
//! a distinguishing number, `2`, `3`, …: `{holding}` in the folder pattern
//! puts it where the pattern says, and is empty for the first. Without
//! `{holding}`, ` [2]` is added to the end of the folder's last level, and
//! kept even when the name is cut to length. Which Holding gets which number
//! is the Holdings' to decide.
//!
//! The number must always show, or two Holdings would share a folder. So
//! `{holding}` may be in an optional part only of its own (`< [{holding}]>`,
//! not `< ({year} {holding})>`, which would be left out for the first
//! Holding, and for the others whenever the year is unknown). And where the
//! number doesn't make it into the folder even so, because a long name was
//! cut before it, ` [2]` is added at the end as if there were no
//! `{holding}`.

use std::{collections::HashMap, fmt, num::NonZeroU32};

use serde::Serialize;
use utoipa::ToSchema;

use super::sanitise;
use crate::{
    releases::{Medium, Release, Track},
    text::Preferences,
};

/// The extension of every file a Rip writes: Rips are FLAC only. A
/// Holding's files in other formats are renamed with their own
/// (`holdings::rename`).
pub const EXTENSION: &str = "flac";

/// The longest pattern, in characters.
pub const PATTERN_MAX_CHARS: usize = 500;

/// What a library uses when it doesn't say.
pub const DEFAULT_FOLDER_PATTERN: &str = "{album_artist}/<{year} - >{album}";
pub const DEFAULT_MEDIUM_PATTERN: &str = "CD{disc}";
pub const DEFAULT_TRACK_PATTERN: &str = "{track:02} - {title}";

/// The widest a number can be padded to.
const WIDTH_MAX: u8 = 9;

/// Whose field a [`Field`] is, which decides the patterns that can use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Release,
    Medium,
    Track,
}

/// A value a pattern can put in a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// `album_artist`: the Release's Artist credit.
    AlbumArtist,
    /// `album`: the Release's title.
    Album,
    /// `year`: the year of the Release's date.
    Year,
    /// `date`: the Release's date as precise as it is known, `1999-03-10`.
    Date,
    /// `label`, `catalogue_number`, `barcode`, `country` (ISO 3166-1
    /// alpha-2) and `genre`: the Release's.
    Label,
    CatalogueNumber,
    Barcode,
    Country,
    Genre,
    /// `type`: the Release type, as people read it (`Album`, `EP`, …);
    /// no value while unknown (#499).
    Type,
    /// `disc_count`: how many Media the Release has.
    DiscCount,
    /// `holding`: the number telling this Holding apart from others in the
    /// same folder; no value for the first (see the module docs).
    Holding,
    /// `disc`: the Medium's position, 1, 2, ….
    Disc,
    /// `disc_title`: the Medium's own title, such as "Bonus Disc".
    DiscTitle,
    /// `track_count`: how many Tracks the Medium has.
    TrackCount,
    /// `track`: the Track's position on its Medium, 1, 2, ….
    Track,
    /// `track_number`: the Track's number as printed, such as `A1`.
    TrackNumber,
    /// `title`: the Track's title.
    Title,
    /// `artist`: the Track's Artist credit, or else the Release's.
    Artist,
}

impl Field {
    pub const ALL: [Field; 19] = [
        Field::AlbumArtist,
        Field::Album,
        Field::Year,
        Field::Date,
        Field::Label,
        Field::CatalogueNumber,
        Field::Barcode,
        Field::Country,
        Field::Genre,
        Field::Type,
        Field::DiscCount,
        Field::Holding,
        Field::Disc,
        Field::DiscTitle,
        Field::TrackCount,
        Field::Track,
        Field::TrackNumber,
        Field::Title,
        Field::Artist,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::AlbumArtist => "album_artist",
            Self::Album => "album",
            Self::Year => "year",
            Self::Date => "date",
            Self::Label => "label",
            Self::CatalogueNumber => "catalogue_number",
            Self::Barcode => "barcode",
            Self::Country => "country",
            Self::Genre => "genre",
            Self::Type => "type",
            Self::DiscCount => "disc_count",
            Self::Holding => "holding",
            Self::Disc => "disc",
            Self::DiscTitle => "disc_title",
            Self::TrackCount => "track_count",
            Self::Track => "track",
            Self::TrackNumber => "track_number",
            Self::Title => "title",
            Self::Artist => "artist",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.name() == name)
    }

    pub fn level(self) -> Level {
        match self {
            Self::Disc | Self::DiscTitle | Self::TrackCount => Level::Medium,
            Self::Track | Self::TrackNumber | Self::Title | Self::Artist => Level::Track,
            _ => Level::Release,
        }
    }

    /// Whether its value is a number, which can be padded.
    pub fn is_number(self) -> bool {
        matches!(
            self,
            Self::DiscCount | Self::Holding | Self::Disc | Self::TrackCount | Self::Track
        )
    }
}

/// Which of a library's patterns a pattern is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Medium,
    Track,
}

impl Kind {
    fn noun(self) -> &'static str {
        match self {
            Self::Folder => "folder pattern",
            Self::Medium => "Medium pattern",
            Self::Track => "track pattern",
        }
    }

    /// The most detailed level of field it can use.
    fn level(self) -> Level {
        match self {
            Self::Folder => Level::Release,
            Self::Medium => Level::Medium,
            Self::Track => Level::Track,
        }
    }
}

/// Why a pattern was refused, for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError {
    pub kind: Kind,
    pub reason: String,
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the {}: {}", self.kind.noun(), self.reason)
    }
}

impl std::error::Error for PatternError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Field { field: Field, width: u8 },
    Optional(Vec<Piece>),
}

/// One parsed pattern: the levels it names (one, except for a folder
/// pattern with `/`), each a sequence of pieces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    kind: Kind,
    levels: Vec<Vec<Piece>>,
    /// Per level: whether it is an optional level, `<{type}/>`, left out
    /// of the folder when its optional part is (#499).
    optional_levels: Vec<bool>,
}

impl Pattern {
    /// Parse and check `source` as a pattern of `kind`. An empty Medium
    /// pattern is allowed (and means none); see [`Naming::parse`].
    pub fn parse(source: &str, kind: Kind) -> Result<Self, PatternError> {
        Self::parse_as(source, kind, Rules::Saving)
    }

    fn parse_as(source: &str, kind: Kind, rules: Rules) -> Result<Self, PatternError> {
        let error = |reason: String| PatternError { kind, reason };
        if source.chars().count() > PATTERN_MAX_CHARS {
            return Err(error(format!(
                "it is longer than {PATTERN_MAX_CHARS} characters"
            )));
        }
        if source.trim().is_empty() {
            return Err(error("it is empty".to_owned()));
        }
        let mut levels = vec![Vec::new()];
        let mut optional_levels = vec![false];
        // The optional part being read, if any.
        let mut optional: Option<Vec<Piece>> = None;
        // Whether that optional part is a whole level, `<…/>`.
        let mut optional_level = false;
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            let piece = match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    Piece::Text("{".to_owned())
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    Piece::Text("}".to_owned())
                }
                '{' => {
                    let mut inside = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(c) => inside.push(c),
                            None => {
                                return Err(error(format!("`{{{inside}` has no closing `}}`")));
                            }
                        }
                    }
                    field(&inside, kind).map_err(error)?
                }
                '}' => {
                    return Err(error(
                        "a `}` without its `{` (write `}}` for a literal one)".to_owned(),
                    ));
                }
                '<' => {
                    if optional.is_some() {
                        return Err(error("optional parts `<…>` can't nest".to_owned()));
                    }
                    optional = Some(Vec::new());
                    continue;
                }
                '>' => {
                    let Some(pieces) = optional.take() else {
                        return Err(error("a `>` without its `<`".to_owned()));
                    };
                    if !pieces
                        .iter()
                        .any(|piece| matches!(piece, Piece::Field { .. }))
                    {
                        return Err(error(
                            "an optional part `<…>` must have a field in it".to_owned(),
                        ));
                    }
                    let holding = pieces.iter().any(|piece| {
                        matches!(
                            piece,
                            Piece::Field {
                                field: Field::Holding,
                                ..
                            }
                        )
                    });
                    let others = pieces.iter().any(|piece| {
                        matches!(piece, Piece::Field { field, .. } if *field != Field::Holding)
                    });
                    if rules == Rules::Saving && holding && others {
                        return Err(error(
                            "`{holding}` must be in an optional part of its own, as in \
                             `{album}< [{holding}]>`: it has no value for the first Holding, \
                             so an optional part with it is always left out for that one, \
                             and for the others whenever another field in it has no value"
                                .to_owned(),
                        ));
                    }
                    if optional_level {
                        // The level is this part alone; the next one starts.
                        optional_level = false;
                        let level = levels.last_mut().expect("there is a level");
                        level.push(Piece::Optional(pieces));
                        *optional_levels.last_mut().expect("there is a level") = true;
                        levels.push(Vec::new());
                        optional_levels.push(false);
                        continue;
                    }
                    Piece::Optional(pieces)
                }
                '/' if kind == Kind::Folder => {
                    if optional.is_some() {
                        // A whole level can be optional: `<{type}/>` at the
                        // start of a level.
                        if chars.peek() == Some(&'>') && levels.last().is_some_and(Vec::is_empty) {
                            optional_level = true;
                            continue;
                        }
                        return Err(error(
                            "a `/` can be inside an optional part `<…>` only at its end, \
                             making a whole folder level optional, as in `<{type}/>{album}`"
                                .to_owned(),
                        ));
                    }
                    levels.push(Vec::new());
                    optional_levels.push(false);
                    continue;
                }
                '/' => {
                    return Err(error(
                        "it names one folder or file, so it can't have `/`".to_owned(),
                    ));
                }
                c if sanitise::is_reserved(c) => {
                    return Err(error(format!(
                        "`{c}` isn't allowed in file names on Windows and exFAT"
                    )));
                }
                c if sanitise::is_dropped(c) => {
                    return Err(error(format!(
                        "it has the control character U+{:04X}",
                        u32::from(c)
                    )));
                }
                c => Piece::Text(c.to_string()),
            };
            match &mut optional {
                Some(pieces) => pieces.push(piece),
                None => levels.last_mut().expect("there is a level").push(piece),
            }
        }
        if optional.is_some() {
            return Err(error("a `<` without its `>`".to_owned()));
        }
        for level in &levels {
            let has_field = level.iter().any(|piece| !matches!(piece, Piece::Text(_)));
            let text: String = level
                .iter()
                .filter_map(|piece| match piece {
                    Piece::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            if !has_field && text.trim_matches(['.', ' ']).is_empty() {
                return Err(error(if text.is_empty() {
                    "it has an empty folder name: a `/` at the start or the end, or `//`".to_owned()
                } else {
                    format!("`{text}` isn't a usable name")
                }));
            }
        }
        Ok(Self {
            kind,
            levels: levels.into_iter().map(merge_text).collect(),
            optional_levels,
        })
    }

    /// Whether the pattern has `field`; with `required`, outside any
    /// optional part, so it always shows.
    fn has(&self, field: Field, required: bool) -> bool {
        fn within(pieces: &[Piece], field: Field, required: bool) -> bool {
            pieces.iter().any(|piece| match piece {
                Piece::Field { field: f, .. } => *f == field,
                Piece::Optional(inner) => !required && within(inner, field, required),
                Piece::Text(_) => false,
            })
        }
        self.levels
            .iter()
            .any(|level| within(level, field, required))
    }
}

/// Which rules a pattern is checked by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rules {
    /// All of them: the pattern is being saved, or tried out.
    Saving,
    /// Not those added since patterns could be saved without them, so a
    /// library saved before still loads: `{holding}` sharing an optional
    /// part (which rendering makes up for, see [`Naming::render`]).
    Stored,
}

/// The field `{inside}` names, as a piece of a pattern of `kind`.
fn field(inside: &str, kind: Kind) -> Result<Piece, String> {
    let (name, width) = match inside.split_once(':') {
        Some((name, spec)) => (name, Some(spec)),
        None => (inside, None),
    };
    let Some(field) = Field::parse(name) else {
        let names: Vec<&str> = Field::ALL.iter().map(|field| field.name()).collect();
        return Err(format!(
            "`{{{inside}}}` isn't a field; the fields are {}",
            names.join(", ")
        ));
    };
    if field.level() > kind.level() {
        let whose = match field.level() {
            Level::Medium => "a Medium's",
            _ => "a Track's",
        };
        return Err(format!(
            "`{{{name}}}` is {whose}, which the {} can't use",
            kind.noun()
        ));
    }
    if field == Field::Holding && kind != Kind::Folder {
        return Err("`{holding}` can only be in the folder pattern".to_owned());
    }
    let width = match width {
        None => 0,
        Some(_) if !field.is_number() => {
            return Err(format!("`{{{inside}}}`: only numbers can be padded"));
        }
        Some(spec) => match spec.strip_prefix('0').and_then(|w| w.parse::<u8>().ok()) {
            Some(width @ 1..=WIDTH_MAX) if spec.len() == 2 => width,
            _ => {
                return Err(format!(
                    "`{{{inside}}}`: padding is `:0` and a width from 1 to {WIDTH_MAX}, as in \
                     `{{track:02}}`"
                ));
            }
        },
    };
    Ok(Piece::Field { field, width })
}

/// `pieces` with neighbouring text joined.
fn merge_text(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match (merged.last_mut(), piece) {
            (Some(Piece::Text(last)), Piece::Text(text)) => last.push_str(&text),
            (_, Piece::Optional(inner)) => merged.push(Piece::Optional(merge_text(inner))),
            (_, piece) => merged.push(piece),
        }
    }
    merged
}

/// A library's three patterns, checked together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Naming {
    folder: Pattern,
    /// `None` when the Media of a Release share its folder.
    medium: Option<Pattern>,
    track: Pattern,
}

impl Naming {
    /// Parse and check a library's patterns. Besides each pattern's own
    /// rules, the track pattern must always show `{track}` or
    /// `{track_number}` (outside any optional part), so no two Tracks of a
    /// Medium get the same name, and with no Medium pattern also `{disc}`,
    /// so no two Media do; a Medium pattern must always show `{disc}`.
    pub fn parse(folder: &str, medium: &str, track: &str) -> Result<Self, PatternError> {
        Self::parse_as(folder, medium, track, Rules::Saving)
    }

    /// A library's stored patterns, which [`Naming::parse`] accepted when
    /// they were saved. Rules added since are left out, so a library saved
    /// before them keeps working; it meets them when it is next saved.
    pub fn load(folder: &str, medium: &str, track: &str) -> Result<Self, PatternError> {
        Self::parse_as(folder, medium, track, Rules::Stored)
    }

    fn parse_as(
        folder: &str,
        medium: &str,
        track: &str,
        rules: Rules,
    ) -> Result<Self, PatternError> {
        let folder = Pattern::parse_as(folder, Kind::Folder, rules)?;
        let medium = if medium.is_empty() {
            None
        } else {
            Some(Pattern::parse_as(medium, Kind::Medium, rules)?)
        };
        let track = Pattern::parse_as(track, Kind::Track, rules)?;
        if !track.has(Field::Track, true) && !track.has(Field::TrackNumber, true) {
            return Err(PatternError {
                kind: Kind::Track,
                reason: "it must have `{track}` or `{track_number}`, outside any optional \
                         part, or two Tracks could get the same name"
                    .to_owned(),
            });
        }
        match &medium {
            Some(medium) if !medium.has(Field::Disc, true) => {
                return Err(PatternError {
                    kind: Kind::Medium,
                    reason: "it must have `{disc}`, outside any optional part, or two Media \
                             could get the same folder"
                        .to_owned(),
                });
            }
            None if !track.has(Field::Disc, true) => {
                return Err(PatternError {
                    kind: Kind::Track,
                    reason: "without a Medium pattern, it must have `{disc}`, outside any \
                             optional part, or the Tracks of two Media could get the same \
                             name"
                        .to_owned(),
                });
            }
            _ => {}
        }
        Ok(Self {
            folder,
            medium,
            track,
        })
    }

    /// Where the Release's files go, relative to the library's root, with
    /// names in the forms `preferences` picks. `holding` is the
    /// distinguishing number of a Holding that isn't the first in its
    /// folder (see the module docs). The number always shows whole: where
    /// the folder pattern's `{holding}` doesn't make it into the folder
    /// (cut off with a long name, or in an optional part left out in a
    /// stored pattern), ` [n]` is added as if there were no `{holding}`.
    pub fn render(
        &self,
        release: &Release,
        preferences: &Preferences,
        holding: Option<NonZeroU32>,
    ) -> Layout {
        let holding = holding.filter(|n| n.get() > 1);
        let context = Context {
            release,
            preferences,
            holding,
            medium: None,
            track: None,
        };
        let folder = match holding {
            None => self.render_folder(&context, None),
            Some(n) if !self.folder.has(Field::Holding, false) => {
                self.render_folder(&context, Some(n))
            }
            Some(n) => {
                // The number shows whole if its last digit does, because
                // names are only ever cut at the end: so if the folder for
                // a number with another last digit is the same, it doesn't.
                let other = if n.get() % 10 == 9 {
                    n.get() - 1
                } else {
                    n.get() + 1
                };
                let other = Context {
                    holding: NonZeroU32::new(other),
                    ..context
                };
                let folder = self.render_folder(&context, None);
                if folder == self.render_folder(&other, None) {
                    self.render_folder(&context, Some(n))
                } else {
                    folder
                }
            }
        };

        let separate_media = release.media.len() > 1;
        let mut files = Vec::new();
        for medium in &release.media {
            let context = Context {
                medium: Some(medium),
                ..context
            };
            let medium_folder = match &self.medium {
                Some(pattern) if separate_media => Some(sanitise::component(
                    &render_pieces(&pattern.levels[0], &context),
                    "",
                )),
                _ => None,
            };
            for track in &medium.tracks {
                let context = Context {
                    track: Some(track),
                    ..context
                };
                let name =
                    sanitise::component(&render_pieces(&self.track.levels[0], &context), EXTENSION);
                let path = match &medium_folder {
                    Some(medium_folder) => format!("{folder}/{medium_folder}/{name}"),
                    None => format!("{folder}/{name}"),
                };
                files.push(TrackFile {
                    medium_id: medium.id,
                    track_id: track.id,
                    path,
                });
            }
        }
        let collisions = collisions(&files);
        Layout {
            folder,
            files,
            collisions,
        }
    }

    /// The Release's folder, with ` [n]` at the end of its last level for
    /// `suffix`.
    fn render_folder(&self, context: &Context, suffix: Option<NonZeroU32>) -> String {
        let last = self.folder.levels.len() - 1;
        let mut folder: Vec<String> = Vec::with_capacity(self.folder.levels.len());
        for (i, level) in self.folder.levels.iter().enumerate() {
            let suffix = match suffix {
                Some(n) if i == last => format!(" [{n}]"),
                _ => String::new(),
            };
            let text = render_pieces(level, context);
            if self.folder.optional_levels[i] && text.is_empty() {
                continue;
            }
            folder.push(sanitise::component_with_suffix(&text, &suffix, ""));
        }
        folder.join("/")
    }
}

/// Where a Release's files go in a library, relative to its root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Layout {
    /// The Release's folder.
    #[schema(example = "Utada Hikaru/1999 - First Love")]
    pub folder: String,
    /// One per Track, in Medium and then Track order.
    pub files: Vec<TrackFile>,
    /// Paths more than one Track got, compared as Windows, macOS and exFAT
    /// compare names (ignoring case). Rendering can only give two Tracks
    /// the same name when a long name is cut short, or two names differ
    /// only in case or in characters that were replaced. Empty, normally.
    pub collisions: Vec<String>,
}

/// Where one Track's file goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TrackFile {
    pub medium_id: i64,
    pub track_id: i64,
    /// Relative to the library's root, with the Release's folder.
    #[schema(example = "Utada Hikaru/1999 - First Love/01 - Automatic.flac")]
    pub path: String,
}

/// Every path in `files` that another file has too, ignoring case.
fn collisions(files: &[TrackFile]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for file in files {
        *seen.entry(file.path.to_lowercase()).or_default() += 1;
    }
    let mut listed = std::collections::HashSet::new();
    files
        .iter()
        .filter(|file| seen[&file.path.to_lowercase()] > 1 && listed.insert(&file.path))
        .map(|file| file.path.clone())
        .collect()
}

/// What the fields of a pattern are taken from.
#[derive(Clone, Copy)]
struct Context<'a> {
    release: &'a Release,
    preferences: &'a Preferences,
    holding: Option<NonZeroU32>,
    medium: Option<&'a Medium>,
    track: Option<&'a Track>,
}

impl Context<'_> {
    /// The value of `field`, made safe to go into a name; `None` when it
    /// has none, or nothing is left of it.
    fn value(&self, field: Field, width: u8) -> Option<String> {
        let release = self.release;
        let number = |n: Option<i64>| n.map(|n| format!("{n:0width$}", width = usize::from(width)));
        let text = match field {
            Field::AlbumArtist => Some(release.artist_credit.resolve(self.preferences)),
            Field::Album => Some(release.title.resolve(self.preferences).value().to_owned()),
            Field::Year => release
                .date
                .as_ref()
                .map(|date| date.as_str()[..4].to_owned()),
            Field::Date => release.date.as_ref().map(|date| date.as_str().to_owned()),
            Field::Label => release.label.clone(),
            Field::CatalogueNumber => release.catalogue_number.clone(),
            Field::Barcode => release.barcode.clone(),
            Field::Country => release.country.clone(),
            Field::Genre => release.genre.clone(),
            Field::Type => release.release_type.map(|kind| kind.name().to_owned()),
            Field::DiscCount => number(Some(release.media.len() as i64)),
            Field::Holding => number(self.holding.map(|n| i64::from(n.get()))),
            Field::Disc => number(self.medium.map(|medium| i64::from(medium.position))),
            Field::DiscTitle => self
                .medium
                .and_then(|medium| medium.title.as_ref())
                .map(|title| title.resolve(self.preferences).value().to_owned()),
            Field::TrackCount => number(self.medium.map(|medium| medium.tracks.len() as i64)),
            Field::Track => number(self.track.map(|track| i64::from(track.position))),
            Field::TrackNumber => self.track.map(|track| track.number.clone()),
            Field::Title => self
                .track
                .map(|track| track.title.resolve(self.preferences).value().to_owned()),
            Field::Artist => self.track.map(|track| {
                track
                    .artist_credit
                    .as_ref()
                    .unwrap_or(&release.artist_credit)
                    .resolve(self.preferences)
            }),
        }?;
        let text = sanitise::scrub(&text);
        (!text.is_empty()).then_some(text)
    }
}

/// `pieces` filled in from `context`. Outside an optional part, a field
/// without a value is just left out.
fn render_pieces(pieces: &[Piece], context: &Context) -> String {
    let mut rendered = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => rendered.push_str(text),
            Piece::Field { field, width } => {
                if let Some(value) = context.value(*field, *width) {
                    rendered.push_str(&value);
                }
            }
            Piece::Optional(inner) => {
                if let Some(text) = render_optional(inner, context) {
                    rendered.push_str(&text);
                }
            }
        }
    }
    rendered
}

/// An optional part filled in, or `None` when one of its fields has no
/// value.
fn render_optional(pieces: &[Piece], context: &Context) -> Option<String> {
    let mut rendered = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => rendered.push_str(text),
            Piece::Field { field, width } => rendered.push_str(&context.value(*field, *width)?),
            Piece::Optional(_) => unreachable!("optional parts don't nest"),
        }
    }
    Some(rendered)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::{
        artist_credits::{ArtistCredit, ArtistCreditEntry},
        artists::Artist,
        releases::PartialDate,
        text::Text,
    };

    fn text(original: &str, variants: &[(&str, &str)]) -> Text {
        Text::new(original, variants.iter().copied()).unwrap()
    }

    fn credit(name: Text) -> ArtistCredit {
        ArtistCredit {
            original: name.original().to_owned(),
            entries: vec![ArtistCreditEntry {
                artist: Artist {
                    id: 1,
                    name,
                    sort_name: String::new(),
                    musicbrainz_id: None,
                    discogs_id: None,
                    artist_type: None,
                    area: None,
                    country: None,
                    begin_date: None,
                    end_date: None,
                    disambiguation: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                    revision: 1,
                },
                credited_name: None,
                join_phrase: String::new(),
            }],
        }
    }

    fn track(id: i64, position: i16, title: Text) -> Track {
        Track {
            id,
            position,
            number: position.to_string(),
            title,
            artist_credit: None,
            length_ms: None,
            musicbrainz_recording_id: None,
            musicbrainz_track_id: None,
            isrcs: Vec::new(),
        }
    }

    /// First Love, with romanised Variants, on `media` discs of two Tracks.
    fn release(media: i16) -> Release {
        Release {
            id: 1,
            title: text("First Love", &[]),
            artist_credit: credit(text("宇多田ヒカル", &[("ja-Latn", "Utada Hikaru")])),
            date: Some(PartialDate::parse("1999-03-10").unwrap()),
            labels: vec![crate::releases::ReleaseLabel::new(
                Some("EMI"),
                Some("TOCT-24067"),
            )],
            label: Some("EMI".to_owned()),
            catalogue_number: Some("TOCT-24067".to_owned()),
            barcode: None,
            country: Some("JP".to_owned()),
            genres: Vec::new(),
            genre: None,
            release_type: None,
            packaging: None,
            comes_with: Vec::new(),
            status: None,
            original_date: None,
            notes: None,
            musicbrainz_id: None,
            musicbrainz_release_group_id: None,
            discogs_id: None,
            media: (1..=media)
                .map(|position| Medium {
                    id: i64::from(position) * 10,
                    position,
                    title: None,
                    format: crate::formats::Format::Cd,
                    disc_ids: Vec::new(),
                    tracks: vec![
                        track(i64::from(position) * 10 + 1, 1, text("Automatic", &[])),
                        track(
                            i64::from(position) * 10 + 2,
                            2,
                            text("甘いワナ", &[("ja-Latn", "Amai Wana")]),
                        ),
                    ],
                })
                .collect(),
            front_image: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revision: 1,
        }
    }

    fn naming(folder: &str, medium: &str, track: &str) -> Naming {
        Naming::parse(folder, medium, track).unwrap()
    }

    fn defaults() -> Naming {
        naming(
            DEFAULT_FOLDER_PATTERN,
            DEFAULT_MEDIUM_PATTERN,
            DEFAULT_TRACK_PATTERN,
        )
    }

    fn paths(layout: &Layout) -> Vec<&str> {
        layout.files.iter().map(|file| file.path.as_str()).collect()
    }

    fn originals() -> Preferences {
        Preferences::default()
    }

    fn romanised() -> Preferences {
        Preferences::parse(&["ja-Latn"]).unwrap()
    }

    fn refused(folder: &str, medium: &str, track: &str) -> PatternError {
        Naming::parse(folder, medium, track).unwrap_err()
    }

    #[test]
    fn the_defaults_name_a_release() {
        let layout = defaults().render(&release(1), &originals(), None);
        assert_eq!(layout.folder, "宇多田ヒカル/1999 - First Love");
        assert_eq!(
            paths(&layout),
            [
                "宇多田ヒカル/1999 - First Love/01 - Automatic.flac",
                "宇多田ヒカル/1999 - First Love/02 - 甘いワナ.flac",
            ]
        );
        assert_eq!(layout.files[1].track_id, 12);
        assert_eq!(layout.files[1].medium_id, 10);
        assert!(layout.collisions.is_empty());
    }

    #[test]
    fn paths_take_the_forms_the_preferences_pick() {
        let layout = defaults().render(&release(1), &romanised(), None);
        assert_eq!(
            paths(&layout),
            [
                "Utada Hikaru/1999 - First Love/01 - Automatic.flac",
                "Utada Hikaru/1999 - First Love/02 - Amai Wana.flac",
            ]
        );
    }

    #[test]
    fn media_get_their_own_folders_only_when_there_are_several() {
        let layout = defaults().render(&release(2), &originals(), None);
        assert_eq!(
            paths(&layout),
            [
                "宇多田ヒカル/1999 - First Love/CD1/01 - Automatic.flac",
                "宇多田ヒカル/1999 - First Love/CD1/02 - 甘いワナ.flac",
                "宇多田ヒカル/1999 - First Love/CD2/01 - Automatic.flac",
                "宇多田ヒカル/1999 - First Love/CD2/02 - 甘いワナ.flac",
            ]
        );
        // Without a Medium pattern they share the folder, told apart by the
        // track pattern.
        let flat = naming(DEFAULT_FOLDER_PATTERN, "", "{disc}-{track:02} {title}");
        assert_eq!(
            paths(&flat.render(&release(2), &originals(), None))[2],
            "宇多田ヒカル/1999 - First Love/2-01 Automatic.flac"
        );
        assert_eq!(
            paths(&flat.render(&release(1), &originals(), None))[0],
            "宇多田ヒカル/1999 - First Love/1-01 Automatic.flac"
        );
    }

    #[test]
    fn every_field_has_its_value() {
        let mut release = release(2);
        release.media[1].title = Some(text("ボーナス", &[("ja-Latn", "Bonus")]));
        release.media[1].tracks[0].number = "B1".to_owned();
        release.media[1].tracks[0].artist_credit = Some(credit(text("椎名林檎", &[])));
        let all = naming(
            "{album_artist} {album} {year} {date} {label} {catalogue_number} {country} \
             {disc_count}",
            "{disc} {disc_title} {track_count}",
            "{track} {track_number} {title} {artist} {disc:03}",
        );
        let layout = all.render(&release, &romanised(), None);
        assert_eq!(
            layout.files[2].path,
            "Utada Hikaru First Love 1999 1999-03-10 EMI TOCT-24067 JP 2/2 Bonus 2/1 B1 \
             Automatic 椎名林檎 002.flac"
        );
        assert_eq!(
            layout.files[3].path,
            "Utada Hikaru First Love 1999 1999-03-10 EMI TOCT-24067 JP 2/2 Bonus 2/2 2 Amai \
             Wana Utada Hikaru 002.flac"
        );
        // Without a value, a field outside an optional part is just empty.
        let first = &layout.files[0].path;
        assert!(first.contains("/1 2/"), "{first}");
    }

    #[test]
    fn the_release_type_names_folders_when_known() {
        let pattern = naming("<{type}/>{album_artist}/{album}", "", "{disc}{track}");
        assert_eq!(
            pattern.render(&release(1), &originals(), None).folder,
            "宇多田ヒカル/First Love"
        );
        let mut live = release(1);
        live.release_type = Some(crate::release_types::ReleaseType::Ep);
        assert_eq!(
            pattern.render(&live, &originals(), None).folder,
            "EP/宇多田ヒカル/First Love"
        );
    }

    #[test]
    fn optional_parts_go_when_a_field_in_them_has_none() {
        let mut undated = release(1);
        undated.date = None;
        let pattern = naming(
            "{album_artist}/<{year} - >{album}< [{barcode}]>",
            "",
            "{disc}{track}",
        );
        assert_eq!(
            pattern.render(&undated, &originals(), None).folder,
            "宇多田ヒカル/First Love"
        );
        let mut dated = release(1);
        dated.barcode = Some("4988006158620".to_owned());
        assert_eq!(
            pattern.render(&dated, &originals(), None).folder,
            "宇多田ヒカル/1999 - First Love [4988006158620]"
        );
        // A value with nothing safe left in it counts as none.
        let mut odd = release(1);
        odd.label = Some("???".to_owned());
        assert_eq!(
            naming("{album}< ({label})>", "", "{disc}{track}")
                .render(&odd, &originals(), None)
                .folder,
            "First Love"
        );
    }

    #[test]
    fn values_cant_add_levels_or_escape_the_folder() {
        let mut release = release(1);
        release.title = text("../../etc", &[]);
        release.artist_credit = credit(text("AC/DC", &[]));
        release.media[0].tracks[0].title = text("..", &[]);
        let layout = defaults().render(&release, &originals(), None);
        assert_eq!(layout.folder, "AC-DC/1999 - ..-..-etc");
        // Trailing dots and spaces go, as Windows would drop them.
        assert_eq!(layout.files[0].path, "AC-DC/1999 - ..-..-etc/01 -.flac");
        for file in &layout.files {
            assert!(!file.path.starts_with('/'));
            assert!(
                file.path
                    .split('/')
                    .all(|level| level != ".." && level != ".")
            );
            assert_eq!(file.path.split('/').count(), 3, "{}", file.path);
        }
        // A value that is a whole name is made safe as one.
        let bare = naming("{album}", "", "{disc}{track}");
        // A whole name loses its leading dots, which would hide it.
        assert_eq!(bare.render(&release, &originals(), None).folder, "-..-etc");
        release.title = text("...", &[]);
        assert_eq!(bare.render(&release, &originals(), None).folder, "_");
        release.title = text("CON", &[]);
        assert_eq!(bare.render(&release, &originals(), None).folder, "_CON");
    }

    #[test]
    fn names_are_made_safe() {
        let mut release = release(1);
        release.title = text("Alien: Resurrection?", &[]);
        release.media[0].tracks[0].title = text("What\u{202E}?\t ", &[]);
        let layout = defaults().render(&release, &originals(), None);
        assert_eq!(layout.folder, "宇多田ヒカル/1999 - Alien - Resurrection");
        assert_eq!(
            layout.files[0].path,
            "宇多田ヒカル/1999 - Alien - Resurrection/01 - What.flac"
        );
        release.title = text(&"東".repeat(200), &[]);
        let layout = defaults().render(&release, &originals(), None);
        let album = layout.folder.split('/').nth(1).unwrap();
        assert!(album.len() <= sanitise::MAX_COMPONENT_BYTES);
    }

    #[test]
    fn a_holding_after_the_first_is_told_apart() {
        let one = NonZeroU32::new(1);
        let two = NonZeroU32::new(2);
        assert_eq!(
            defaults().render(&release(1), &originals(), one).folder,
            "宇多田ヒカル/1999 - First Love"
        );
        let second = defaults().render(&release(1), &originals(), two);
        assert_eq!(second.folder, "宇多田ヒカル/1999 - First Love [2]");
        assert_eq!(
            second.files[0].path,
            "宇多田ヒカル/1999 - First Love [2]/01 - Automatic.flac"
        );
        // Where the pattern says, when it says.
        let placed = naming("{album_artist}/<({holding}) >{album}", "", "{disc}{track}");
        assert_eq!(
            placed.render(&release(1), &originals(), two).folder,
            "宇多田ヒカル/(2) First Love"
        );
        assert_eq!(
            placed.render(&release(1), &originals(), None).folder,
            "宇多田ヒカル/First Love"
        );
        // Kept even when the name is cut to length.
        let mut long = release(1);
        long.title = text(&"x".repeat(300), &[]);
        let folder = defaults().render(&long, &originals(), two).folder;
        assert!(folder.ends_with("x [2]"), "{folder}");
        assert!(
            folder
                .split('/')
                .all(|level| level.len() <= sanitise::MAX_COMPONENT_BYTES)
        );
    }

    #[test]
    fn holding_cant_share_an_optional_part_with_other_fields() {
        // It has no value for the first Holding, so the whole part would go
        // for it, and for the others whenever the other field has none.
        let error = refused("{album}< ({year} {holding})>", "", "{disc}{track}");
        assert_eq!(error.kind, Kind::Folder);
        assert!(
            error.reason.contains("an optional part of its own"),
            "{error}"
        );
        assert!(error.reason.contains("< [{holding}]>"), "{error}");
        refused("<{holding}{disc_count} >{album}", "", "{disc}{track}");
        // On its own, with text around it, it is fine.
        for pattern in [
            "{album}< [{holding}]>",
            "{album}< ({year})>< [{holding}]>",
            "<{holding:02} >{album}",
            "{album} {holding}",
        ] {
            assert!(
                Naming::parse(pattern, "", "{disc}{track}").is_ok(),
                "{pattern}"
            );
        }
    }

    #[test]
    fn a_stored_pattern_refused_since_still_loads_and_tells_holdings_apart() {
        let stored = Naming::load("{album}< ({year} {holding})>", "", "{disc}{track}").unwrap();
        let mut undated = release(1);
        undated.date = None;
        let second = stored.render(&undated, &originals(), NonZeroU32::new(2));
        assert_eq!(second.folder, "First Love [2]");
        // With a year, the number shows where the pattern says.
        let dated = stored.render(&release(1), &originals(), NonZeroU32::new(2));
        assert_eq!(dated.folder, "First Love (1999 2)");
        // Loading still refuses what was never allowed.
        assert!(Naming::load("{album", "", "{disc}{track}").is_err());
    }

    #[test]
    fn a_holding_number_cut_off_with_a_long_name_is_added_at_the_end() {
        let mut long = release(1);
        long.title = text(&"x".repeat(300), &[]);
        let pattern = naming("{album} {holding}", "", "{disc}{track}");
        let first = pattern.render(&long, &originals(), None).folder;
        let second = pattern
            .render(&long, &originals(), NonZeroU32::new(2))
            .folder;
        assert_ne!(first, second);
        assert!(second.ends_with("x [2]"), "{second}");
        // Cut part way through, 12 and 13 would both end in 1.
        long.title = text(&"x".repeat(253), &[]);
        let twelve = pattern
            .render(&long, &originals(), NonZeroU32::new(12))
            .folder;
        assert!(twelve.ends_with(" [12]"), "{twelve}");
    }

    /// For many valid patterns and Releases, every Holding gets a folder of
    /// its own.
    #[test]
    fn every_holding_gets_a_folder_of_its_own() {
        let folders = [
            "{album}",
            "{album_artist}/<{year} - >{album}",
            "{album_artist}/{album}< ({year})>",
            "{album} {holding}",
            "{holding} {album}",
            "{album}< [{holding}]>",
            "{album}< ({year})>< [{holding}]>",
            "<{holding:03} - >{album}< ({label})>",
            "{album_artist}{holding}/{album}",
            "{album_artist}/{album}{holding}",
            "{album}/{holding}",
            "{album}/<{holding}>",
            "COM{holding}",
            "{album}-{holding}-{year}",
        ];
        let mut releases = Vec::new();
        for title_length in [10, 250, 252, 253, 254, 255, 256, 300] {
            for dated in [true, false] {
                for label in [true, false] {
                    let mut release = release(2);
                    release.title = text(&"x".repeat(title_length), &[]);
                    release.artist_credit = credit(text(&"a".repeat(title_length), &[]));
                    if !dated {
                        release.date = None;
                    }
                    if !label {
                        release.label = None;
                    }
                    releases.push(release);
                }
            }
        }
        for folder in folders {
            let pattern = naming(folder, DEFAULT_MEDIUM_PATTERN, DEFAULT_TRACK_PATTERN);
            for release in &releases {
                let mut seen = std::collections::HashMap::new();
                for n in 1..=25 {
                    let layout = pattern.render(release, &originals(), NonZeroU32::new(n));
                    assert!(
                        layout
                            .folder
                            .split('/')
                            .all(|level| level.len() <= sanitise::MAX_COMPONENT_BYTES)
                    );
                    if let Some(other) = seen.insert(layout.folder.to_lowercase(), n) {
                        panic!(
                            "{folder:?}, a {}-character title: Holdings {other} and {n} both \
                             get {:?}",
                            release.title.original().chars().count(),
                            layout.folder
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn names_alike_but_for_case_are_collisions() {
        let mut release = release(1);
        release.media[0].tracks[0].number = "A".to_owned();
        release.media[0].tracks[1].number = "a".to_owned();
        let layout =
            naming("{album}", "", "{disc}{track_number}").render(&release, &originals(), None);
        assert_eq!(
            layout.collisions,
            ["First Love/1A.flac", "First Love/1a.flac"]
        );
    }

    #[test]
    fn unknown_and_misplaced_fields_are_refused() {
        let error = refused("{albumartist}", "", "{disc}{track}");
        assert_eq!(error.kind, Kind::Folder);
        assert!(
            error.reason.contains("`{albumartist}` isn't a field"),
            "{error}"
        );
        assert!(error.reason.contains("album_artist"), "{error}");
        assert!(
            refused("{title}", "", "{disc}{track}")
                .reason
                .contains("a Track's"),
        );
        assert!(
            refused("{disc}", "", "{disc}{track}")
                .reason
                .contains("a Medium's")
        );
        assert!(
            refused("{album}", "{track}", "{track}")
                .reason
                .contains("a Track's")
        );
        let holding = refused("{album}", "", "{disc}{track} {holding}");
        assert_eq!(holding.kind, Kind::Track);
        assert!(holding.reason.contains("only be in the folder pattern"));
        assert_eq!(
            refused("{album}", "", "{disc}{track} {holding}").to_string(),
            "the track pattern: `{holding}` can only be in the folder pattern"
        );
    }

    #[test]
    fn padding_is_for_numbers() {
        assert!(Naming::parse("{album}", "", "{disc:02}{track:09}").is_ok());
        for bad in [
            "{title:02}",
            "{track:2}",
            "{track:00}",
            "{track:010}",
            "{track:0x}",
            "{track:}",
        ] {
            let error = refused("{album}", "", &format!("{{disc}}{{track}} {bad}"));
            assert!(error.reason.contains("pad"), "{bad}: {error}");
        }
    }

    #[test]
    fn malformed_patterns_are_refused() {
        for (folder, why) in [
            ("", "empty"),
            ("   ", "empty"),
            ("{album", "no closing"),
            ("album}", "without its `{`"),
            ("<{year} - {album}", "without its `>`"),
            ("{year} - >{album}", "without its `<`"),
            ("<<{year}>>", "can't nest"),
            ("<no field>{album}", "must have a field"),
            ("<{album_artist}/{year}>{album}", "only at its end"),
            ("{year}<{album_artist}/>{album}", "only at its end"),
            ("/{album}", "empty folder name"),
            ("{album}/", "empty folder name"),
            ("{album_artist}//{album}", "empty folder name"),
            ("{album_artist}/../{album}", "isn't a usable name"),
            ("./{album}", "isn't a usable name"),
            ("{album}: {year}", "isn't allowed"),
            ("{album}?", "isn't allowed"),
            ("a\\b{album}", "isn't allowed"),
            ("{album}*", "isn't allowed"),
            ("\"{album}\"", "isn't allowed"),
            ("{album}|", "isn't allowed"),
            ("{album}\t", "control character U+0009"),
            ("{album}\u{202E}", "control character U+202E"),
        ] {
            let error = refused(folder, "", "{disc}{track}");
            assert!(error.reason.contains(why), "{folder:?}: {error}");
        }
        assert!(
            refused("{album}", "CD/{disc}", "{track}")
                .reason
                .contains("can't have `/`")
        );
        assert!(
            refused("{album}", "", "{disc}/{track}")
                .reason
                .contains("can't have `/`")
        );
        let long = format!("{{album}}{}", "x".repeat(PATTERN_MAX_CHARS));
        assert!(
            refused(&long, "", "{disc}{track}")
                .reason
                .contains("longer than")
        );
    }

    #[test]
    fn patterns_must_tell_tracks_and_media_apart() {
        let error = refused("{album}", "CD{disc}", "{title}");
        assert_eq!(error.kind, Kind::Track);
        assert!(error.reason.contains("`{track}` or `{track_number}`"));
        // Optional parts don't count: they may not show.
        refused("{album}", "CD{disc}", "<{track} >{title}");
        assert!(Naming::parse("{album}", "CD{disc}", "{track_number} {title}").is_ok());
        let error = refused("{album}", "{disc_title}", "{track}");
        assert_eq!(error.kind, Kind::Medium);
        assert!(error.reason.contains("`{disc}`"));
        let error = refused("{album}", "", "{track}");
        assert_eq!(error.kind, Kind::Track);
        assert!(error.reason.contains("without a Medium pattern"));
        assert!(Naming::parse("{album}", "", "{disc}-{track}").is_ok());
    }

    #[test]
    fn braces_can_be_literal() {
        let layout =
            naming("{{{album}}}", "", "{disc}{track}").render(&release(1), &originals(), None);
        assert_eq!(layout.folder, "{First Love}");
    }
}
