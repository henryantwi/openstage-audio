//! The registry entries that let DAWs find the driver.

use std::io::{ErrorKind, Result};

use winreg::RegKey;

use crate::DRIVER_NAME;

fn class_key(clsid: &str) -> String {
    format!("SOFTWARE\\Classes\\CLSID\\{clsid}")
}

fn asio_key() -> String {
    format!("SOFTWARE\\ASIO\\{DRIVER_NAME}")
}

/// `root` is HKEY_LOCAL_MACHINE, except in tests.
pub fn register(root: &RegKey, clsid: &str, dll: &str) -> Result<()> {
    let (class, _) = root.create_subkey(class_key(clsid))?;
    class.set_value("", &DRIVER_NAME)?;
    let (server, _) = class.create_subkey("InprocServer32")?;
    server.set_value("", &dll)?;
    server.set_value("ThreadingModel", &"Apartment")?;
    // Written last, so DAWs never list a driver that is only half registered.
    let (asio, _) = root.create_subkey(asio_key())?;
    asio.set_value("CLSID", &clsid)?;
    asio.set_value("Description", &DRIVER_NAME)
}

pub fn unregister(root: &RegKey, clsid: &str) -> Result<()> {
    for key in [asio_key(), class_key(clsid)] {
        match root.delete_subkey_all(key) {
            Err(err) if err.kind() != ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::HKEY_CURRENT_USER;

    #[test]
    fn registering_and_unregistering_leaves_nothing_behind() {
        // A throwaway key, so the test needs no administrator rights.
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let scratch = format!("Software\\OsaDriverTest{}", std::process::id());
        let (root, _) = user.create_subkey(&scratch).unwrap();

        register(&root, "{TEST}", "C:\\osa_asio.dll").unwrap();
        let asio = root.open_subkey(asio_key()).unwrap();
        let clsid: String = asio.get_value("CLSID").unwrap();
        assert_eq!(clsid, "{TEST}");
        let server = root
            .open_subkey(class_key("{TEST}") + "\\InprocServer32")
            .unwrap();
        let dll: String = server.get_value("").unwrap();
        assert_eq!(dll, "C:\\osa_asio.dll");

        unregister(&root, "{TEST}").unwrap();
        assert!(root.open_subkey(asio_key()).is_err());
        assert!(root.open_subkey(class_key("{TEST}")).is_err());
        unregister(&root, "{TEST}").unwrap(); // already gone is fine
        user.delete_subkey_all(&scratch).unwrap();
    }
}
