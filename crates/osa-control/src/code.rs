//! The system code that people type on each of their computers, and its keys.

use std::fmt;

use hmac::{Hmac, KeyInit, Mac as _};
use osa_protocol::{MAC_LEN, Mac};
use sha2::Sha256;

/// Without I, L, O and U, which are easily mistaken.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const GROUPS: usize = 4;
/// Symbols of each group that carry 5 bits. One more follows, to find mistakes.
const DATA: usize = 4;
/// Every weight is odd, so that any single wrong symbol changes the sum.
const WEIGHTS: [u32; DATA] = [1, 3, 5, 7];

/// 80 random bits, always made by OSA and never chosen by people, who would pick
/// something that can be guessed.
#[derive(Clone, PartialEq, Eq)]
pub struct SystemCode([u8; Self::LEN]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeError {
    /// It does not have this many letters and digits.
    Length(usize),
    /// The group with this number, from 1, has a typing mistake.
    Group(usize),
}

impl fmt::Display for CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(found) => write!(
                f,
                "The code has {} letters and digits, but this has {found}.",
                GROUPS * (DATA + 1)
            ),
            Self::Group(group) => write!(f, "Group {group} has a typing mistake."),
        }
    }
}

impl std::error::Error for CodeError {}

fn check_symbol(group: usize, symbols: &[u32]) -> u32 {
    let sum: u32 = symbols.iter().zip(WEIGHTS).map(|(s, w)| s * w).sum();
    (sum + group as u32 + 1) % 32
}

impl SystemCode {
    pub const LEN: usize = 10;

    pub fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    /// Reads what somebody typed.
    pub fn parse(text: &str) -> Result<Self, CodeError> {
        let typed: Vec<char> = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if typed.len() != GROUPS * (DATA + 1) {
            return Err(CodeError::Length(typed.len()));
        }
        let mut bits = 0_u128;
        for (number, group) in typed.chunks(DATA + 1).enumerate() {
            let mut symbols = [0; DATA + 1];
            for (symbol, typed) in symbols.iter_mut().zip(group) {
                let typed = match typed.to_ascii_uppercase() {
                    'O' => '0',
                    'I' | 'L' => '1',
                    other => other,
                };
                let found = ALPHABET.iter().position(|&a| char::from(a) == typed);
                *symbol = found.ok_or(CodeError::Group(number + 1))? as u32;
            }
            if symbols[DATA] != check_symbol(number, &symbols[..DATA]) {
                return Err(CodeError::Group(number + 1));
            }
            for symbol in &symbols[..DATA] {
                bits = bits << 5 | u128::from(*symbol);
            }
        }
        let mut code = [0; Self::LEN];
        code.copy_from_slice(&bits.to_be_bytes()[16 - Self::LEN..]);
        Ok(Self(code))
    }

    pub fn key(&self) -> Key {
        let tag = hmac(&self.0, &[b"OSA tag 1"]);
        let tag = u32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]]);
        Key {
            secret: hmac(&self.0, &[b"OSA control 1"]),
            // 0 means that there is no key.
            tag: tag.max(1),
        }
    }
}

/// The code as people see it, such as `K7QF5-2M9D8-T4B8R-HW3R0`.
impl fmt::Display for SystemCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut bytes = [0; 16];
        bytes[16 - Self::LEN..].copy_from_slice(&self.0);
        let bits = u128::from_be_bytes(bytes);
        for group in 0..GROUPS {
            if group > 0 {
                f.write_str("-")?;
            }
            let mut symbols = [0; DATA];
            for (place, symbol) in symbols.iter_mut().enumerate() {
                let after = (GROUPS * DATA - 1 - group * DATA - place) * 5;
                *symbol = (bits >> after) as u32 % 32;
            }
            let check = check_symbol(group, &symbols);
            for symbol in symbols.into_iter().chain([check]) {
                write!(f, "{}", char::from(ALPHABET[symbol as usize]))?;
            }
        }
        Ok(())
    }
}

/// So that a code never ends up in a log by accident.
impl fmt::Debug for SystemCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SystemCode(hidden)")
    }
}

/// Signs packets, and checks who signed them.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    secret: [u8; 32],
    /// Tells which code a packet was signed with. Everyone can see it, so it proves
    /// nothing.
    pub tag: u32,
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({:08x})", self.tag)
    }
}

impl Key {
    pub fn sign(&self, content: &[u8]) -> Mac {
        shorten(hmac(&self.secret, &[content]))
    }

    pub fn is_signed(&self, signed: osa_protocol::Signed<'_>) -> bool {
        let mut mac = new_hmac(&self.secret);
        mac.update(signed.content);
        // Takes the same time whether it matches or not.
        mac.verify_truncated_left(signed.mac).is_ok()
    }
}

fn new_hmac(key: &[u8]) -> Hmac<Sha256> {
    Hmac::new_from_slice(key).expect("HMAC takes keys of any length")
}

pub(crate) fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = new_hmac(key);
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

fn shorten(mac: [u8; 32]) -> Mac {
    let mut short = [0; MAC_LEN];
    short.copy_from_slice(&mac[..MAC_LEN]);
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> SystemCode {
        SystemCode::from_bytes([0xFF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x00])
    }

    #[test]
    fn codes_survive_being_written_down_and_typed() {
        let text = code().to_string();
        assert_eq!(text.len(), 23);
        assert_eq!(SystemCode::parse(&text), Ok(code()));
        let sloppy = format!("  {} ", text.to_lowercase().replace('-', " "));
        let sloppy = sloppy.replace('0', "o").replace('1', "l");
        assert_eq!(SystemCode::parse(&sloppy), Ok(code()));
    }

    #[test]
    fn every_single_mistake_is_found_in_its_group() {
        let text = code().to_string().replace('-', "");
        for place in 0..text.len() {
            for symbol in ALPHABET {
                let mut typed = text.clone().into_bytes();
                if typed[place] == *symbol {
                    continue;
                }
                typed[place] = *symbol;
                let typed = String::from_utf8(typed).unwrap();
                let expected = Err(CodeError::Group(place / 5 + 1));
                assert_eq!(SystemCode::parse(&typed), expected);
            }
        }
        // Groups in the wrong order.
        let swapped = format!("{}{}{}", &text[5..10], &text[0..5], &text[10..]);
        assert_eq!(SystemCode::parse(&swapped), Err(CodeError::Group(1)));
        assert_eq!(SystemCode::parse("ABC"), Err(CodeError::Length(3)));
        assert_eq!(
            SystemCode::parse(&"\u{fc}".repeat(20)),
            Err(CodeError::Group(1))
        );
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        let mac = hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(mac[..8], [0x5b, 0xdc, 0xc1, 0x46, 0xbf, 0x60, 0x75, 0x4e]);
    }
}
