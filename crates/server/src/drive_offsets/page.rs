//! AccurateRip's drive offset page, fetched when an Administrator asks (#431),
//! and turned into the list's file.
//!
//! The page is <https://www.accuraterip.com/driveoffsets.htm>, "Copyright
//! illustrate, All Rights Reserved". Each server fetches it for its own use,
//! only when an Administrator presses the button: never on a schedule, at
//! startup or on upgrade. Neither the page nor the list leaves the server: the
//! API says only whether there is a list, where it came from, when, and how
//! many drives it has. This code is ours; only the data is theirs, so the tests
//! read a page written by hand in its shape, never a copy of the real one.
//!
//! The safeguards are `scripts/drive_offsets.py`'s, which stays for a server
//! that can't reach the site:
//!
//! - HTTPS only, with the certificate checked (rustls and the webpki roots),
//!   and no redirect to plain HTTP. Only a test's fake on a loopback address
//!   is asked over HTTP.
//! - A page over [`MAX_BYTES`] is refused, and so is one with fewer than
//!   [`MIN_DRIVES`] drives in it (the page has changed, or isn't the list),
//!   so a bad answer writes nothing.

use std::time::Duration;

use chrono::{DateTime, Utc};

/// Where the list is.
pub const DEFAULT_URL: &str = "https://www.accuraterip.com/driveoffsets.htm";

/// The largest page taken. The real one is about 2 MB.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The fewest drives a page must have to be taken for the list.
pub const MIN_DRIVES: usize = 1000;

/// How long the whole fetch may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Why the page couldn't be fetched, or wasn't the list.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the drive offset list is only fetched over HTTPS, and {0} isn't")]
    Insecure(String),
    #[error("AccurateRip couldn't be reached")]
    Unreachable(#[source] reqwest::Error),
    #[error("AccurateRip didn't answer in time")]
    TimedOut(#[source] reqwest::Error),
    #[error("AccurateRip answered {0}")]
    Status(reqwest::StatusCode),
    #[error("AccurateRip's page is over {MAX_BYTES} bytes, so it can't be the list")]
    TooLarge,
    #[error(
        "AccurateRip's page has only {0} drives in it, not the list's thousands: has the page changed?"
    )]
    TooFew(usize),
}

/// One drive as the page lists it, in the list file's spelling: the offset
/// signed (`+6`, `-1164`, `0` as `+0`) or `purged`, the agreement without
/// its `%`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageDrive {
    pub vendor: String,
    pub model: String,
    pub offset: String,
    pub submissions: String,
    pub agree: String,
}

/// A client for the page. Cloning it is cheap.
#[derive(Debug, Clone)]
pub struct AccurateRip {
    http: reqwest::Client,
    url: String,
}

impl AccurateRip {
    /// A client for the page at `url` (only tests change it from
    /// [`DEFAULT_URL`]), sending `user_agent`.
    pub fn new(url: impl Into<String>, user_agent: &str) -> Self {
        let url = url.into();
        let http = reqwest::Client::builder()
            .user_agent(user_agent)
            .timeout(TIMEOUT)
            // A redirect may not leave HTTPS. A fake on a loopback address
            // is the only HTTP there is.
            .https_only(!loopback(&url))
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()
            .expect("the HTTP client's settings are valid");
        Self { http, url }
    }

    /// Where the page is.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Fetch the page and read the drives in it: at least [`MIN_DRIVES`].
    pub async fn fetch(&self) -> Result<Vec<PageDrive>, Error> {
        if !self.url.starts_with("https://") && !loopback(&self.url) {
            return Err(Error::Insecure(self.url.clone()));
        }
        let unreachable = |error: reqwest::Error| {
            if error.is_timeout() {
                Error::TimedOut(error)
            } else {
                Error::Unreachable(error)
            }
        };
        let response = self.http.get(&self.url).send().await.map_err(unreachable)?;
        if !response.status().is_success() {
            return Err(Error::Status(response.status()));
        }
        let body = crate::capped::read(response, MAX_BYTES)
            .await
            .map_err(|error| match error {
                crate::capped::Error::TooLarge { .. } => Error::TooLarge,
                crate::capped::Error::Unreachable(error) => unreachable(error),
            })?;
        let drives = parse(&windows_1252(&body));
        if drives.len() < MIN_DRIVES {
            return Err(Error::TooFew(drives.len()));
        }
        Ok(drives)
    }
}

/// Whether `url` is on a loopback address, as a test's fake is.
fn loopback(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "http"
            && match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                Some(url::Host::Domain(name)) => name == "localhost",
                None => false,
            }
    })
}

/// The list file for `drives`, as `scripts/drive_offsets.py` writes it: a
/// header saying where and when it came from, then a drive per line.
pub fn render(drives: &[PageDrive], source: &str, fetched_at: DateTime<Utc>) -> String {
    let mut text = format!(
        "{} {source}, {}.\n\
         # Copyright illustrate, All Rights Reserved: don't redistribute.\n\
         # vendor\tmodel\toffset\tsubmissions\tagree\n",
        super::HEADER,
        fetched_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    );
    for drive in drives {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            drive.vendor, drive.model, drive.offset, drive.submissions, drive.agree
        ));
    }
    text
}

/// The drives in the page's table: each row of four cells (drive, offset,
/// submissions, agreement), skipping the header row and anything else whose
/// offset isn't a number or `[Purged]`.
pub fn parse(page: &str) -> Vec<PageDrive> {
    // ASCII lowercase keeps every byte where it was, so positions found in
    // it are the page's.
    let lower = page.to_ascii_lowercase();
    let mut drives = Vec::new();
    let mut at = 0;
    while let Some(start) = find_tag(&lower, "tr", at) {
        let Some(end) = lower[start..].find("</tr").map(|end| start + end) else {
            break;
        };
        at = end + 4;
        let cells = cells(&page[start..end], &lower[start..end]);
        if let [drive, offset, submissions, agree] = &cells[..]
            && let Some(drive) = page_drive(drive, offset, submissions, agree)
        {
            drives.push(drive);
        }
    }
    drives
}

/// Where the next `<name` tag (`<tr>`, `<tr class=…>`, not `<track>`)
/// starts in `lower` at or after `from`.
fn find_tag(lower: &str, name: &str, from: usize) -> Option<usize> {
    let open = format!("<{name}");
    let mut at = from;
    while let Some(found) = lower[at..].find(&open) {
        let start = at + found;
        let after = lower.as_bytes().get(start + open.len());
        if matches!(after, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            return Some(start);
        }
        at = start + open.len();
    }
    None
}

/// The text of each `<td>` in a row.
fn cells(row: &str, lower: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut at = 0;
    while let Some(start) = find_tag(lower, "td", at) {
        let Some(open_end) = lower[start..].find('>').map(|end| start + end + 1) else {
            break;
        };
        let end = lower[open_end..]
            .find("</td")
            .map_or(lower.len(), |end| open_end + end);
        cells.push(text(&row[open_end..end]));
        at = end;
    }
    cells
}

/// A cell's text: without tags, entities decoded, no-break spaces as
/// spaces, trimmed.
fn text(cell: &str) -> String {
    let mut plain = String::with_capacity(cell.len());
    let mut in_tag = false;
    for c in cell.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => plain.push(c),
            _ => {}
        }
    }
    unescape(&plain).replace('\u{a0}', " ").trim().to_owned()
}

/// `text` with its character references decoded: the few named ones a page
/// like this has, and numeric ones. Anything else stays as it is.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest.find(';').filter(|end| *end <= 10).and_then(|end| {
            let name = &rest[1..end];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .map(|hex| u32::from_str_radix(hex, 16))
                    .or_else(|| name.strip_prefix('#').map(str::parse))
                    .and_then(Result::ok)
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// One row's drive, in the list file's spelling; `None` for a row that
/// isn't one (the header).
fn page_drive(drive: &str, offset: &str, submissions: &str, agree: &str) -> Option<PageDrive> {
    let offset = if offset == "[Purged]" {
        "purged".to_owned()
    } else {
        let digits = offset.strip_prefix(['+', '-']).unwrap_or(offset);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value: i64 = offset.strip_prefix('+').unwrap_or(offset).parse().ok()?;
        if value < 0 {
            value.to_string()
        } else {
            format!("+{value}")
        }
    };
    // "VENDOR   - MODEL": the vendor is the drive's 8-character INQUIRY
    // vendor, padded, so the first " - " separates them. A few vendors are
    // empty ("- 16X12 DVD DUAL").
    let (vendor, model) = if let Some(model) = drive.strip_prefix("- ") {
        ("", model)
    } else if let Some((vendor, model)) = drive.split_once(" - ") {
        (vendor, model)
    } else {
        ("", drive)
    };
    let (vendor, model) = (vendor.trim(), model.trim());
    let fields = [vendor, model, submissions, agree];
    if fields
        .iter()
        .any(|field| field.contains(['\t', '\n', '\r']))
    {
        return None;
    }
    Some(PageDrive {
        vendor: vendor.to_owned(),
        model: model.to_owned(),
        offset,
        submissions: submissions.to_owned(),
        agree: agree.trim_end_matches('%').to_owned(),
    })
}

/// `bytes` read as windows-1252, as the page says it is.
pub fn windows_1252(bytes: &[u8]) -> String {
    /// 0x80 to 0x9F; the rest is Latin-1. The five unassigned bytes become
    /// U+FFFD.
    const HIGH: [char; 32] = [
        '€', '\u{fffd}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{fffd}', 'Ž',
        '\u{fffd}', '\u{fffd}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ',
        '\u{fffd}', 'ž', 'Ÿ',
    ];
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9f => HIGH[usize::from(b - 0x80)],
            b => char::from(b),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by hand in the shape of AccurateRip's page (its table rows:
    /// a `<td>` with a `<font>` for each cell), with made-up drives. Never
    /// a copy of the real page, which can't be committed.
    const PAGE: &str = "<html><head><title>Drive offsets</title></head><body>\n\
        <table>\n\
        <TR>\n  <TD width=\"60%\"><font face=\"Arial\" size=\"2\"><b>CD Drive</b></font></TD>\n\
          <TD><font size=\"2\"><b>Correction Offset</b></font></TD>\n\
          <TD><font size=\"2\"><b>Submitted By</b></font></TD>\n\
          <TD><font size=\"2\"><b>Percentage Agree</b></font></TD>\n</TR>\n\
        <tr>\n  <td><font size=\"2\">ACME&nbsp;&nbsp; - CD-R 52X</font></td>\n\
          <td><font size=\"2\">+48</font></td>\n  <td><font size=\"2\">120</font></td>\n\
          <td><font size=\"2\">100%</font></td>\n</tr>\n\
        <tr><td><font>ACME     - DVD-RW   DRW-206</font></td><td><font>+667</font></td>\
          <td><font>1065</font></td><td><font>100%</font></td></tr>\n\
        <tr><td><font>WIDGETS  - CD-ROM &amp; more</font></td><td><font>-1164</font></td>\
          <td><font>3</font></td><td><font>67%</font></td></tr>\n\
        <tr><td><font>ACME     - BROKEN 1</font></td><td><font>[Purged]</font></td>\
          <td><font>7</font></td><td><font>40%</font></td></tr>\n\
        <tr><td><font>- 16X DUAL</font></td><td><font>0</font></td>\
          <td><font>10</font></td><td><font>100%</font></td></tr>\n\
        <tr><td><font>NOVENDOR</font></td><td><font>+91</font></td>\
          <td><font>1</font></td><td><font>100%</font></td></tr>\n\
        <tr><td><font>ACME - THREE CELLS</font></td><td><font>+1</font></td>\
          <td><font>1</font></td></tr>\n\
        <tr><td><font>ACME - NOT A NUMBER</font></td><td><font>about 6</font></td>\
          <td><font>1</font></td><td><font>100%</font></td></tr>\n\
        <track></track>\n\
        </table></body></html>";

    fn drive(vendor: &str, model: &str, offset: &str, submissions: &str, agree: &str) -> PageDrive {
        PageDrive {
            vendor: vendor.into(),
            model: model.into(),
            offset: offset.into(),
            submissions: submissions.into(),
            agree: agree.into(),
        }
    }

    #[test]
    fn the_page_s_rows_are_its_drives() {
        assert_eq!(
            parse(PAGE),
            [
                drive("ACME", "CD-R 52X", "+48", "120", "100"),
                drive("ACME", "DVD-RW   DRW-206", "+667", "1065", "100"),
                drive("WIDGETS", "CD-ROM & more", "-1164", "3", "67"),
                drive("ACME", "BROKEN 1", "purged", "7", "40"),
                drive("", "16X DUAL", "+0", "10", "100"),
                drive("", "NOVENDOR", "+91", "1", "100"),
            ]
        );
    }

    #[test]
    fn the_rendered_list_reads_back() {
        let at = DateTime::parse_from_rfc3339("2026-11-18T12:30:00Z")
            .unwrap()
            .to_utc();
        let text = render(&parse(PAGE), DEFAULT_URL, at);
        assert!(text.starts_with(&format!(
            "# AccurateRip drive offsets from {DEFAULT_URL}, 2026-11-18T12:30:00Z.\n"
        )));
        let list = super::super::OffsetList::parse(&text).unwrap();
        assert_eq!(list.len(), 6);
        assert_eq!(
            list.lookup("WIDGETS", "CD-ROM & more"),
            Some(super::super::Listed::Offset(-1164))
        );
        let about = super::super::About::of(&text);
        assert_eq!(about.source.as_deref(), Some(DEFAULT_URL));
        assert_eq!(about.fetched_at, Some(at));
    }

    #[test]
    fn windows_1252_is_decoded() {
        assert_eq!(windows_1252(b"caf\xe9 \x93x\x94 \x80"), "café “x” €");
    }

    #[test]
    fn entities_are_decoded_and_others_kept() {
        assert_eq!(
            unescape("a&amp;b &#233;&#xE9; &bogus; & x"),
            "a&b éé &bogus; & x"
        );
    }

    #[test]
    fn only_loopback_is_asked_over_http() {
        assert!(loopback("http://127.0.0.1:1234/driveoffsets.htm"));
        assert!(loopback("http://localhost/x"));
        assert!(loopback("http://[::1]:80/x"));
        assert!(!loopback("http://www.accuraterip.com/driveoffsets.htm"));
        assert!(!loopback("https://127.0.0.1/x"));
    }

    #[tokio::test]
    async fn plain_http_elsewhere_is_refused_unasked() {
        let client = AccurateRip::new("http://www.accuraterip.com/driveoffsets.htm", "test");
        assert!(matches!(client.fetch().await, Err(Error::Insecure(_))));
    }
}
