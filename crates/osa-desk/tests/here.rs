//! What can be done on a computer that runs nothing yet.

use std::time::Duration;

use osa_control::{Connection, Wanted};
use osa_desk::{Change, Director, Id, Setup};
use osa_live::settings::Speakers;
use osa_live::{Computer, load_connection, random_id, save_connection};
use osa_protocol::StreamRef;

#[test]
fn a_computer_without_running_programs_can_be_set_up() {
    let folder = std::env::temp_dir().join(format!("osa-here-{:016x}", random_id()));
    // SAFETY: this is the only test here, and no other thread runs yet.
    unsafe {
        std::env::set_var("OSA_FOLDER", &folder);
        // Nobody else is on this port, so it finds nobody.
        std::env::set_var("OSA_TEST_NETWORK", "47977");
    }
    let mut director = Director::open(1.0).unwrap();
    let settle = |director: &mut Director| {
        director.run(Duration::from_millis(1200), |_| false);
        director.view()
    };
    let view = settle(&mut director);
    assert!(!view.has_code);
    let [me] = view.computers.as_slice() else {
        panic!("{:?}", view.computers)
    };
    assert!(me.this_one && !me.locked);
    let device = me.device;
    let lock = |locked| Change::Lock { device, locked };
    let name = "Studio".to_owned();
    director.change(Change::Rename { device, name }).unwrap();
    director.change(lock(true)).unwrap();
    assert!(Computer::load().unwrap().locked);
    let me = &director.view().computers[0];
    assert_eq!((me.name.as_str(), me.locked), ("Studio", true));

    // The mix player played a DAW once, and is closed now.
    let daw = StreamRef {
        device_id: 5,
        stream_id: 1,
    };
    let connection = Connection {
        revision: 7,
        wanted: Some(Wanted {
            stream: daw,
            name: "Old".into(),
            address: None,
        }),
        patch: Vec::new(),
    };
    save_connection(1, &connection).unwrap();
    let view = settle(&mut director);
    let player = &view.destinations[0];
    assert_eq!(player.name, "Studio/speakers");
    assert!(player.closed && player.delay_can_be_changed);
    let destination = player.id;
    let wait = |delay_ms| Change::Delay {
        destination,
        delay_ms,
    };
    let problem = director.change(wait(300)).unwrap_err().to_string();
    assert!(problem.contains("locked"), "{problem}");
    director.change(lock(false)).unwrap();
    assert!(director.change(wait(5)).is_err());
    let said = director.change(wait(300)).unwrap();
    assert!(said.contains("when it is opened"), "{said}");
    assert_eq!(Speakers::load().unwrap().delay_ms, 300);
    assert_eq!(director.view().destinations[0].delay_ms, Some(300));

    // Somebody takes something back, but somebody else was faster.
    let connect = |source: Option<Id>, expected_revision| Change::Connect {
        destination,
        source,
        source_name: Some("Old/daw".into()),
        patch: Vec::new(),
        expected_revision,
    };
    let number = director.give(connect(None, None));
    director.run(Duration::from_secs(1), |director| !director.is_busy());
    let done = director.take_done();
    let done = done.iter().find(|done| done.number == number).unwrap();
    assert_eq!((done.revision, done.result.is_ok()), (Some(8), true));
    let old = Some(daw.into());
    let problem = director.change(connect(old, Some(7))).unwrap_err();
    assert!(problem.to_string().contains("not changed"), "{problem}");
    director.change(connect(old, done.revision)).unwrap();
    let now = load_connection(1).unwrap();
    assert_eq!((now.revision, now.wanted.unwrap().stream), (9, daw));

    // A setup says what is missing, and prepares the rest.
    let setup = Setup::capture("Sunday", &settle(&mut director)).unwrap();
    director.change(connect(None, None)).unwrap();
    director.change(wait(100)).unwrap();
    let plan = setup.plan(&settle(&mut director));
    assert_eq!(plan.problems.len(), 1, "{:?}", plan.problems);
    assert!(plan.problems[0].ends_with("is not running"));
    assert_eq!(plan.changes.len(), 2, "{:?}", plan.changes);
    drop(director);
    std::fs::remove_dir_all(folder).unwrap();
}
