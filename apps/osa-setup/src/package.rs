//! The files that the installer carries at its own end.
//!
//! So building it needs none of the other programs: `osa-setup pack` adds them later.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use osa_desk::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What a file ends with if it carries others.
const MARK: &[u8; 16] = b"OSA PACKAGE 0001";
/// After the index come its hash, its length and the mark.
const TAIL: u64 = HASH as u64 + 4 + MARK.len() as u64;
const HASH: usize = 32;
const MAX_INDEX: u32 = 1 << 20;
const MAX_FILE: u64 = 256 << 20;

/// What nobody can do without.
pub const NEEDED: [&str; 6] = [
    "osa-controller.exe",
    "osa-soundcard.exe",
    "osa-send.exe",
    "osa-listen.exe",
    "osa.exe",
    "osa_asio.dll",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Packed {
    pub name: String,
    pub size: u64,
    sha256: String,
    /// Where it is in the whole file, and how long it is there.
    at: u64,
    length: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Index {
    version: String,
    /// How long the program itself is.
    program: u64,
    files: Vec<Packed>,
}

pub struct Package {
    path: PathBuf,
    index: Index,
}

fn hash(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether this is a name and nothing else, such as a path to another folder.
pub fn is_plain(name: &str) -> bool {
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_. ".contains(c);
    !name.is_empty() && !name.starts_with('.') && name.chars().all(fine)
}

impl Package {
    /// Returns None if the file carries nothing.
    pub fn open(path: &Path) -> Result<Option<Self>> {
        let mut file = File::open(path)?;
        let length = file.seek(SeekFrom::End(0))?;
        let Some(tail) = length.checked_sub(TAIL) else {
            return Ok(None);
        };
        file.seek(SeekFrom::Start(tail))?;
        let (mut index_hash, mut size) = ([0; HASH], [0; 4]);
        let mut mark = [0; MARK.len()];
        file.read_exact(&mut index_hash)?;
        file.read_exact(&mut size)?;
        file.read_exact(&mut mark)?;
        if mark != *MARK {
            return Ok(None);
        }
        const DAMAGED: &str = "the installer is damaged. Copy or download it again";
        let size = u32::from_le_bytes(size);
        let start = tail.checked_sub(size.into()).filter(|_| size <= MAX_INDEX);
        let start = start.ok_or(DAMAGED)?;
        file.seek(SeekFrom::Start(start))?;
        let mut text = vec![0; size as usize];
        file.read_exact(&mut text)?;
        if Sha256::digest(&text)[..] != index_hash {
            return Err(DAMAGED.into());
        }
        let index: Index = serde_json::from_slice(&text).map_err(|_| DAMAGED)?;
        let fits = |packed: &Packed| {
            let end = packed.at.checked_add(packed.length);
            packed.at >= index.program
                && end.is_some_and(|end| end <= start)
                && packed.size <= MAX_FILE
                && is_plain(&packed.name)
        };
        if !index.files.iter().all(fits) {
            return Err(DAMAGED.into());
        }
        Ok(Some(Self {
            path: path.to_owned(),
            index,
        }))
    }

    pub fn version(&self) -> &str {
        &self.index.version
    }

    pub fn files(&self) -> &[Packed] {
        &self.index.files
    }

    /// Unpacks a file, and checks that nothing in it has changed.
    pub fn read(&self, packed: &Packed) -> Result<Vec<u8>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(packed.at))?;
        let unpacked = DeflateDecoder::new(file.take(packed.length));
        let mut data = Vec::new();
        let result = unpacked.take(packed.size + 1).read_to_end(&mut data);
        if result.is_err() || data.len() as u64 != packed.size || hash(&data) != packed.sha256 {
            return Err(format!(
                "the installer is damaged, as {} in it has changed. Copy or download it again",
                packed.name
            )
            .into());
        }
        Ok(data)
    }

    /// The installer without what it carries, which can still remove everything.
    pub fn program(&self) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        let file = File::open(&self.path)?;
        file.take(self.index.program).read_to_end(&mut data)?;
        Ok(data)
    }
}

/// Writes an installer that carries all files of a folder.
pub fn pack(program: &[u8], folder: &Path, version: &str, to: &Path) -> Result<Package> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let name = entry.file_name().into_string();
            names.push(name.map_err(|name| format!("{name:?} is not a name that works"))?);
        }
    }
    names.sort();
    for needed in NEEDED {
        if !names.iter().any(|name| name == needed) {
            return Err(format!("{needed} is missing in {}", folder.display()).into());
        }
    }
    let mut out = program.to_vec();
    let mut files = Vec::new();
    for name in names {
        if !is_plain(&name) {
            return Err(format!("{name:?} is not a name that works").into());
        }
        let data = std::fs::read(folder.join(&name))?;
        let at = out.len() as u64;
        let mut packer = DeflateEncoder::new(&mut out, Compression::best());
        packer.write_all(&data)?;
        packer.finish()?;
        files.push(Packed {
            name,
            size: data.len() as u64,
            sha256: hash(&data),
            at,
            length: out.len() as u64 - at,
        });
    }
    let index = Index {
        version: version.to_owned(),
        program: program.len() as u64,
        files,
    };
    let text = serde_json::to_vec(&index)?;
    let size = u32::try_from(text.len()).map_err(io::Error::other)?;
    let index_hash = Sha256::digest(&text);
    out.extend(text);
    out.extend(index_hash);
    out.extend(size.to_le_bytes());
    out.extend(MARK);
    std::fs::write(to, out)?;
    let package = Package::open(to)?.ok_or("the new installer cannot be read")?;
    for packed in package.files() {
        package.read(packed)?;
    }
    Ok(package)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An installer with small files instead of programs, and a folder for it.
    pub fn example(name: &str, version: &str) -> (PathBuf, PathBuf) {
        let folder = std::env::temp_dir().join(format!("osa-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let files = folder.join("files");
        std::fs::create_dir_all(&files).unwrap();
        for needed in NEEDED {
            std::fs::write(
                files.join(needed),
                format!("{needed} {version}").repeat(100),
            )
            .unwrap();
        }
        let installer = folder.join("setup.exe");
        pack(b"the program itself", &files, version, &installer).unwrap();
        (folder, installer)
    }

    #[test]
    fn what_goes_in_comes_out() {
        let (folder, installer) = example("package", "1.2.3");
        let package = Package::open(&installer).unwrap().unwrap();
        assert_eq!(package.version(), "1.2.3");
        assert_eq!(package.files().len(), NEEDED.len());
        assert_eq!(package.program().unwrap(), b"the program itself");
        for packed in package.files() {
            let expected = std::fs::read(folder.join("files").join(&packed.name)).unwrap();
            assert_eq!(package.read(packed).unwrap(), expected);
        }

        // Every byte that it carries is checked.
        let good = std::fs::read(&installer).unwrap();
        for at in b"the program itself".len()..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 1;
            std::fs::write(&installer, &bad).unwrap();
            let works = match Package::open(&installer) {
                Ok(Some(package)) => {
                    let mut files = package.files().iter();
                    files.all(|packed| package.read(packed).is_ok())
                }
                Ok(None) | Err(_) => false,
            };
            assert!(!works, "byte {at}");
        }
        std::fs::write(&installer, b"short").unwrap();
        assert!(Package::open(&installer).unwrap().is_none());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn names_cannot_leave_the_folder() {
        for bad in ["", "..", ".x", "a/b", r"a\b", "c:x", "a\u{0}"] {
            assert!(!is_plain(bad), "{bad:?}");
        }
        assert!(is_plain("osa_asio.dll") && is_plain("LICENSE-MIT.txt"));
    }
}
