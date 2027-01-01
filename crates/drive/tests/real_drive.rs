//! What a real drive answers, for the user to run on a ripping machine with
//! a disc in (#808). It prints INQUIRY, the capabilities page, the CD Read
//! feature, the TOC and the sessions, and fails only if the drive can't be
//! opened or refuses INQUIRY or the TOC:
//!
//! ```bash
//! DISCURATOR_DRIVE=/dev/sr0 cargo test -p discurator-drive --test real_drive -- --ignored --nocapture
//! ```
#![cfg(target_os = "linux")]

use std::path::PathBuf;

use discurator_drive::{Drive, SgIo};

#[test]
#[ignore = "needs a drive with a disc in it, named by DISCURATOR_DRIVE"]
fn print_what_the_drive_answers() {
    let path = PathBuf::from(
        std::env::var_os("DISCURATOR_DRIVE").expect("DISCURATOR_DRIVE names the drive, /dev/sr0"),
    );
    let transport = SgIo::open(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    println!("{}: at most {} bytes a command", path.display(), {
        use discurator_drive::Transport;
        transport.max_transfer()
    });
    let mut drive = Drive::new(transport);

    let inquiry = drive.inquiry().expect("INQUIRY");
    println!("INQUIRY: {inquiry:?}");
    println!("Serial number: {:?}", drive.serial());
    println!("TEST UNIT READY: {:?}", drive.test_unit_ready());
    println!("Capabilities page (2Ah): {:#?}", drive.capabilities());
    println!(
        "GET CONFIGURATION (CD Read, 1Eh): {:#?}",
        drive.configuration()
    );

    let toc = drive.toc().expect("READ TOC");
    println!("TOC: tracks {} to {}", toc.first_track, toc.last_track);
    for entry in &toc.entries {
        println!(
            "  {:>3}: start {:>6}, ADR {}, control {:#04x}{}{}",
            if entry.number == discurator_drive::mmc::LEAD_OUT {
                "out".to_owned()
            } else {
                entry.number.to_string()
            },
            entry.start,
            entry.adr,
            entry.control.0,
            if entry.control.data() { ", data" } else { "" },
            if entry.control.pre_emphasis() {
                ", pre-emphasis"
            } else {
                ""
            },
        );
    }
    println!("Sessions: {:?}", drive.sessions());
}
