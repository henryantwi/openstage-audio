//! What changes on a computer when OpenStage Audio is installed or removed.
//!
//! Files are replaced by moving the old ones away first. That works while programs and
//! DAWs use them, and can be taken back if something fails.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use osa_desk::Result;
use serde::{Deserialize, Serialize};
use winreg::RegKey;

use crate::package::{Package, is_plain};
use crate::system;
use crate::work::RESULT;

pub const NAME: &str = "OpenStage Audio";
/// This program, among the installed ones.
pub const SETUP: &str = "osa-setup.exe";
const DRIVER: &str = "osa_asio.dll";
/// What was installed, for the next installer and for removing it.
const LIST: &str = "installed.json";
const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OpenStage Audio";
/// The ports of the driver, the mix player, the sender, and of finding each other.
const PORTS: &str = "47800-47803";
const SHORTCUTS: [(&str, &str, &str); 3] = [
    (
        "OSA Controller",
        "osa-controller.exe",
        "Connects the computers of OpenStage Audio, and shows how they are doing",
    ),
    (
        "OSA Virtual Soundcard",
        "osa-soundcard.exe",
        "The settings of the audio device that DAWs see",
    ),
    (
        "OSA Mix Player",
        "osa-listen.exe",
        "Plays the mix of a DAW on another computer",
    ),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    files: Vec<String>,
}

/// Where everything goes. Tests have places of their own.
pub struct Places {
    /// The folder with all programs.
    pub programs: PathBuf,
    /// The folder in the start menu, for all users.
    pub menu: PathBuf,
    /// HKEY_LOCAL_MACHINE.
    pub registry: RegKey,
    /// Runs `netsh` with these words, and returns whether it worked.
    pub netsh: fn(&[String]) -> Result<bool>,
}

/// What came of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    /// Programs that still use old files, such as a DAW with the driver, have to be
    /// started again.
    pub in_use: bool,
    pub driver_in_use: bool,
    /// Windows did not let other computers in, which people can do later.
    pub firewall_closed: bool,
}

/// What is installed now, if anything. Before there was an installer, there was only the
/// driver, without a version.
pub fn installed(programs: &Path) -> Option<Installed> {
    let text = std::fs::read(programs.join(LIST)).ok();
    let list = text.and_then(|text| serde_json::from_slice(&text).ok());
    let old = || {
        programs.join(DRIVER).is_file().then(|| Installed {
            version: String::new(),
            files: vec![DRIVER.into()],
        })
    };
    list.or_else(old)
}

/// A file that was replaced, and where the old one is now.
struct Swapped {
    path: PathBuf,
    old: Option<PathBuf>,
}

/// A name that nothing has yet.
fn aside(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{name}.{:016x}.old", osa_live::random_id()))
}

/// Does something with a file, and tries again for a while if another program is reading it.
/// Virus scanners and the search do that with new files.
fn patiently<T>(mut act: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    const SHARING_VIOLATION: i32 = 32;
    for _ in 0..30 {
        match act() {
            Err(err) if err.raw_os_error() == Some(SHARING_VIOLATION) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
    act()
}

fn remove_file(path: &Path) -> std::io::Result<()> {
    ignore_missing(patiently(|| std::fs::remove_file(path)))
}

fn ignore_missing(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Moves a file away, if there is one.
fn move_aside(path: &Path) -> Result<Option<PathBuf>> {
    let old = aside(path);
    match patiently(|| std::fs::rename(path, &old)) {
        Ok(()) => Ok(Some(old)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{} cannot be replaced: {err}", path.display()).into()),
    }
}

/// Puts new files in place of the old ones: either all of them, or none.
fn swap(folder: &Path, files: &[(String, Vec<u8>)]) -> Result<Vec<Swapped>> {
    // Writing is what can fail, such as on a full disk, so it comes first.
    let new = |name: &str| folder.join(format!("{name}.new"));
    let write = |(name, data): &(String, Vec<u8>)| {
        let result = std::fs::write(new(name), data);
        result.map_err(|err| format!("{name} could not be written: {err}"))
    };
    let clean = || {
        for (name, _) in files {
            let _ = std::fs::remove_file(new(name));
        }
    };
    if let Err(problem) = files.iter().try_for_each(write) {
        clean();
        return Err(problem.into());
    }
    let mut swapped = Vec::new();
    for (name, _) in files {
        let path = folder.join(name);
        let result = move_aside(&path).and_then(|old| {
            swapped.push(Swapped {
                path: path.clone(),
                old,
            });
            Ok(patiently(|| std::fs::rename(new(name), &path))?)
        });
        if let Err(err) = result {
            undo(&swapped);
            clean();
            return Err(err);
        }
    }
    Ok(swapped)
}

fn undo(swapped: &[Swapped]) {
    for Swapped { path, old } in swapped.iter().rev() {
        // The new one may be in use already, and then only moving it away works.
        if remove_file(path).is_err()
            && let Ok(Some(new)) = move_aside(path)
        {
            system::delete_at_restart(&new);
        }
        if let Some(old) = old {
            let _ = patiently(|| std::fs::rename(old, path));
        }
    }
}

/// Deletes a file that nobody needs any more, now or when Windows starts again. Returns
/// whether that was possible now.
fn discard(path: &Path) -> bool {
    match remove_file(path) {
        Ok(()) => true,
        Err(_) => {
            system::delete_at_restart(path);
            false
        }
    }
}

/// Old files that were in use when something was installed earlier.
fn discard_leftovers(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".old") || name.ends_with(".new") {
            let _ = remove_file(&entry.path());
        }
    }
}

pub fn install(package: &Package, places: &Places) -> Result<Outcome> {
    let folder = &places.programs;
    // Everything is unpacked and checked before anything changes.
    let mut files = Vec::new();
    for packed in package.files() {
        files.push((packed.name.clone(), package.read(packed)?));
    }
    files.push((SETUP.into(), package.program()?));
    let size: usize = files.iter().map(|(_, data)| data.len()).sum();
    let before = installed(folder).unwrap_or_default();
    let list = Installed {
        version: package.version().to_owned(),
        files: files.iter().map(|(name, _)| name.clone()).collect(),
    };
    files.push((LIST.into(), serde_json::to_vec_pretty(&list)?));

    std::fs::create_dir_all(folder)
        .map_err(|err| format!("{} cannot be made: {err}", folder.display()))?;
    discard_leftovers(folder);
    let _ = remove_file(&folder.join(RESULT));
    let mut swapped = swap(folder, &files)?;
    if let Err(err) = tell_windows(places, package.version(), size) {
        undo(&swapped);
        if before.files.is_empty() {
            // Nothing was here before, so nothing of this stays either.
            let _ = uninstall(places);
        }
        return Err(err);
    }

    // What the last version had and this one has not.
    for name in before.files.iter().filter(|name| is_plain(name)) {
        let path = folder.join(name);
        if !list.files.contains(name)
            && let Ok(old @ Some(_)) = move_aside(&path)
        {
            swapped.push(Swapped { path, old });
        }
    }
    // Somebody else may manage the firewall. That is no reason to have nothing at all.
    let mut outcome = Outcome {
        firewall_closed: open_firewall(places).is_err(),
        ..Outcome::default()
    };
    for Swapped { path, old } in swapped {
        if old.is_some_and(|old| !discard(&old)) {
            outcome.in_use = true;
            outcome.driver_in_use |= path.ends_with(DRIVER);
        }
    }
    Ok(outcome)
}

/// Registers the driver and the uninstaller, and adds the start menu.
fn tell_windows(places: &Places, version: &str, size: usize) -> Result<()> {
    let folder = &places.programs;
    let path = |name: &str| folder.join(name);
    osa_asio::register(&places.registry, &path(DRIVER).to_string_lossy())
        .map_err(|err| format!("the audio device could not be registered: {err}"))?;

    std::fs::create_dir_all(&places.menu)?;
    for (name, program, about) in SHORTCUTS {
        let link = places.menu.join(format!("{name}.lnk"));
        system::shortcut(&link, &path(program), about)
            .map_err(|err| format!("the start menu could not be changed: {err}"))?;
    }

    let (key, _) = places.registry.create_subkey(UNINSTALL)?;
    let setup = path(SETUP);
    let remove = format!("\"{}\" --uninstall", setup.display());
    key.set_value("DisplayName", &NAME)?;
    key.set_value("DisplayVersion", &version)?;
    key.set_value("Publisher", &"The OpenStage Audio project")?;
    key.set_value("DisplayIcon", &setup.as_os_str())?;
    key.set_value("InstallLocation", &folder.as_os_str())?;
    key.set_value("UninstallString", &remove)?;
    key.set_value("QuietUninstallString", &format!("{remove} --quiet"))?;
    key.set_value("EstimatedSize", &((size / 1024) as u32))?;
    key.set_value("NoModify", &1_u32)?;
    key.set_value("NoRepair", &1_u32)?;
    Ok(())
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

fn firewall(places: &Places, what: &[&str]) -> Result<bool> {
    let all = [&["advfirewall", "firewall"], what].concat();
    (places.netsh)(&words(&all))
}

fn close_firewall(places: &Places) -> Result<()> {
    // This says no if there is no such rule.
    firewall(places, &["delete", "rule", &format!("name={NAME}")]).map(drop)
}

fn open_firewall(places: &Places) -> Result<()> {
    close_firewall(places)?;
    // Windows makes rules that block a program when somebody clicks Cancel in its
    // question. They would win over the one below.
    for (_, program, _) in SHORTCUTS {
        let program = format!("program={}", places.programs.join(program).display());
        firewall(places, &["delete", "rule", "name=all", "dir=in", &program])?;
    }
    let sender = format!("program={}", places.programs.join("osa-send.exe").display());
    firewall(places, &["delete", "rule", "name=all", "dir=in", &sender])?;
    let rule = [
        "add",
        "rule",
        &format!("name={NAME}"),
        "dir=in",
        "action=allow",
        "protocol=UDP",
        &format!("localport={PORTS}"),
        "remoteip=LocalSubnet",
        "profile=any",
    ];
    if firewall(places, &rule)? {
        Ok(())
    } else {
        Err("the Windows firewall could not be opened".into())
    }
}

/// Removes everything but the settings of each user.
pub fn uninstall(places: &Places) -> Result<Outcome> {
    let folder = &places.programs;
    let list = installed(folder).unwrap_or_default();
    // First what others see, so that nobody finds something that is half gone.
    osa_asio::unregister(&places.registry)?;
    for (name, ..) in SHORTCUTS {
        let link = places.menu.join(format!("{name}.lnk"));
        remove_file(&link)?;
    }
    let _ = std::fs::remove_dir(&places.menu);
    // A rule that stays is no reason to keep everything else.
    let _ = close_firewall(places);

    let mut outcome = Outcome::default();
    let files = list.files.iter().map(String::as_str);
    for name in files.chain([LIST, RESULT]).filter(|name| is_plain(name)) {
        let path = folder.join(name);
        if remove_file(&path).is_ok() {
            continue;
        }
        // It is in use. Under another name, it cannot be mistaken for a file that is
        // installed again before Windows restarts.
        if let Some(old) = move_aside(&path)? {
            system::delete_at_restart(&old);
            // This program itself does not count.
            outcome.in_use |= name != SETUP;
            outcome.driver_in_use |= name == DRIVER;
        }
    }
    discard_leftovers(folder);
    if std::fs::remove_dir(folder).is_err() && folder.exists() {
        system::delete_at_restart(folder);
    }
    match places.registry.delete_subkey_all(UNINSTALL) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
        _ => Ok(outcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::tests::example;
    use std::fs::File;
    use std::sync::Mutex;
    use winreg::enums::HKEY_CURRENT_USER;

    static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn note(words: &[String]) -> Result<bool> {
        ASKED.lock().unwrap().push(words.join(" "));
        Ok(true)
    }

    fn refuse(words: &[String]) -> Result<bool> {
        Ok(words[2] != "add")
    }

    #[test]
    fn installing_updating_and_removing_leaves_nothing_behind() {
        let (folder, first) = example("first", "1.0.0");
        let (other, second) = example("second", "2.0.0");
        let scratch = format!("Software\\OsaSetupTest{}", std::process::id());
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (registry, _) = user.create_subkey(&scratch).unwrap();
        let mut places = Places {
            programs: folder.join("Programs"),
            menu: folder.join("Menu"),
            registry,
            netsh: note,
        };
        let programs = places.programs.clone();
        let text = |name: &str| std::fs::read_to_string(programs.join(name)).unwrap();
        assert_eq!(installed(&programs), None);

        let package = Package::open(&first).unwrap().unwrap();
        // A start menu that cannot be made.
        let file = folder.join("file");
        std::fs::write(&file, "").unwrap();
        let menu = std::mem::replace(&mut places.menu, file.clone());
        assert!(install(&package, &places).is_err());
        assert!(!programs.exists());
        places.menu.clone_from(&menu);
        places.netsh = refuse;
        assert!(install(&package, &places).unwrap().firewall_closed);
        // Somebody does not even let it run.
        places.netsh = |_| Err("not allowed".into());
        assert!(install(&package, &places).unwrap().firewall_closed);
        uninstall(&places).unwrap();
        assert!(!programs.exists());
        places.netsh = note;
        let outcome = install(&package, &places).unwrap();
        assert_eq!(outcome, Outcome::default());
        assert_eq!(installed(&programs).unwrap().version, "1.0.0");
        assert!(text("osa.exe").starts_with("osa.exe 1.0.0"));
        assert_eq!(text(SETUP), "the program itself");
        assert!(places.menu.join("OSA Controller.lnk").is_file());
        let key = places.registry.open_subkey(UNINSTALL).unwrap();
        let remove: String = key.get_value("UninstallString").unwrap();
        assert!(remove.ends_with("osa-setup.exe\" --uninstall"), "{remove}");
        let asked = std::mem::take(&mut *ASKED.lock().unwrap());
        let rule = asked.last().unwrap();
        assert!(rule.contains("localport=47800-47803 remoteip=LocalSubnet"));
        assert!(asked[0].ends_with("delete rule name=OpenStage Audio"));

        // If something fails, the old version stays as it was.
        let package = Package::open(&second).unwrap().unwrap();
        places.menu = file;
        assert!(install(&package, &places).is_err());
        places.menu = menu;
        assert_eq!(installed(&programs).unwrap().version, "1.0.0");
        assert!(text("osa_asio.dll").starts_with("osa_asio.dll 1.0.0"));

        // A DAW has the driver open, in the way that Windows opens programs.
        let daw = open_like_a_program(&programs.join(DRIVER));
        let outcome = install(&package, &places).unwrap();
        assert!(outcome.in_use && outcome.driver_in_use);
        assert!(text("osa_asio.dll").starts_with("osa_asio.dll 2.0.0"));
        drop(daw);
        let outcome = install(&package, &places).unwrap();
        assert_eq!(outcome, Outcome::default());
        // Six programs, this one, and the list.
        assert_eq!(std::fs::read_dir(&programs).unwrap().count(), 8);

        assert_eq!(uninstall(&places).unwrap(), Outcome::default());
        assert!(!programs.exists() && !places.menu.exists());
        assert!(places.registry.open_subkey(UNINSTALL).is_err());
        assert!(
            places
                .registry
                .open_subkey(r"SOFTWARE\ASIO\OpenStage Audio")
                .is_err()
        );
        // Nothing to remove is fine too.
        uninstall(&places).unwrap();
        user.delete_subkey_all(&scratch).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
    }

    /// It can be renamed, but not deleted or written.
    fn open_like_a_program(path: &Path) -> Loaded {
        // A running program is the only kind of file that Windows treats like this, so
        // this is one.
        std::fs::remove_file(path).unwrap();
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        std::fs::copy(windows.join("System32").join("ping.exe"), path).unwrap();
        let program = std::process::Command::new(path)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(File::create(path).is_err());
        Loaded(program)
    }

    struct Loaded(std::process::Child);

    impl Drop for Loaded {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
