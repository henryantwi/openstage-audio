//! What is kept on disk, when other programs, power cuts and clocks get in the way.

use std::fs::File;
use std::time::{Duration, SystemTime};

use chrono::{Days, Local};
use osa_live::report::running;
use osa_live::settings::Speakers;
use osa_live::{forget_stop, journal, random_id, stop_path};
use serde_json::Value;

fn write(event: &str) {
    journal::write(journal::Severity::Info, event, event, Value::Null);
}

#[test]
fn nothing_gets_lost_or_stuck() {
    let folder = std::env::temp_dir().join(format!("osa-files-{:x}", random_id()));
    // SAFETY: this is the only test here, and no other thread runs yet.
    unsafe { std::env::set_var("OSA_FOLDER", &folder) };
    let logs = folder.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let now = Local::now();
    let file = |day: chrono::DateTime<Local>| logs.join(format!("{}.jsonl", day.date_naive()));

    // The power failed in the middle of a line, and then the clock was a day ahead.
    write("first");
    let mut text = std::fs::read(file(now)).unwrap();
    text.extend(br#"{"time": "20"#);
    std::fs::write(file(now), text).unwrap();
    let tomorrow = now + Days::new(1);
    std::fs::copy(file(now), file(tomorrow)).unwrap();
    let mut follower = journal::Follower::new(now - Duration::from_secs(60));
    let mut events = || {
        let entries = follower.read().unwrap();
        entries.into_iter().map(|e| e.event).collect::<Vec<_>>()
    };
    assert_eq!(events(), ["first", "first"]);
    write("second");
    write("third");
    assert_eq!(events(), ["second", "third"]);
    assert!(events().is_empty());
    let far = now + Days::new(40);
    std::fs::copy(file(now), file(far)).unwrap();
    journal::open("test");
    assert!(file(now).exists() && file(far).exists());
    std::fs::remove_file(file(far)).unwrap();

    // A report from before the clock was set back belongs to nobody any more.
    let report = folder.join("running").join("test.json");
    std::fs::create_dir_all(report.parent().unwrap()).unwrap();
    std::fs::write(&report, "{}").unwrap();
    assert!(running("test").is_some());
    for wrong in [3600, -3600] {
        let time = SystemTime::now();
        let hour = Duration::from_secs(3600);
        let time = if wrong > 0 { time + hour } else { time - hour };
        let file = File::options().write(true).open(&report).unwrap();
        file.set_modified(time).unwrap();
        drop(file);
        assert!(running("test").is_none(), "{wrong}");
    }

    assert!(!forget_stop("test"));
    std::fs::write(stop_path("test").unwrap(), "").unwrap();
    assert!(forget_stop("test") && !forget_stop("test"));

    // Without a file, there are defaults. If it cannot be read, there are none.
    assert_eq!(Speakers::load().unwrap(), Speakers::default());
    std::fs::write(folder.join("speakers.txt"), [0xFF, 0xFE, 0x41]).unwrap();
    assert!(Speakers::load().is_err());
    std::fs::remove_dir_all(folder).unwrap();
}
