//! Gives instructions to the other programs, from a program without audio.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use osa_control::{Action, Controller, Key};
use osa_protocol::MAX_PACKET_LEN;

use crate::adapters::{adapters, discovery_port};
use crate::network::{open_discovery, read_discovery};
use crate::{device_id, random_id};

const TICK: Duration = Duration::from_millis(5);
/// The most packets to read in a row, so that a flood cannot hold up the rest.
const MAX_PACKETS: usize = 64;

pub struct Desk {
    pub controller: Controller,
    socket: UdpSocket,
    discovery: UdpSocket,
    epoch: Instant,
}

impl Desk {
    /// Without a key, it only hears who is there.
    pub fn open(key: Option<Key>) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_nonblocking(true)?;
        let port = socket.local_addr()?.port();
        let mut controller = Controller::new(device_id()?, port, key, Box::new(random_id), 0.0);
        controller.set_adapters(adapters());
        Ok(Self {
            controller,
            socket,
            discovery: open_discovery()?,
            epoch: Instant::now(),
        })
    }

    pub fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Works until `done` says so or the time is up. Returns whether it was done.
    pub fn run(&mut self, limit: Duration, mut done: impl FnMut(&Controller) -> bool) -> bool {
        let started = Instant::now();
        while !done(&self.controller) {
            if started.elapsed() > limit {
                return false;
            }
            self.step();
            std::thread::sleep(TICK);
        }
        true
    }

    /// Does what is due, without waiting. Call this every few milliseconds.
    pub fn step(&mut self) {
        let mut bytes = [0; MAX_PACKET_LEN];
        let now = self.now();
        let controller = &mut self.controller;
        for _ in 0..MAX_PACKETS {
            match self.socket.recv_from(&mut bytes) {
                Ok((length, SocketAddr::V4(from))) => {
                    controller.receive(&bytes[..length], from, now)
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                // Such as an answer that nobody is there. There may be more behind it.
                Ok(_) | Err(_) => {}
            }
        }
        read_discovery(&self.discovery, |bytes, from| {
            controller.receive(bytes, from, now);
        });
        let mut actions = Vec::new();
        controller.poll(now, &mut actions);
        for action in actions {
            // What gets lost is sent again, so errors do not matter.
            let _ = match action {
                Action::Send { to, packet } => self.socket.send_to(&packet, to),
                Action::Broadcast { to, packet } => {
                    self.discovery.send_to(&packet, (to, discovery_port()))
                }
                _ => continue,
            };
        }
    }

    /// Looks for network connections that are new or gone. That can take a while.
    pub fn refresh(&mut self) {
        self.controller.set_adapters(adapters());
    }
}
