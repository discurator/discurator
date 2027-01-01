//! Looking a disc up in AccurateRip and the CUETools database (CTDB): the
//! checksums others' rips of it had, for [`verify`](crate::verify) to check
//! a Rip against (ADR 0003).
//!
//! cdtoc builds both lookups from the TOC and reads their answers:
//! AccurateRip's `dBAR-<id>.bin`, by its disc ID (track count, two sums of
//! the track offsets and the CDDB ID, data tracks counted as cdtoc and
//! CUETools count them), and CTDB's `lookup2.php` XML by the TOC itself.
//! Each answer is the checksums of each audio track, with how many rips
//! agree on each ([`Answer::Found`]).
//!
//! A lookup never fails the Rip. A disc a database doesn't have is
//! [`Answer::NotFound`]; a lookup that couldn't be made or read (no network,
//! a timeout, a server error, a malformed answer) is [`Answer::Failed`],
//! which isn't a miss: the Verdict tells them apart
//! (`discurator_protocol::Verdict::of`).
//!
//! The client is reqwest with rustls (ring and the webpki roots, no
//! OpenSSL), with timeouts, and a User-Agent naming only the program and its
//! version. [`Endpoints`] holds the databases' base URLs, so tests point
//! them at a local fake.

use std::{collections::BTreeMap, error::Error as _, time::Duration};

use discurator_protocol::Lookup;
use reqwest::StatusCode;

use crate::disc::Toc;

/// Where the databases are, and how long to wait for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// AccurateRip's base URL: `accuraterip/<a>/<b>/<c>/dBAR-<id>.bin`
    /// is under it.
    pub accuraterip: String,
    /// CTDB's base URL: `lookup2.php` is under it.
    pub ctdb: String,
    /// The longest to wait for a connection.
    pub connect_timeout: Duration,
    /// The longest a lookup may take in all.
    pub timeout: Duration,
}

/// The base URLs cdtoc's lookups start with.
const ACCURATERIP: &str = "https://www.accuraterip.com/";
const CTDB: &str = "https://db.cue.tools/";

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            accuraterip: ACCURATERIP.to_owned(),
            ctdb: CTDB.to_owned(),
            connect_timeout: Duration::from_secs(10),
            timeout: Duration::from_secs(30),
        }
    }
}

/// The most of an answer read: AccurateRip's are a few kilobytes, CTDB's
/// tens.
const MAX_RESPONSE: usize = 4 << 20;

/// What a database answered about a disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The checksums of each audio track, in order, each with the number of
    /// rips that had it. A track may have none.
    Found(Vec<BTreeMap<u32, u32>>),
    NotFound,
    /// Why the lookup failed.
    Failed(String),
}

impl Answer {
    /// The `index`th audio track's checksums: none when the disc wasn't
    /// found.
    pub fn track(&self, index: usize) -> Option<&BTreeMap<u32, u32>> {
        match self {
            Self::Found(tracks) => tracks.get(index).filter(|track| !track.is_empty()),
            Self::NotFound | Self::Failed(_) => None,
        }
    }

    /// What the Rip's verification says about it.
    pub fn lookup(&self) -> Lookup {
        match self {
            Self::Found(_) => Lookup::Found,
            Self::NotFound => Lookup::NotFound,
            Self::Failed(message) => Lookup::Failed {
                message: message.clone(),
            },
        }
    }

    fn of<C: Into<u32> + Copy>(
        parsed: Result<Vec<BTreeMap<u32, C>>, cdtoc::TocError>,
        database: &str,
    ) -> Self {
        match parsed {
            Ok(tracks) => {
                let tracks: Vec<BTreeMap<u32, u32>> = tracks
                    .into_iter()
                    .map(|track| {
                        track
                            .into_iter()
                            .map(|(crc, confidence)| (crc, confidence.into()))
                            // A checksum no rip vouches for is no checksum.
                            .filter(|&(_, confidence)| confidence > 0)
                            .collect()
                    })
                    .collect();
                if tracks.iter().all(BTreeMap::is_empty) {
                    Self::NotFound
                } else {
                    Self::Found(tracks)
                }
            }
            Err(cdtoc::TocError::NoChecksums) => Self::NotFound,
            Err(error) => Self::Failed(format!("{database}'s answer couldn't be read: {error}")),
        }
    }
}

/// Both databases' answers about a disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookups {
    pub accuraterip: Answer,
    pub ctdb: Answer,
}

/// The lookups' HTTP client.
#[derive(Debug, Clone)]
pub struct Databases {
    client: reqwest::Client,
    endpoints: Endpoints,
}

impl Databases {
    pub fn new(endpoints: Endpoints) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(format!("discurator-agent/{}", crate::VERSION))
            .connect_timeout(endpoints.connect_timeout)
            .timeout(endpoints.timeout)
            .build()?;
        Ok(Self { client, endpoints })
    }

    /// Look the disc up in both databases at once.
    pub async fn lookup(&self, toc: &Toc) -> Lookups {
        let toc = toc.to_cdtoc();
        let (accuraterip, ctdb) = tokio::join!(self.accuraterip(&toc), self.ctdb(&toc));
        Lookups { accuraterip, ctdb }
    }

    async fn accuraterip(&self, toc: &cdtoc::Toc) -> Answer {
        let url = rebase(
            &toc.accuraterip_checksum_url(),
            ACCURATERIP,
            &self.endpoints.accuraterip,
        );
        match self.fetch(&url, "AccurateRip").await {
            Ok(Some(body)) => Answer::of(toc.accuraterip_parse_checksums(&body), "AccurateRip"),
            Ok(None) => Answer::NotFound,
            Err(message) => Answer::Failed(message),
        }
    }

    async fn ctdb(&self, toc: &cdtoc::Toc) -> Answer {
        let url = rebase(&toc.ctdb_checksum_url(), CTDB, &self.endpoints.ctdb);
        match self.fetch(&url, "CTDB").await {
            Ok(Some(body)) => match String::from_utf8(body) {
                Ok(xml) => Answer::of(toc.ctdb_parse_checksums(&xml), "CTDB"),
                Err(_) => Answer::Failed("CTDB's answer isn't UTF-8".to_owned()),
            },
            Ok(None) => Answer::NotFound,
            Err(message) => Answer::Failed(message),
        }
    }

    /// The body at `url`, or `None` for a 404, which is how AccurateRip
    /// says it doesn't have a disc.
    async fn fetch(&self, url: &str, database: &str) -> Result<Option<Vec<u8>>, String> {
        let failed = |error: reqwest::Error| {
            if error.is_timeout() {
                return format!("{database} didn't answer in time");
            }
            let mut message = if error.is_connect() {
                format!("couldn't connect to {database}")
            } else {
                format!("looking the disc up in {database} failed")
            };
            // reqwest's own message is generic; the cause is in its sources.
            let mut source = error.source();
            while let Some(cause) = source {
                message.push_str(&format!(": {cause}"));
                source = cause.source();
            }
            message
        };
        tracing::debug!(url, "looking the disc up");
        let mut response = self.client.get(url).send().await.map_err(failed)?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!("{database} answered {status}"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RESPONSE {
                return Err(format!("{database}'s answer is too long"));
            }
        }
        Ok(Some(body))
    }
}

/// `url`, which starts with `from`, under `base` instead.
fn rebase(url: &str, from: &str, base: &str) -> String {
    let rest = url
        .strip_prefix(from)
        .unwrap_or_else(|| panic!("cdtoc's URL {url} starts with {from}"));
    format!("{}/{rest}", base.trim_end_matches('/'))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::HashMap, net::SocketAddr, sync::Arc};

    use axum::{
        Router,
        body::Bytes,
        http::{StatusCode, Uri},
    };

    use super::*;
    use crate::checksums::tests::toc;

    /// A stand-in for both databases on `127.0.0.1`: each path and query it
    /// knows answers with its status and body, after `delay`; anything else
    /// is a 404.
    pub(crate) struct FakeDatabases {
        pub address: SocketAddr,
        server: tokio::task::JoinHandle<()>,
    }

    #[derive(Default, Clone)]
    pub(crate) struct Answers {
        pub answers: HashMap<String, (StatusCode, Vec<u8>)>,
        pub delay: Duration,
    }

    impl Answers {
        pub fn with(
            mut self,
            path: impl Into<String>,
            status: StatusCode,
            body: impl Into<Vec<u8>>,
        ) -> Self {
            self.answers.insert(path.into(), (status, body.into()));
            self
        }
    }

    impl FakeDatabases {
        pub async fn start(answers: Answers) -> Self {
            let answers = Arc::new(answers);
            let app = Router::new().fallback(move |uri: Uri| {
                let answers = answers.clone();
                async move {
                    tokio::time::sleep(answers.delay).await;
                    let key = uri
                        .path_and_query()
                        .map(|path| path.as_str().to_owned())
                        .unwrap_or_default();
                    match answers.answers.get(&key) {
                        Some((status, body)) => (*status, Bytes::from(body.clone())),
                        None => (StatusCode::NOT_FOUND, Bytes::new()),
                    }
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self { address, server }
        }

        pub fn endpoints(&self) -> Endpoints {
            Endpoints {
                accuraterip: format!("http://{}", self.address),
                ctdb: format!("http://{}/", self.address),
                connect_timeout: Duration::from_secs(2),
                timeout: Duration::from_secs(5),
            }
        }

        pub fn databases(&self) -> Databases {
            Databases::new(self.endpoints()).unwrap()
        }
    }

    impl Drop for FakeDatabases {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    /// The paths a TOC's lookups ask the fake for.
    pub(crate) fn paths(toc: &Toc) -> (String, String) {
        let toc = toc.to_cdtoc();
        let path = |url: String, base: &str| url.strip_prefix(base).unwrap().to_owned();
        (
            format!("/{}", path(toc.accuraterip_checksum_url(), ACCURATERIP)),
            format!("/{}", path(toc.ctdb_checksum_url(), CTDB)),
        )
    }

    /// An AccurateRip answer: one block per submission, each track's
    /// confidence and checksum (and a frame-450 checksum, unused).
    pub(crate) fn accuraterip_answer(toc: &Toc, submissions: &[Vec<(u8, u32)>]) -> Vec<u8> {
        let id: [u8; 13] = toc.to_cdtoc().accuraterip_id().into();
        let mut body = Vec::new();
        for tracks in submissions {
            body.extend_from_slice(&id);
            for &(confidence, crc) in tracks {
                body.push(confidence);
                body.extend_from_slice(&crc.to_le_bytes());
                body.extend_from_slice(&[0; 4]);
            }
        }
        body
    }

    /// A CTDB answer: one entry per pressing, with its confidence and each
    /// track's checksum.
    pub(crate) fn ctdb_answer(entries: &[(u16, Vec<u32>)]) -> String {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ctdb xmlns=\"http://db.cuetools.net/ns/mmd-1.0#\">\n",
        );
        for (confidence, crcs) in entries {
            let crcs: Vec<String> = crcs.iter().map(|crc| format!("{crc:08x}")).collect();
            xml.push_str(&format!(
                "  <entry confidence=\"{confidence}\" crc32=\"00000000\" id=\"1\" npar=\"8\" stride=\"5880\" trackcrcs=\"{}\" />\n",
                crcs.join(" ")
            ));
        }
        xml.push_str("</ctdb>\n");
        xml
    }

    #[test]
    fn urls_move_to_the_configured_bases() {
        assert_eq!(
            rebase(
                "https://www.accuraterip.com/accuraterip/a/b/c/dBAR-x.bin",
                ACCURATERIP,
                "http://127.0.0.1:1/"
            ),
            "http://127.0.0.1:1/accuraterip/a/b/c/dBAR-x.bin"
        );
        assert_eq!(
            rebase(
                "https://db.cue.tools/lookup2.php?toc=0:1",
                CTDB,
                "http://mirror/ctdb"
            ),
            "http://mirror/ctdb/lookup2.php?toc=0:1"
        );
    }

    #[test]
    fn a_recorded_accuraterip_answer_parses() {
        // A two-track disc's answer, two submissions, as AccurateRip served
        // it: the database's own data, recorded in whipper's tests.
        let body = [
            0x02, 0x1c, 0xf2, 0x00, 0x00, 0xf8, 0x7e, 0x02, 0x00, 0x02, 0x10, 0x02, 0x05, 0x0c,
            0x05, 0xc7, 0x4f, 0x28, 0x00, 0x00, 0x00, 0x00, 0x14, 0x2e, 0xf3, 0xc1, 0x9c, 0x00,
            0x00, 0x00, 0x00, 0x02, 0x1c, 0xf2, 0x00, 0x00, 0xf8, 0x7e, 0x02, 0x00, 0x02, 0x10,
            0x02, 0x05, 0x07, 0xab, 0xf9, 0x77, 0xdc, 0x00, 0x00, 0x00, 0x00, 0x07, 0xc3, 0xd2,
            0x97, 0xdd, 0x00, 0x00, 0x00, 0x00,
        ];
        let id = cdtoc::AccurateRip::decode("002-0000f21c-00027ef8-05021002").unwrap();
        let answer = Answer::of(id.parse_checksums(&body), "AccurateRip");
        assert_eq!(
            answer,
            Answer::Found(vec![
                BTreeMap::from([(0x284f_c705, 12), (0xdc77_f9ab, 7)]),
                BTreeMap::from([(0x9cc1_f32e, 20), (0xdd97_d2c3, 7)]),
            ])
        );
        // Another disc's answer is unreadable as this one's.
        let other = cdtoc::AccurateRip::decode("002-0000f21c-00027ef8-05021003").unwrap();
        assert!(matches!(
            Answer::of(other.parse_checksums(&body), "AccurateRip"),
            Answer::Failed(_)
        ));
    }

    #[tokio::test]
    async fn answers_are_found_not_found_or_failed() {
        let disc = toc(&[0, 40, 80], 120);
        let (accuraterip, ctdb) = paths(&disc);
        let fake = FakeDatabases::start(
            Answers::default()
                .with(
                    accuraterip.clone(),
                    StatusCode::OK,
                    accuraterip_answer(
                        &disc,
                        &[
                            vec![(3, 11), (3, 22), (0, 0)],
                            vec![(1, 12), (2, 22), (0, 33)],
                        ],
                    ),
                )
                .with(
                    ctdb.clone(),
                    StatusCode::OK,
                    ctdb_answer(&[(5, vec![1, 2, 3]), (2, vec![1, 2, 4])]),
                ),
        )
        .await;
        let lookups = fake.databases().lookup(&disc).await;
        assert_eq!(
            lookups.accuraterip,
            Answer::Found(vec![
                BTreeMap::from([(11, 3), (12, 1)]),
                BTreeMap::from([(22, 5)]),
                // A checksum with no confidence counts for nothing.
                BTreeMap::new(),
            ])
        );
        assert_eq!(lookups.accuraterip.track(2), None);
        assert_eq!(
            lookups.ctdb,
            Answer::Found(vec![
                BTreeMap::from([(1, 7)]),
                BTreeMap::from([(2, 7)]),
                BTreeMap::from([(3, 5), (4, 2)]),
            ])
        );

        // A disc neither has: AccurateRip 404s, CTDB has no entries.
        let other = toc(&[0, 40, 80], 121);
        let (_, other_ctdb) = paths(&other);
        let fake = FakeDatabases::start(Answers::default().with(
            other_ctdb,
            StatusCode::OK,
            ctdb_answer(&[]),
        ))
        .await;
        let lookups = fake.databases().lookup(&other).await;
        assert_eq!(lookups.accuraterip, Answer::NotFound);
        assert_eq!(lookups.ctdb, Answer::NotFound);
        assert_eq!(lookups.ctdb.lookup(), Lookup::NotFound);

        // A server error and a garbled answer fail.
        let fake = FakeDatabases::start(
            Answers::default()
                .with(accuraterip, StatusCode::SERVICE_UNAVAILABLE, "busy")
                .with(ctdb, StatusCode::OK, ctdb_answer(&[(5, vec![1, 2])])),
        )
        .await;
        let lookups = fake.databases().lookup(&disc).await;
        assert_eq!(
            lookups.accuraterip,
            Answer::Failed("AccurateRip answered 503 Service Unavailable".to_owned())
        );
        let Answer::Failed(message) = lookups.ctdb else {
            panic!("{:?}", lookups.ctdb)
        };
        assert!(
            message.starts_with("CTDB's answer couldn't be read"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn no_network_or_a_slow_database_fails_the_lookup_in_time() {
        let disc = toc(&[0, 40, 80], 120);
        // Nothing listens on the port any more.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let base = format!("http://{address}");
        let databases = Databases::new(Endpoints {
            accuraterip: base.clone(),
            ctdb: base,
            ..Endpoints::default()
        })
        .unwrap();
        let lookups = databases.lookup(&disc).await;
        let Answer::Failed(message) = &lookups.accuraterip else {
            panic!("{lookups:?}")
        };
        assert!(
            message.starts_with("couldn't connect to AccurateRip"),
            "{message}"
        );
        assert!(matches!(lookups.ctdb, Answer::Failed(_)));

        let fake = FakeDatabases::start(Answers {
            delay: Duration::from_secs(5),
            ..Answers::default()
        })
        .await;
        let databases = Databases::new(Endpoints {
            timeout: Duration::from_millis(200),
            ..fake.endpoints()
        })
        .unwrap();
        let started = std::time::Instant::now();
        let lookups = databases.lookup(&disc).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            lookups.accuraterip,
            Answer::Failed("AccurateRip didn't answer in time".to_owned())
        );
        assert_eq!(
            lookups.ctdb,
            Answer::Failed("CTDB didn't answer in time".to_owned())
        );
    }

    /// The real databases, for a disc both have: Bloc Party's Silent Alarm
    /// (2005), whose TOC whipper's tests have from cd-discid (`bloc.toc`).
    /// Its first track starts after a hidden one. Two requests.
    #[tokio::test]
    #[ignore = "looks a disc up in the real AccurateRip and CTDB"]
    async fn a_well_known_disc_is_in_both_databases() {
        let starts = [
            15_370, 35_019, 51_532, 69_190, 84_292, 96_826, 112_527, 132_448, 148_595, 168_072,
            185_539, 203_331, 222_103,
        ];
        // From the LBAs cd-discid has, which count the 150-sector lead-in.
        let disc = toc(&starts.map(|start| start - 150), 243_366 - 150);
        let cdtoc = disc.to_cdtoc();
        assert_eq!(
            cdtoc.accuraterip_id().to_string(),
            "013-001af2de-0105994e-ad0be00d"
        );
        let lookups = Databases::new(Endpoints::default())
            .unwrap()
            .lookup(&disc)
            .await;
        println!("{lookups:#?}");
        for answer in [&lookups.accuraterip, &lookups.ctdb] {
            let Answer::Found(tracks) = answer else {
                panic!("{answer:?}")
            };
            assert_eq!(tracks.len(), 13);
            assert!(tracks.iter().all(|track| !track.is_empty()));
        }
    }
}
