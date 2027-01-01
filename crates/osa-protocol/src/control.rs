//! Instructions between programs that share a system code.

use std::net::{Ipv4Addr, SocketAddrV4};

use crate::announce::{Mac, Signed, read_name, split_mac, start};
use crate::media::{ParseError, check_start, u16_at, u32_at, u64_at};
use crate::{MAX_PACKET_LEN, name_is_valid};

const TYPE_CONTROL: u8 = 4;
const HEADER_LEN: usize = 64;

/// What every control packet starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub from_device: u64,
    pub to_device: u64,
    pub key_tag: u32,
    /// Increases with each packet that one side sends to the other.
    pub counter: u32,
    /// Chosen by the side that sends this packet.
    pub from_nonce: u64,
    /// Chosen by the side that gets this packet. 0 in a Hello.
    pub to_nonce: u64,
    /// Where this packet is sent to. Whoever gets it checks that this is its own
    /// address, so nobody can pass packets on and pretend to be the other side.
    pub to_address: SocketAddrV4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Outcome {
    Ok = 0,
    /// There is no such stream or destination here.
    Unknown = 1,
    /// The source already serves as many receivers as it can.
    Busy = 2,
    /// Somebody else changed it in the meantime.
    Changed = 3,
    Locked = 4,
    /// The settings file decides, not the network.
    Manual = 5,
    /// It feeds a mixing console, which has to be allowed there.
    Protected = 6,
    Unsupported = 7,
    NotSaved = 8,
    /// The source's network connection cannot carry another copy.
    TooSlow = 9,
    /// Another computer with the same identity is connected.
    Duplicate = 10,
}

impl Outcome {
    fn from_code(code: u16) -> Option<Self> {
        Some(match code {
            0 => Self::Ok,
            1 => Self::Unknown,
            2 => Self::Busy,
            3 => Self::Changed,
            4 => Self::Locked,
            5 => Self::Manual,
            6 => Self::Protected,
            7 => Self::Unsupported,
            8 => Self::NotSaved,
            9 => Self::TooSlow,
            10 => Self::Duplicate,
            _ => return None,
        })
    }
}

/// How a destination is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u16)]
pub enum SinkStatus {
    /// It is not connected to anything.
    #[default]
    Idle = 0,
    /// The source has not been found, or does not answer.
    Looking = 1,
    /// Audio is arriving.
    Playing = 2,
    /// Connected, but the source's device gives no audio.
    NoDevice = 3,
    /// Connected, and audio should be arriving, but is not.
    NoAudio = 4,
    /// The source said no.
    Refused = 5,
    /// The settings file decides what it plays.
    Manual = 6,
    /// This computer's system code or saved connection cannot be read.
    Unreadable = 7,
}

impl SinkStatus {
    fn from_code(code: u16) -> Option<Self> {
        Some(match code {
            0 => Self::Idle,
            1 => Self::Looking,
            2 => Self::Playing,
            3 => Self::NoDevice,
            4 => Self::NoAudio,
            5 => Self::Refused,
            6 => Self::Manual,
            7 => Self::Unreadable,
            _ => return None,
        })
    }
}

/// A stream of a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StreamRef {
    pub device_id: u64,
    pub stream_id: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// The counter of the Lease this answers, or 0.
    pub request: u32,
    pub stream_id: u16,
    pub sink_id: u16,
    pub outcome: Outcome,
    /// How long audio keeps coming without another Lease.
    pub seconds: u16,
    /// The session of the audio, or 0 while there is none.
    pub session_id: u32,
    pub sample_rate: u32,
    pub channels: u16,
    /// Whether the source's device is giving audio.
    pub running: bool,
    /// The source's run ID.
    pub run_id: u32,
}

/// Something a program says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// The computer's name.
    Name(String),
    Source {
        stream_id: u16,
        channels: u16,
        running: bool,
        sample_rate: u32,
        name: String,
    },
    Sink(SinkRecord),
    /// Somebody who gets a stream.
    Listener {
        stream_id: u16,
        sink_id: u16,
        device_id: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkRecord {
    pub sink_id: u16,
    pub channels: u16,
    pub status: SinkStatus,
    /// Why the source said no, if it did.
    pub reason: Outcome,
    pub locked: bool,
    /// Counts the changes to its connection.
    pub revision: u32,
    pub wanted: Option<StreamRef>,
    /// The wanted computer's name when it was last known.
    pub wanted_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connect {
    pub sink_id: u16,
    /// The change is refused if the destination's revision is not this.
    pub expected_revision: u32,
    /// None disconnects.
    pub source: Option<StreamRef>,
    pub name: String,
    /// Whether single channels are to be patched, which is not possible yet.
    pub patched: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Hello,
    Welcome,
    /// Asks for a stream, or for more time.
    Lease {
        stream_id: u16,
        sink_id: u16,
        run_id: u32,
    },
    Grant(Grant),
    Release {
        stream_id: u16,
        sink_id: u16,
    },
    GetState,
    State {
        /// The counter of the packet this answers.
        request: u32,
        outcome: Outcome,
        run_id: u32,
        records: Vec<Record>,
    },
    Connect(Connect),
}

const SOURCE_RUNNING: u16 = 1;
const SINK_LOCKED: u16 = 1;

fn device(source: Option<StreamRef>) -> (u64, u16) {
    source.map_or((0, 0), |source| (source.device_id, source.stream_id))
}

fn stream_ref(device_id: u64, stream_id: u16) -> Option<StreamRef> {
    (device_id != 0).then_some(StreamRef {
        device_id,
        stream_id,
    })
}

impl Record {
    fn write(&self, out: &mut Vec<u8>) {
        let start = out.len();
        let mut put = |kind: u16| {
            out.extend(kind.to_be_bytes());
            out.extend([0; 2]);
        };
        match self {
            Self::Name(name) => {
                put(1);
                out.extend(name.as_bytes());
            }
            Self::Source {
                stream_id,
                channels,
                running,
                sample_rate,
                name,
            } => {
                put(2);
                out.extend(stream_id.to_be_bytes());
                out.extend(channels.to_be_bytes());
                out.extend(if *running { SOURCE_RUNNING } else { 0 }.to_be_bytes());
                out.extend([0; 2]);
                out.extend(sample_rate.to_be_bytes());
                out.extend(name.as_bytes());
            }
            Self::Sink(sink) => {
                put(3);
                let (device, stream) = device(sink.wanted);
                out.extend(sink.sink_id.to_be_bytes());
                out.extend(sink.channels.to_be_bytes());
                out.extend((sink.status as u16).to_be_bytes());
                out.extend((sink.reason as u16).to_be_bytes());
                out.extend(sink.revision.to_be_bytes());
                out.extend(if sink.locked { SINK_LOCKED } else { 0 }.to_be_bytes());
                out.extend(stream.to_be_bytes());
                out.extend(device.to_be_bytes());
                out.extend(sink.wanted_name.as_bytes());
            }
            Self::Listener {
                stream_id,
                sink_id,
                device_id,
            } => {
                put(4);
                out.extend(stream_id.to_be_bytes());
                out.extend(sink_id.to_be_bytes());
                out.extend(device_id.to_be_bytes());
            }
        }
        let length = (out.len() - start - 4) as u16;
        out[start + 2..start + 4].copy_from_slice(&length.to_be_bytes());
    }

    /// Returns None for a kind that this version does not know.
    fn parse(kind: u16, body: &[u8]) -> Result<Option<Self>, ParseError> {
        let least = match kind {
            1 => 0,
            2 => 12,
            3 => 24,
            4 => 12,
            _ => return Ok(None),
        };
        if body.len() < least {
            return Err(ParseError::Body);
        }
        Ok(Some(match kind {
            1 => Self::Name(read_name(body)?),
            2 => Self::Source {
                stream_id: u16_at(body, 0),
                channels: u16_at(body, 2),
                running: u16_at(body, 4) & SOURCE_RUNNING != 0,
                sample_rate: u32_at(body, 8),
                name: read_name(&body[12..])?,
            },
            3 => Self::Sink(SinkRecord {
                sink_id: u16_at(body, 0),
                channels: u16_at(body, 2),
                status: SinkStatus::from_code(u16_at(body, 4)).ok_or(ParseError::Body)?,
                reason: Outcome::from_code(u16_at(body, 6)).ok_or(ParseError::Body)?,
                revision: u32_at(body, 8),
                locked: u16_at(body, 12) & SINK_LOCKED != 0,
                wanted: stream_ref(u64_at(body, 16), u16_at(body, 14)),
                wanted_name: read_name(&body[24..])?,
            }),
            _ => Self::Listener {
                stream_id: u16_at(body, 0),
                sink_id: u16_at(body, 2),
                device_id: u64_at(body, 4),
            },
        }))
    }
}

impl Message {
    fn kind(&self) -> u16 {
        match self {
            Self::Hello => 1,
            Self::Welcome => 2,
            Self::Lease { .. } => 3,
            Self::Grant(_) => 4,
            Self::Release { .. } => 5,
            Self::GetState => 6,
            Self::State { .. } => 7,
            Self::Connect(_) => 8,
        }
    }

    fn names_are_valid(&self) -> bool {
        match self {
            Self::Connect(connect) => name_is_valid(&connect.name),
            Self::State { records, .. } => records.iter().all(|record| match record {
                Record::Name(name) | Record::Source { name, .. } => name_is_valid(name),
                Record::Sink(sink) => name_is_valid(&sink.wanted_name),
                Record::Listener { .. } => true,
            }),
            _ => true,
        }
    }

    /// Builds the packet. `sign` gets everything before the code. Returns None if a
    /// name is not valid or the packet would be too long.
    pub fn encode(&self, envelope: &Envelope, sign: impl FnOnce(&[u8]) -> Mac) -> Option<Vec<u8>> {
        if !self.names_are_valid() {
            return None;
        }
        let mut out = start(TYPE_CONTROL, HEADER_LEN);
        out.extend(envelope.from_device.to_be_bytes());
        out.extend(envelope.to_device.to_be_bytes());
        out.extend(envelope.key_tag.to_be_bytes());
        out.extend(envelope.counter.to_be_bytes());
        out.extend(envelope.from_nonce.to_be_bytes());
        out.extend(envelope.to_nonce.to_be_bytes());
        out.extend(envelope.to_address.ip().octets());
        out.extend(envelope.to_address.port().to_be_bytes());
        out.extend(self.kind().to_be_bytes());
        out.extend([0; 8]);
        debug_assert_eq!(out.len(), HEADER_LEN);
        self.write_body(&mut out);
        out.extend(sign(&out));
        (out.len() <= MAX_PACKET_LEN).then_some(out)
    }

    fn write_body(&self, out: &mut Vec<u8>) {
        match self {
            Self::Hello | Self::Welcome | Self::GetState => {}
            Self::Lease {
                stream_id,
                sink_id,
                run_id,
            } => {
                out.extend(stream_id.to_be_bytes());
                out.extend(sink_id.to_be_bytes());
                out.extend(run_id.to_be_bytes());
            }
            Self::Grant(grant) => {
                out.extend(grant.request.to_be_bytes());
                out.extend(grant.stream_id.to_be_bytes());
                out.extend(grant.sink_id.to_be_bytes());
                out.extend((grant.outcome as u16).to_be_bytes());
                out.extend(grant.seconds.to_be_bytes());
                out.extend(grant.session_id.to_be_bytes());
                out.extend(grant.sample_rate.to_be_bytes());
                out.extend(grant.channels.to_be_bytes());
                out.extend(u16::from(grant.running).to_be_bytes());
                out.extend(grant.run_id.to_be_bytes());
            }
            Self::Release { stream_id, sink_id } => {
                out.extend(stream_id.to_be_bytes());
                out.extend(sink_id.to_be_bytes());
            }
            Self::State {
                request,
                outcome,
                run_id,
                records,
            } => {
                out.extend(request.to_be_bytes());
                out.extend((*outcome as u16).to_be_bytes());
                out.extend((records.len() as u16).to_be_bytes());
                out.extend(run_id.to_be_bytes());
                for record in records {
                    record.write(out);
                }
            }
            Self::Connect(connect) => {
                let (device, stream) = device(connect.source);
                out.extend(connect.sink_id.to_be_bytes());
                out.extend((connect.name.len() as u16).to_be_bytes());
                out.extend(connect.expected_revision.to_be_bytes());
                out.extend(device.to_be_bytes());
                out.extend(stream.to_be_bytes());
                out.extend(u16::from(connect.patched).to_be_bytes());
                out.extend(connect.name.as_bytes());
            }
        }
    }

    /// Reads a packet. Whether its code is right is for the caller to check first.
    pub fn parse(packet: &[u8]) -> Result<(Envelope, Self, Signed<'_>), ParseError> {
        let header_len = check_start(packet, TYPE_CONTROL, HEADER_LEN)?;
        let signed = split_mac(packet, header_len)?;
        let envelope = Envelope {
            from_device: u64_at(packet, 8),
            to_device: u64_at(packet, 16),
            key_tag: u32_at(packet, 24),
            counter: u32_at(packet, 28),
            from_nonce: u64_at(packet, 32),
            to_nonce: u64_at(packet, 40),
            to_address: SocketAddrV4::new(Ipv4Addr::from(u32_at(packet, 48)), u16_at(packet, 52)),
        };
        let message = Self::read_body(u16_at(packet, 54), &signed.content[header_len..])?;
        Ok((envelope, message, signed))
    }

    fn read_body(kind: u16, body: &[u8]) -> Result<Self, ParseError> {
        let least = match kind {
            1 | 2 | 6 => 0,
            3 => 8,
            4 => 28,
            5 => 4,
            7 => 12,
            8 => 20,
            _ => return Err(ParseError::Message(kind)),
        };
        if body.len() < least {
            return Err(ParseError::Body);
        }
        let outcome = |at| Outcome::from_code(u16_at(body, at)).ok_or(ParseError::Body);
        Ok(match kind {
            1 => Self::Hello,
            2 => Self::Welcome,
            3 => Self::Lease {
                stream_id: u16_at(body, 0),
                sink_id: u16_at(body, 2),
                run_id: u32_at(body, 4),
            },
            4 => Self::Grant(Grant {
                request: u32_at(body, 0),
                stream_id: u16_at(body, 4),
                sink_id: u16_at(body, 6),
                outcome: outcome(8)?,
                seconds: u16_at(body, 10),
                session_id: u32_at(body, 12),
                sample_rate: u32_at(body, 16),
                channels: u16_at(body, 20),
                running: u16_at(body, 22) != 0,
                run_id: u32_at(body, 24),
            }),
            5 => Self::Release {
                stream_id: u16_at(body, 0),
                sink_id: u16_at(body, 2),
            },
            6 => Self::GetState,
            7 => Self::State {
                request: u32_at(body, 0),
                outcome: outcome(4)?,
                run_id: u32_at(body, 8),
                records: read_records(u16_at(body, 6), &body[12..])?,
            },
            _ => {
                let name_len = usize::from(u16_at(body, 2));
                let name = body.get(20..20 + name_len).ok_or(ParseError::Body)?;
                Self::Connect(Connect {
                    sink_id: u16_at(body, 0),
                    expected_revision: u32_at(body, 4),
                    source: stream_ref(u64_at(body, 8), u16_at(body, 16)),
                    name: read_name(name)?,
                    patched: u16_at(body, 18) != 0,
                })
            }
        })
    }
}

fn read_records(count: u16, mut rest: &[u8]) -> Result<Vec<Record>, ParseError> {
    let mut records = Vec::new();
    for _ in 0..count {
        if rest.len() < 4 {
            return Err(ParseError::Body);
        }
        let (kind, length) = (u16_at(rest, 0), usize::from(u16_at(rest, 2)));
        let body = rest.get(4..4 + length).ok_or(ParseError::Body)?;
        records.extend(Record::parse(kind, body)?);
        rest = &rest[4 + length..];
    }
    Ok(records)
}
