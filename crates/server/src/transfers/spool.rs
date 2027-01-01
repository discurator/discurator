//! The server's Transfer spool: `transfers/` in the data directory, where a
//! file relayed between two Agents waits, one `<id>.part` per Transfer file,
//! from its first piece until the receiving Agent has it.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

/// The spool, if the server has a data directory.
#[derive(Clone, Debug, Default)]
pub struct Spool {
    dir: Option<PathBuf>,
    /// How much it may hold at once, in bytes.
    pub max_bytes: u64,
}

impl Spool {
    /// `transfers/` in `data_dir`, made if it isn't there.
    pub fn open(data_dir: Option<&Path>, max_bytes: u64) -> io::Result<Self> {
        let dir = match data_dir {
            Some(data_dir) => {
                let dir = data_dir.join("transfers");
                std::fs::create_dir_all(&dir)?;
                Some(dir)
            }
            None => None,
        };
        Ok(Self { dir, max_bytes })
    }

    /// Whether Transfers between Agents can go through it.
    pub fn available(&self) -> bool {
        self.dir.is_some()
    }

    /// Where the Transfer file `file` waits.
    pub fn path(&self, file: i64) -> Option<PathBuf> {
        self.dir
            .as_ref()
            .map(|dir| dir.join(format!("{file}.part")))
    }

    /// The Transfer files it has something of: its `<id>.part` files.
    /// Anything else in its folder isn't its own.
    pub fn files(&self) -> io::Result<Vec<i64>> {
        let Some(dir) = &self.dir else {
            return Ok(Vec::new());
        };
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let name = entry?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".part"))
                .and_then(|id| id.parse().ok())
            {
                files.push(id);
            }
        }
        Ok(files)
    }

    /// How many bytes of `file` it has.
    pub fn received(&self, file: i64) -> u64 {
        self.path(file)
            .and_then(|path| std::fs::metadata(path).ok())
            .map_or(0, |metadata| metadata.len())
    }

    /// Add `bytes` to the end of `file`.
    pub fn append(&self, file: i64, bytes: &[u8]) -> io::Result<()> {
        let path = self
            .path(file)
            .ok_or_else(|| io::Error::other("the server has no Transfer spool"))?;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        out.write_all(bytes)?;
        out.sync_data()
    }

    /// The SHA-256 of what it has of `file`, as lowercase hex.
    pub fn sha256(&self, file: i64) -> io::Result<String> {
        use sha2::Digest;
        let path = self
            .path(file)
            .ok_or_else(|| io::Error::other("the server has no Transfer spool"))?;
        let mut hasher = sha2::Sha256::new();
        let mut input = std::fs::File::open(path)?;
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = io::Read::read(&mut input, &mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// Forget `file`: the receiving Agent has it, or it is sent again.
    pub fn remove(&self, file: i64) {
        if let Some(path) = self.path(file)
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(file, %error, "couldn't remove a Transfer's file from the spool");
        }
    }
}
