//! Drive read offsets from the AccurateRip drive offset list, looked up by a
//! Drive's vendor and model.
//!
//! A drive starts reading audio a constant number of samples early or late,
//! its read offset; a Rip corrects for it, or its AccurateRip and CTDB
//! checksums won't match anyone else's. AccurateRip publishes the offsets
//! its users have submitted, per make and model, at
//! <https://www.accuraterip.com/driveoffsets.htm>.
//!
//! That page is "All Rights Reserved", so neither the repository nor the
//! image carries a copy, and the API never hands it out. An Administrator
//! fetches it for this server from Settings › Agents and Drives (`POST
//! /api/drive-offsets/fetch`, [`page`]), which writes it in the format
//! [`OffsetList::parse`] reads as `drive-offsets.tsv` in the data directory
//! and uses it at once ([`DriveOffsets`]). It is fetched only then: never
//! on a schedule, at startup or on upgrade. `scripts/drive_offsets.py`
//! writes the same file, for a server that can't reach the site. The
//! server loads the list at startup from `drive_offsets` in its
//! configuration (an Administrator's own file, which fetching leaves alone), or
//! else from `drive-offsets.tsv` in its data directory. Without a list
//! every offset is unknown until someone sets it on the Drive.
//!
//! # The file
//!
//! UTF-8, one drive per line: vendor, model, offset, the number of
//! submissions and the percentage that agree, separated by tabs. The offset
//! is a signed integer, or `purged` for a model AccurateRip found has no
//! constant offset. Blank lines and lines starting with `#` are ignored. A
//! fetched list's first line says where it came from and when ([`About`]).
//!
//! # Matching
//!
//! Vendors and models are compared ignoring case and the whitespace at
//! their ends. The list renames three vendors, which are matched by their
//! own names too: `HL-DT-ST` is listed as `LG Electronics`, `MATSHITA` as
//! `Panasonic` and `JLMS` as `Lite-ON`. Inside a model, runs of spaces are
//! significant when they tell two entries apart (`BD-RW   BDR-206` and
//! `BD-RW BDR-206` have different offsets) and ignored otherwise. When
//! several entries still match, the one with the most submissions wins.

pub mod page;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use anyhow::Context;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use utoipa::ToSchema;

/// The list's file name in the data directory, where the server looks for it
/// when the configuration doesn't name one.
pub const FILE_NAME: &str = "drive-offsets.tsv";

/// What the list says about one model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    /// Its read offset, in samples: what to add to the sample position a
    /// drive reads to get the true one.
    Offset(i32),
    /// AccurateRip found its drives don't share one offset.
    Purged,
}

impl Listed {
    /// The offset, if there is one.
    pub fn offset(self) -> Option<i32> {
        match self {
            Self::Offset(offset) => Some(offset),
            Self::Purged => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    /// The model, lowercase and trimmed, with its inner whitespace.
    model: String,
    listed: Listed,
    submissions: u32,
}

/// The AccurateRip drive offset list, ready to look models up in. The
/// default is the empty list, which knows no offsets.
#[derive(Clone, Debug, Default)]
pub struct OffsetList {
    /// By vendor and model, both [`key`]ed.
    entries: HashMap<(String, String), Vec<Entry>>,
}

impl OffsetList {
    /// Read the list from `path`.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading the drive offset list {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    /// Parse the list's text (see the module docs).
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let mut list = Self::default();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            let [vendor, model, offset, submissions, _agree] = fields[..] else {
                anyhow::bail!("line {number} doesn't have five tab-separated fields");
            };
            let listed = match offset.trim() {
                "purged" => Listed::Purged,
                offset => Listed::Offset(
                    offset
                        .strip_prefix('+')
                        .unwrap_or(offset)
                        .parse()
                        .with_context(|| format!("line {number}: the offset {offset:?}"))?,
                ),
            };
            let submissions = match submissions.trim() {
                "" => 0,
                submissions => submissions
                    .parse()
                    .with_context(|| format!("line {number}: the submissions {submissions:?}"))?,
            };
            let vendor = vendor_key(vendor);
            if vendor.is_empty() && model.trim().is_empty() {
                anyhow::bail!("line {number} has no vendor or model");
            }
            list.entries
                .entry((vendor, key(model)))
                .or_default()
                .push(Entry {
                    model: model.trim().to_lowercase(),
                    listed,
                    submissions,
                });
        }
        Ok(list)
    }

    /// How many models the list has.
    pub fn len(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// What the list says about the drive model `vendor` `model`, as the
    /// drive reports them; `None` if it isn't listed.
    pub fn lookup(&self, vendor: &str, model: &str) -> Option<Listed> {
        let candidates = self.entries.get(&(vendor_key(vendor), key(model)))?;
        let model = model.trim().to_lowercase();
        let best = |exact: bool| {
            candidates
                .iter()
                .filter(|entry| !exact || entry.model == model)
                .max_by_key(|entry| entry.submissions)
                .map(|entry| entry.listed)
        };
        best(true).or_else(|| best(false))
    }
}

/// How a fetched list's first line starts; the rest is `<source>, <when>.`
pub(crate) const HEADER: &str = "# AccurateRip drive offsets from";

/// Where a list came from and when, as its first line says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    pub source: Option<String>,
    pub fetched_at: Option<DateTime<Utc>>,
}

impl About {
    /// What the header of the list `text` says: `# AccurateRip drive
    /// offsets from <source>, <when>.`, `<when>` a date and time (as the
    /// server writes it) or a date (as the script does).
    pub fn of(text: &str) -> Self {
        let Some(line) = text
            .lines()
            .next()
            .and_then(|line| line.strip_prefix(HEADER))
        else {
            return Self::default();
        };
        let line = line.trim().trim_end_matches('.');
        let Some((source, when)) = line.rsplit_once(", ") else {
            return Self {
                source: Some(line.to_owned()),
                fetched_at: None,
            };
        };
        let fetched_at = DateTime::parse_from_rfc3339(when)
            .map(|at| at.to_utc())
            .ok()
            .or_else(|| {
                NaiveDate::parse_from_str(when, "%Y-%m-%d")
                    .ok()
                    .and_then(|date| date.and_hms_opt(0, 0, 0))
                    .map(|at| at.and_utc())
            });
        Self {
            source: Some(source.to_owned()),
            fetched_at,
        }
    }
}

/// Where the server keeps its drive offset list, which says whether it can
/// be fetched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    /// In the file `drive_offsets` in the configuration names: the
    /// Administrator's own, perhaps a read-only mount, so it isn't fetched.
    Configured,
    /// As `drive-offsets.tsv` in the data directory, where a fetch writes.
    DataDirectory,
    /// Nowhere: there is no data directory, so it can't be fetched.
    #[default]
    Nowhere,
}

/// The drive offset list in use, as the API describes it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct OffsetListSummary {
    /// How many drive models it has.
    pub drives: usize,
    /// Where it came from, as its first line says: AccurateRip's address,
    /// for one fetched. `null` for a file without that line.
    pub source: Option<String>,
    /// When it was fetched, as its first line says (a date alone is taken
    /// as its midnight, UTC), or else when its file was last written.
    pub fetched_at: Option<DateTime<Utc>>,
}

/// Whether there is a drive offset list, where it came from, and whether an
/// Administrator can fetch it. Never the list itself (#431).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DriveOffsetStatus {
    /// The list in use; `null` when there is none, and every Drive's read
    /// offset is unknown until it is fetched or set by hand.
    pub list: Option<OffsetListSummary>,
    /// Where the list is kept: only one in the data directory is fetched.
    pub kept: Kept,
}

/// Why a fetch didn't change the list. The list in use stays.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error(
        "the drive offset list is the file drive_offsets in the configuration names, which isn't fetched"
    )]
    Configured,
    #[error("there is no data directory to keep a fetched drive offset list in")]
    Nowhere,
    #[error(transparent)]
    Page(#[from] page::Error),
    #[error("couldn't write the drive offset list")]
    Write(#[source] std::io::Error),
    #[error("the fetched drive offset list didn't read back")]
    Parse(#[source] anyhow::Error),
}

/// The server's drive offset list, which Drives' read offsets are looked up
/// in, and fetching it anew. Cloning it is cheap, and every clone shares
/// the list. The default is the empty list, kept nowhere.
#[derive(Clone, Default)]
pub struct DriveOffsets {
    inner: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    current: RwLock<Current>,
    kept: Kept,
    /// The file, unless it is kept nowhere.
    path: Option<PathBuf>,
    /// The page; only a server's or a test's has one.
    page: Option<page::AccurateRip>,
    /// Held while fetching, so that two fetches don't cross.
    fetching: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Current {
    list: Arc<OffsetList>,
    /// `None` when there is no list.
    summary: Option<OffsetListSummary>,
}

impl From<OffsetList> for DriveOffsets {
    /// A list kept nowhere, which can't be fetched: for tests.
    fn from(list: OffsetList) -> Self {
        let summary = (!list.is_empty()).then(|| OffsetListSummary {
            drives: list.len(),
            source: None,
            fetched_at: None,
        });
        Self {
            inner: Arc::new(Shared {
                current: RwLock::new(Current {
                    list: Arc::new(list),
                    summary,
                }),
                ..Shared::default()
            }),
        }
    }
}

impl DriveOffsets {
    /// The list `configured` names, which must load, or else
    /// `drive-offsets.tsv` in `data_dir`, if it is there; fetched from
    /// `page` into `data_dir` when an Administrator asks.
    pub fn open(
        configured: Option<&Path>,
        data_dir: Option<&Path>,
        page: page::AccurateRip,
    ) -> anyhow::Result<Self> {
        let (kept, path) = match (configured, data_dir) {
            (Some(path), _) => (Kept::Configured, Some(path.to_owned())),
            (None, Some(data_dir)) => (Kept::DataDirectory, Some(data_dir.join(FILE_NAME))),
            (None, None) => (Kept::Nowhere, None),
        };
        let current = match &path {
            Some(path) if kept == Kept::Configured || path.is_file() => {
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("reading the drive offset list {}", path.display()))?;
                let list =
                    OffsetList::parse(&text).with_context(|| format!("in {}", path.display()))?;
                tracing::info!(path = %path.display(), drives = list.len(), "loaded the drive offset list");
                current(list, &text, modified(path))
            }
            _ => {
                tracing::warn!(
                    "no drive offset list: Drives' read offsets are unknown until an Administrator fetches it \
                     (Settings, Agents and Drives) or sets them by hand"
                );
                Current::default()
            }
        };
        Ok(Self {
            inner: Arc::new(Shared {
                current: RwLock::new(current),
                kept,
                path,
                page: Some(page),
                fetching: tokio::sync::Mutex::new(()),
            }),
        })
    }

    /// The list in use.
    pub fn list(&self) -> Arc<OffsetList> {
        self.inner
            .current
            .read()
            .expect("never poisoned")
            .list
            .clone()
    }

    /// What the API says about it.
    pub fn status(&self) -> DriveOffsetStatus {
        DriveOffsetStatus {
            list: self
                .inner
                .current
                .read()
                .expect("never poisoned")
                .summary
                .clone(),
            kept: self.inner.kept,
        }
    }

    /// Fetch AccurateRip's page, write it as the list's file (atomically,
    /// so a failure leaves the old one), and use it from now on. Returns the
    /// new list. On any error the list in use stays.
    pub async fn fetch(&self) -> Result<Arc<OffsetList>, FetchError> {
        let _fetching = self.inner.fetching.lock().await;
        let (path, page) = match (self.inner.kept, &self.inner.path, &self.inner.page) {
            (Kept::Configured, ..) => return Err(FetchError::Configured),
            (Kept::DataDirectory, Some(path), Some(page)) => (path.clone(), page.clone()),
            _ => return Err(FetchError::Nowhere),
        };
        let drives = page.fetch().await?;
        let fetched_at = Utc::now();
        let text = page::render(&drives, page.url(), fetched_at);
        let list = OffsetList::parse(&text).map_err(FetchError::Parse)?;
        let written = text.clone();
        tokio::task::spawn_blocking(move || write_atomically(&path, written.as_bytes()))
            .await
            .map_err(|error| FetchError::Write(std::io::Error::other(error)))?
            .map_err(FetchError::Write)?;
        tracing::info!(
            drives = list.len(),
            url = page.url(),
            "fetched the drive offset list"
        );
        let fresh = current(list, &text, Some(fetched_at));
        let list = fresh.list.clone();
        *self.inner.current.write().expect("never poisoned") = fresh;
        Ok(list)
    }
}

/// The list in use, from the file's `text`, `modified` when its header
/// doesn't say when it was fetched.
fn current(list: OffsetList, text: &str, modified: Option<DateTime<Utc>>) -> Current {
    let about = About::of(text);
    let summary = OffsetListSummary {
        drives: list.len(),
        source: about.source,
        fetched_at: about.fetched_at.or(modified),
    };
    Current {
        list: Arc::new(list),
        summary: Some(summary),
    }
}

/// When the file at `path` was last written.
fn modified(path: &Path) -> Option<DateTime<Utc>> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(DateTime::<Utc>::from)
}

/// Write `bytes` to `path` through a temporary file beside it, so that the
/// file is either the old one or all of the new one.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let name = path
        .file_name()
        .map_or_else(|| FILE_NAME.into(), |name| name.to_string_lossy());
    let temporary = path.with_file_name(format!(".{name}.tmp"));
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)
}

/// `text` for comparing: lowercase, trimmed, and with every run of
/// whitespace one space.
fn key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A vendor's [`key`], with the three vendors the list renames under the
/// list's names for them.
fn vendor_key(vendor: &str) -> String {
    let vendor = key(vendor);
    match vendor.as_str() {
        "hl-dt-st" => "lg electronics".to_owned(),
        "matshita" => "panasonic".to_owned(),
        "jlms" => "lite-on".to_owned(),
        _ => vendor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few lines in the list's format. The vendors and offsets are made
    /// up, apart from the renamed vendors' names.
    const LIST: &str = "\
# A test list.
# vendor\tmodel\toffset\tsubmissions\tagree

ACME\tCD-R 52X\t+48\t120\t100
ACME\tDVD-RW   DRW-206\t+667\t1065\t100
ACME\tDVD-RW DRW-206\t0\t4\t100
ACME\tDVD-RW  DRW-207\t+6\t652\t100
ACME\tDVD-RW DRW-207\t+667\t5\t60
ACME\tdvd-rw drw-207\t+30\t1\t100
ACME\tBROKEN 1\tpurged\t\t
LG Electronics\tBD-RE BH16NS40\t+6\t300\t100
Panasonic\tDVD-RAM UJ8C2\t+102\t40\t100
LITE-ON\tDVD SOHD-16P9S\t+6\t20\t100
\t- 16X DUAL\t+91\t10\t100
WIDGETS\tCD-ROM\t-1164\t3\t100
";

    fn list() -> OffsetList {
        OffsetList::parse(LIST).unwrap()
    }

    #[test]
    fn the_list_is_parsed() {
        let list = list();
        assert_eq!(list.len(), 12);
        assert_eq!(list.lookup("ACME", "CD-R 52X"), Some(Listed::Offset(48)));
        assert_eq!(
            list.lookup("WIDGETS", "CD-ROM"),
            Some(Listed::Offset(-1164))
        );
        assert_eq!(list.lookup("ACME", "BROKEN 1"), Some(Listed::Purged));
        assert_eq!(list.lookup("ACME", "BROKEN 1").unwrap().offset(), None);
        assert_eq!(list.lookup("", "- 16X DUAL"), Some(Listed::Offset(91)));
        assert!(OffsetList::default().is_empty());
        assert_eq!(OffsetList::default().lookup("ACME", "CD-R 52X"), None);
    }

    #[test]
    fn case_and_surrounding_whitespace_dont_matter() {
        let list = list();
        for (vendor, model) in [
            ("acme", "cd-r 52x"),
            ("ACME    ", "CD-R 52X        "),
            (" Acme", "  Cd-R   52x"),
        ] {
            assert_eq!(
                list.lookup(vendor, model),
                Some(Listed::Offset(48)),
                "{vendor:?} {model:?}"
            );
        }
        assert_eq!(list.lookup("ACME", "CD-R 52"), None);
        assert_eq!(list.lookup("ACMEX", "CD-R 52X"), None);
    }

    #[test]
    fn inner_whitespace_tells_entries_apart_when_it_has_to() {
        let list = list();
        assert_eq!(
            list.lookup("ACME", "DVD-RW   DRW-206"),
            Some(Listed::Offset(667))
        );
        assert_eq!(
            list.lookup("ACME", "DVD-RW DRW-206"),
            Some(Listed::Offset(0))
        );
        // Spaced like neither: the entry with the most submissions.
        assert_eq!(
            list.lookup("ACME", "DVD-RW  DRW-206"),
            Some(Listed::Offset(667))
        );
        // Two entries spaced like this one, differing only in case.
        assert_eq!(
            list.lookup("acme", "DVD-RW DRW-207"),
            Some(Listed::Offset(667))
        );
        assert_eq!(
            list.lookup("ACME", "DVD-RW  DRW-207"),
            Some(Listed::Offset(6))
        );
    }

    #[test]
    fn renamed_vendors_match_by_their_own_names() {
        let list = list();
        for vendor in ["HL-DT-ST", "LG Electronics", "hl-dt-st"] {
            assert_eq!(
                list.lookup(vendor, "BD-RE BH16NS40"),
                Some(Listed::Offset(6)),
                "{vendor}"
            );
        }
        assert_eq!(
            list.lookup("MATSHITA", "DVD-RAM UJ8C2"),
            Some(Listed::Offset(102))
        );
        assert_eq!(
            list.lookup("JLMS", "DVD SOHD-16P9S"),
            Some(Listed::Offset(6))
        );
    }

    #[test]
    fn the_header_says_where_and_when() {
        let about = About::of(
            "# AccurateRip drive offsets from https://example.test/x.htm (saved as a.htm), 2026-11-16.\n",
        );
        assert_eq!(
            about.source.as_deref(),
            Some("https://example.test/x.htm (saved as a.htm)")
        );
        assert_eq!(
            about.fetched_at.unwrap().to_rfc3339(),
            "2026-11-16T00:00:00+00:00"
        );
        assert_eq!(About::of(LIST), About::default());
    }

    #[test]
    fn malformed_lines_are_errors() {
        for bad in [
            "ACME\tCD-R\t+48\t1",
            "ACME\tCD-R\tforty\t1\t100",
            "ACME\tCD-R\t+48\tmany\t100",
            "\t\t+48\t1\t100",
        ] {
            assert!(OffsetList::parse(bad).is_err(), "{bad:?}");
        }
    }
}
