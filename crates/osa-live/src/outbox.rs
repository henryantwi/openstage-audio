//! Sends audio to one receiver without ever waiting.
//!
//! Windows makes a program wait while it cannot get rid of large packets, such as
//! when the computer they are for was switched off. All other receivers would then
//! have to wait too, long enough to hear it. So each receiver has an outbox, and if
//! that is full, only its own packets are lost. It asks for them again.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

/// About 170 ms of 48 channels. Anything older would hardly arrive in time.
#[cfg(windows)]
const MOST_PACKETS: usize = 1024;

pub(crate) struct Outbox {
    // Before the socket, so that it is closed last.
    #[cfg(windows)]
    on_the_way: windows::OnTheWay,
    socket: Arc<UdpSocket>,
    #[cfg(not(windows))]
    address: SocketAddr,
}

impl Outbox {
    pub fn new(socket: &Arc<UdpSocket>, address: SocketAddr) -> Self {
        Self {
            #[cfg(windows)]
            on_the_way: windows::OnTheWay::new(address),
            socket: Arc::clone(socket),
            #[cfg(not(windows))]
            address,
        }
    }

    /// Returns what went wrong with this packet, or with one before it.
    pub fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        #[cfg(windows)]
        return self.on_the_way.send(&self.socket, packet);
        #[cfg(not(windows))]
        return self.socket.send_to(packet, self.address).map(drop);
    }

    /// Whether nothing is on the way any more.
    pub fn is_empty(&mut self) -> bool {
        #[cfg(windows)]
        return self.on_the_way.is_empty();
        #[cfg(not(windows))]
        true
    }
}

#[cfg(windows)]
impl Drop for Outbox {
    fn drop(&mut self) {
        self.on_the_way.call_back(&self.socket);
    }
}

#[cfg(windows)]
mod windows {
    use std::collections::VecDeque;
    use std::os::windows::io::AsRawSocket;
    use std::ptr::{NonNull, null_mut};
    use std::sync::atomic::{Ordering::Acquire, fence};
    use std::time::{Duration, Instant};

    use osa_protocol::MAX_PACKET_LEN;
    use socket2::SockAddr;
    use windows_sys::Win32::Foundation::{HANDLE, RtlNtStatusToDosError, STATUS_PENDING};
    use windows_sys::Win32::Networking::WinSock::{
        SOCKET, WSA_IO_PENDING, WSABUF, WSAGetLastError, WSASendTo,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};

    use super::*;

    /// How long to wait at the end until Windows has let go of everything.
    const PATIENCE: Duration = Duration::from_millis(20);

    /// A packet that Windows reads from and writes to while it is being sent.
    struct Slot {
        state: OVERLAPPED,
        bytes: [u8; MAX_PACKET_LEN],
    }

    /// What became of a packet, or None while it is being sent.
    fn result(slot: NonNull<Slot>) -> Option<io::Result<()>> {
        // SAFETY: slots stay allocated until Windows is done with them. Windows
        // changes this field behind our back, so it has to be read anew each time.
        let status = unsafe { (&raw const (*slot.as_ptr()).state.Internal).read_volatile() };
        match status as i32 {
            STATUS_PENDING => return None,
            0 => {}
            status => {
                // SAFETY: this only looks up a number.
                let code = unsafe { RtlNtStatusToDosError(status) };
                return Some(Err(io::Error::from_raw_os_error(code as i32)));
            }
        }
        fence(Acquire);
        Some(Ok(()))
    }

    pub struct OnTheWay {
        address: SockAddr,
        /// Each of these comes from a `Box`.
        free: Vec<NonNull<Slot>>,
        /// Oldest first. Windows may be using these.
        busy: VecDeque<NonNull<Slot>>,
    }

    // SAFETY: the slots belong to this value alone, apart from Windows.
    unsafe impl Send for OnTheWay {}

    impl OnTheWay {
        pub fn new(address: SocketAddr) -> Self {
            Self {
                address: address.into(),
                free: Vec::new(),
                busy: VecDeque::new(),
            }
        }

        /// Takes back what was sent. Returns what went wrong with it, if anything.
        fn take_back(&mut self) -> io::Result<()> {
            let mut all = Ok(());
            while let Some(&slot) = self.busy.front()
                && let Some(sent) = result(slot)
            {
                self.busy.pop_front();
                self.free.push(slot);
                all = all.and(sent);
            }
            all
        }

        fn free_slot(&mut self) -> Option<NonNull<Slot>> {
            if let Some(slot) = self.free.pop() {
                return Some(slot);
            }
            (self.busy.len() < MOST_PACKETS).then(|| {
                let slot = Slot {
                    // SAFETY: zero is a valid value for every field.
                    state: unsafe { std::mem::zeroed() },
                    bytes: [0; MAX_PACKET_LEN],
                };
                NonNull::from(Box::leak(Box::new(slot)))
            })
        }

        pub fn send(&mut self, socket: &UdpSocket, packet: &[u8]) -> io::Result<()> {
            let before = self.take_back();
            if packet.len() > MAX_PACKET_LEN {
                return Err(ErrorKind::InvalidInput.into());
            }
            let Some(slot) = self.free_slot() else {
                let problem = "the network does not keep up with the audio for a computer";
                return Err(io::Error::new(ErrorKind::WouldBlock, problem));
            };
            // SAFETY: this slot is free, so nobody else uses it, and the packet fits.
            // It stays allocated until `take_back` finds that Windows is done with it.
            // Windows takes a copy of `buffer` and of the address during the call.
            let error = unsafe {
                let Slot { state, bytes } = &mut *slot.as_ptr();
                *state = std::mem::zeroed();
                bytes[..packet.len()].copy_from_slice(packet);
                let buffer = WSABUF {
                    len: packet.len() as u32,
                    buf: bytes.as_mut_ptr(),
                };
                let result = WSASendTo(
                    socket.as_raw_socket() as SOCKET,
                    &raw const buffer,
                    1,
                    null_mut(),
                    0,
                    self.address.as_ptr().cast(),
                    self.address.len(),
                    state,
                    None,
                );
                if result == 0 { 0 } else { WSAGetLastError() }
            };
            if error == 0 || error == WSA_IO_PENDING {
                self.busy.push_back(slot);
                return before;
            }
            self.free.push(slot);
            Err(io::Error::from_raw_os_error(error))
        }

        pub fn is_empty(&mut self) -> bool {
            let _ = self.take_back();
            self.busy.is_empty()
        }

        /// Stops sending, and waits a little until Windows is done with every packet.
        pub fn call_back(&mut self, socket: &UdpSocket) {
            let _ = self.take_back();
            for slot in &self.busy {
                let handle = socket.as_raw_socket() as SOCKET as HANDLE;
                // SAFETY: the socket is open, and the slot is still allocated.
                unsafe { CancelIoEx(handle, &raw const (*slot.as_ptr()).state) };
            }
            let started = Instant::now();
            while !self.busy.is_empty() && started.elapsed() < PATIENCE {
                std::thread::sleep(Duration::from_millis(1));
                let _ = self.take_back();
            }
        }
    }

    impl Drop for OnTheWay {
        /// What Windows still holds on to, if anything, stays allocated for good.
        fn drop(&mut self) {
            for slot in self.free.drain(..) {
                // SAFETY: it came from a `Box`, and Windows is done with it.
                drop(unsafe { Box::from_raw(slot.as_ptr()) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn socket() -> Arc<UdpSocket> {
        Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap())
    }

    #[test]
    fn everything_arrives_in_order() {
        let (from, to) = (socket(), socket());
        to.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut outbox = Outbox::new(&from, to.local_addr().unwrap());
        let mut bytes = [0; 2000];
        for n in 0..5000_u32 {
            let mut packet = vec![n as u8; 1204];
            packet[..4].copy_from_slice(&n.to_be_bytes());
            outbox.send(&packet).unwrap();
            let (length, sender) = to.recv_from(&mut bytes).unwrap();
            assert_eq!(bytes[..length], packet);
            assert_eq!(sender, from.local_addr().unwrap());
        }
    }

    #[test]
    fn problems_are_reported() {
        let mut outbox = Outbox::new(&socket(), "255.255.255.255:9".parse().unwrap());
        // Sockets may not send to everybody unless they ask for that.
        assert!(outbox.send(&[1; 100]).is_err());
        let mut outbox = Outbox::new(&socket(), "127.0.0.1:9".parse().unwrap());
        assert!(outbox.send(&[1; 5000]).is_err());
        // It still works after that.
        assert!(outbox.send(&[1; 100]).is_ok());
    }

    /// Sends 48 channels to one computer that is there and one that is not. Give the
    /// second one in OSA_GONE: an unused address on a network of this computer, such
    /// as a Hyper-V switch.
    #[test]
    #[ignore = "needs a network"]
    fn a_computer_that_is_gone_holds_nobody_up() {
        let gone = std::env::var("OSA_GONE").unwrap().parse().unwrap();
        let (from, to) = (UdpSocket::bind("0.0.0.0:0").unwrap(), socket());
        let from = Arc::new(from);
        let mut here = Outbox::new(&from, to.local_addr().unwrap());
        let mut there = Outbox::new(&from, gone);
        let started = Instant::now();
        let (mut longest, mut failed) = (Duration::ZERO, 0);
        for ms in 0..5000 {
            std::thread::sleep(Duration::from_millis(ms).saturating_sub(started.elapsed()));
            for _ in 0..6 {
                let before = Instant::now();
                here.send(&[0; 1204]).unwrap();
                failed += u32::from(there.send(&[0; 1204]).is_err());
                longest = longest.max(before.elapsed());
            }
        }
        let ending = Instant::now();
        drop((here, there));
        let ending = ending.elapsed();
        println!("longest {longest:?}, {failed} failed, ended in {ending:?}");
        assert!(started.elapsed() < Duration::from_millis(5600));
        assert!(longest < Duration::from_millis(20));
    }
}
