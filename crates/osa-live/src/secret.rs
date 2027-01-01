//! Keeps the system code unreadable for others, such as in a copied folder.
//!
//! It cannot protect the code from programs that the same person runs.

#[cfg(windows)]
pub use protected::{open, seal};
#[cfg(not(windows))]
pub use unprotected::{open, seal};

#[cfg(windows)]
mod protected {
    use std::io;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
        let length = data.len().try_into();
        Ok(CRYPT_INTEGER_BLOB {
            cbData: length.map_err(|_| io::ErrorKind::InvalidInput)?,
            pbData: data.as_ptr().cast_mut(),
        })
    }

    /// Copies what Windows returned, and gives the memory back.
    fn take(result: i32, out: CRYPT_INTEGER_BLOB) -> io::Result<Vec<u8>> {
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: after success, `out` describes memory that is now ours to free.
        unsafe {
            let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            Ok(data)
        }
    }

    const EMPTY: CRYPT_INTEGER_BLOB = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };

    pub fn seal(data: &[u8]) -> io::Result<Vec<u8>> {
        let (input, mut out) = (blob(data)?, EMPTY);
        // SAFETY: Windows only reads the input, despite the pointer's type.
        let result = unsafe {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        take(result, out)
    }

    pub fn open(sealed: &[u8]) -> io::Result<Vec<u8>> {
        let (input, mut out) = (blob(sealed)?, EMPTY);
        // SAFETY: as in `seal`.
        let result = unsafe {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        take(result, out)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn secrets_can_be_read_again_and_damage_is_noticed() {
            let sealed = super::seal(b"0123456789").unwrap();
            assert!(!sealed.windows(10).any(|part| part == b"0123456789"));
            assert_eq!(super::open(&sealed).unwrap(), b"0123456789");
            let mut damaged = sealed.clone();
            *damaged.last_mut().unwrap() ^= 1;
            assert!(super::open(&damaged).is_err());
            assert!(super::open(b"").is_err());
        }
    }
}

#[cfg(not(windows))]
mod unprotected {
    use std::io;

    pub fn seal(data: &[u8]) -> io::Result<Vec<u8>> {
        Ok(data.to_vec())
    }

    pub fn open(sealed: &[u8]) -> io::Result<Vec<u8>> {
        Ok(sealed.to_vec())
    }
}
