use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, UdpSocket};
use std::path::PathBuf;

/// A random number from the operating system's seed, which is enough for IDs.
pub fn random_id() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// This computer's permanent ID, chosen the first time it is needed.
pub fn device_id() -> io::Result<u64> {
    let settings = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME"));
    let folder = PathBuf::from(settings.ok_or(ErrorKind::NotFound)?).join("OpenStage Audio");
    let file = folder.join("device-id.txt");
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(id) = u64::from_str_radix(text.trim(), 16)
    {
        return Ok(id);
    }
    let id = random_id();
    std::fs::create_dir_all(&folder)?;
    std::fs::write(&file, format!("{id:016x}\n"))?;
    Ok(id)
}

/// This computer's address on the network it uses by default.
pub fn local_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Connecting a UDP socket sends nothing. It only picks a route.
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip())
}
