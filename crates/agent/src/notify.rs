//! Telling systemd how the agent is doing (`sd_notify`), for the unit's
//! `Type=notify`: `READY=1` once it is running, a `STATUS=` line that
//! `systemctl status` shows, and `STOPPING=1` when it shuts down.
//!
//! It is one datagram to the socket in `$NOTIFY_SOCKET`, so it needs no
//! library. Outside systemd the variable isn't set and nothing is sent.

use std::{env, ffi::OsString};

/// Send `state` (`KEY=value` lines) to systemd, if it is listening. Failing
/// to is only worth a debug line: the agent works the same without it.
pub fn notify(state: &str) {
    let Some(socket) = env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    if let Err(error) = send(&socket, state) {
        tracing::debug!(%error, "couldn't notify systemd");
    }
}

/// The agent is up.
pub fn ready() {
    notify("READY=1");
}

/// What the agent is doing, for `systemctl status`.
pub fn status(status: &str) {
    // A status is one line.
    notify(&format!("STATUS={}", status.replace('\n', " ")));
}

/// The agent is shutting down.
pub fn stopping() {
    notify("STOPPING=1\nSTATUS=Shutting down");
}

#[cfg(target_os = "linux")]
fn send(socket: &OsString, state: &str) -> std::io::Result<()> {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram},
        },
    };

    let bytes = socket.as_bytes();
    // An address starting with @ is in the abstract namespace.
    let address = match bytes.strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(std::path::Path::new(socket))?,
    };
    let datagram = UnixDatagram::unbound()?;
    datagram.send_to_addr(state.as_bytes(), &address)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn send(_socket: &OsString, _state: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn a_state_reaches_the_socket() {
        let dir = env::temp_dir().join(format!("discurator-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notify");
        let _ = std::fs::remove_file(&path);
        let listener = UnixDatagram::bind(&path).unwrap();
        send(&path.clone().into_os_string(), "READY=1").unwrap();
        let mut buffer = [0; 64];
        let n = listener.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..n], b"READY=1");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
