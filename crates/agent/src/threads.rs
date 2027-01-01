//! How many threads the Agent's heaviest reading uses at once: a Scan
//! reads that many files at a time (#559), and checking an Imported Rip
//! decodes that many of a disc's tracks at a time (#560). It scales with
//! the machine: by
//! default, the CPUs the Agent may use (`available_parallelism`, which
//! counts hyperthreads and honours a CPU affinity or cpuset that systemd or
//! a container sets). The `scan_threads` setting overrides it, and `1`
//! reads one file at a time, for a spinning disk where parallel reads seek.

use std::{fmt, num::NonZeroUsize};

/// How many threads, and where that came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Threads {
    count: NonZeroUsize,
    set: bool,
}

impl Threads {
    /// `setting` (`scan_threads`) threads, or with none or `0` the CPUs the
    /// Agent may use (one, if that can't be told).
    pub fn new(setting: Option<usize>) -> Self {
        match setting.and_then(NonZeroUsize::new) {
            Some(count) => Self { count, set: true },
            None => Self {
                count: std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN),
                set: false,
            },
        }
    }

    /// Exactly `count` threads, as if set (at least one).
    pub fn exactly(count: usize) -> Self {
        Self {
            count: NonZeroUsize::new(count).unwrap_or(NonZeroUsize::MIN),
            set: true,
        }
    }

    pub fn get(self) -> usize {
        self.count.get()
    }

    /// Where the number came from, for the log.
    pub fn source(self) -> &'static str {
        if self.set {
            "scan_threads"
        } else {
            "the CPUs the Agent may use"
        }
    }
}

impl Default for Threads {
    fn default() -> Self {
        Self::new(None)
    }
}

impl fmt::Display for Threads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.count, self.source())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_or_zero_is_the_machines_and_a_number_is_itself() {
        let machine = std::thread::available_parallelism().unwrap().get();
        assert_eq!(Threads::new(None).get(), machine);
        assert_eq!(Threads::new(Some(0)), Threads::new(None));
        assert_eq!(Threads::new(None).source(), "the CPUs the Agent may use");
        assert_eq!(Threads::new(Some(3)).get(), 3);
        assert_eq!(Threads::new(Some(3)).to_string(), "3 (scan_threads)");
        assert_eq!(Threads::exactly(0).get(), 1);
    }
}
