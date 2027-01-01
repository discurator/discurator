//! Write the synthetic Media library tree the Scan tests use
//! (`discurator_agent::fixtures::library`) into a folder, to try a Scan
//! against a dev server with a local Agent. Made from tones: no recorded
//! audio, and no real names.
//!
//! ```bash
//! cargo run -p discurator-agent --features fixtures --example synthetic_library -- \
//!     /tmp/library [--musicbrainz-album <id>]
//! # Or a few thousand small FLAC albums, for bulk jobs at scale:
//! cargo run -p discurator-agent --features fixtures --example synthetic_library -- \
//!     /tmp/library --many 3000
//! # Or albums of longer tracks, to time a Scan (#559): 100 albums of 10
//! # 30-second tracks, about 5 GB:
//! cargo run -p discurator-agent --features fixtures --example synthetic_library -- \
//!     /tmp/library --sized 100 10 30
//! # Then, to see what a rescan makes of it:
//! cargo run -p discurator-agent --features fixtures --example synthetic_library -- \
//!     /tmp/library --rearrange
//! ```

use std::path::PathBuf;

use discurator_agent::fixtures::library::{self, Ids};

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("the folder to write the tree in"));
    let mut ids = Ids::default();
    let mut rearrange = false;
    let mut many = None;
    let mut sized = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--musicbrainz-album" => ids.musicbrainz_album = args.next(),
            "--rearrange" => rearrange = true,
            "--many" => {
                many = args
                    .next()
                    .map(|count| count.parse::<usize>().expect("a count"))
            }
            "--sized" => {
                let mut next = |what| args.next().expect(what);
                sized = Some((
                    next("a count of albums").parse::<usize>().expect("a count"),
                    next("a count of tracks").parse::<usize>().expect("a count"),
                    next("seconds a track").parse::<f64>().expect("seconds"),
                ));
            }
            other => panic!("unknown argument {other}"),
        }
    }
    if let Some((albums, tracks, seconds)) = sized {
        let paths = library::sized(&root, albums, tracks, seconds);
        println!("wrote {} files under {}", paths.len(), root.display());
    } else if let Some(albums) = many {
        let paths = library::many(&root, albums, 2);
        println!("wrote {} files under {}", paths.len(), root.display());
    } else if rearrange {
        library::rearrange(&root);
        println!("rearranged {}", root.display());
    } else {
        let paths = library::build(&root, &ids);
        println!("wrote {} files under {}", paths.len(), root.display());
    }
}
