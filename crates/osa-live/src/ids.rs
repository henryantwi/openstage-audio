use std::io::{self, ErrorKind};
use std::net::{IpAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::store::{folder, write_new};

/// How long another program, such as a virus scanner, may keep a file to itself.
const PATIENCE: Duration = Duration::from_secs(2);

/// A number from the system's random generator that nobody can guess.
pub fn random_id() -> u64 {
    // It only fails on systems that are too broken to play audio.
    getrandom::u64().expect("the system gives no random numbers")
}

/// Identifies one run of a stream. Never 0, which stands for none.
pub fn session_id() -> u32 {
    (random_id() as u32).max(1)
}

/// This computer's permanent ID, chosen the first time it is needed.
///
/// A file that cannot be read is an error. A new ID would break every connection
/// that was ever made with this computer.
pub fn device_id() -> io::Result<u64> {
    let file = folder()?.join("device-id.txt");
    let read = || match std::fs::read_to_string(&file) {
        Ok(text) => match u64::from_str_radix(text.trim(), 16) {
            Ok(id) if id != 0 => Ok(Some(id)),
            _ => Err(io::Error::new(
                ErrorKind::InvalidData,
                "device-id.txt is damaged. Delete it to give this computer a new identity",
            )),
        },
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    };
    let started = Instant::now();
    let existing = loop {
        match read() {
            Err(err) if err.kind() != ErrorKind::InvalidData && started.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => break result?,
        }
    };
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = random_id().max(1);
    // Programs may start at the same time. Only the first one's ID counts.
    write_new(&file, format!("{id:016x}\n").as_bytes())?;
    read()?.ok_or_else(|| ErrorKind::NotFound.into())
}

/// This computer's address on the network it uses by default.
pub fn local_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Connecting a UDP socket sends nothing. It only picks a route.
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip())
}
