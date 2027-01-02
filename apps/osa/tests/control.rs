//! Patches, names, locks and setups, as scripts would use them.

mod common;

use std::time::Duration;

use common::{Tool, free_port, stage};
use osa_control::SystemCode;
use osa_live::{random_id, save_code};
use serde_json::Value;

impl Tool {
    fn json(&self, arguments: &[&str]) -> Value {
        let (_, text) = self.run(&[arguments, &["--json"]].concat(), "");
        serde_json::from_str(&text).unwrap()
    }
}

#[test]
fn a_script_can_change_everything() {
    let folder = std::env::temp_dir().join(format!("osa-control-{:016x}", random_id()));
    let tool = Tool {
        folder: folder.join("desk"),
        network: free_port(),
    };
    stage(&folder.join("stage"), tool.network, |stage| {
        let code = SystemCode::from_bytes([7; 10]);
        save_code(&code).unwrap();
        // The test itself is the stage, so the other one gets its code like this.
        std::fs::create_dir_all(&tool.folder).unwrap();
        let file = "system-code.bin";
        std::fs::copy(folder.join("stage").join(file), tool.folder.join(file)).unwrap();
        std::thread::sleep(Duration::from_millis(1500));

        tool.fails(
            &["patch", "stage", "1=2"],
            "",
            "not connected to anything yet",
        );
        tool.works(&["connect", "stage", "stage"], "", &["It works"]);

        let answer = tool.json(&["patch", "stage", "1=2", "2=off"]);
        assert_eq!(answer["ok"], true, "{answer}");
        tool.works(
            &["label", "stage", "1", "Kick", "Bass DI"],
            "",
            &["new names"],
        );
        tool.works(
            &["patch", "stage"],
            "",
            &["1 plays 2 (Bass DI)", "2 plays off"],
        );
        tool.works(&["delay", "stage", "80"], "", &["waits 80 ms"]);
        tool.fails(&["delay", "stage", "3"], "", "20 to 500");

        let status = tool.json(&["status"]);
        let speakers = &status["system"]["destinations"][0];
        assert_eq!(speakers["patch"], serde_json::json!([2, 0]), "{status}");
        assert_eq!(speakers["source_name"], "Stage/console");
        let names = &status["system"]["sources"][0]["channel_names"];
        assert_eq!(names, &serde_json::json!(["Kick", "Bass DI"]));

        tool.works(&["setup", "save", "Sunday"], "", &["1 connections"]);
        tool.works(&["setup", "list"], "", &["Sunday"]);
        tool.works(&["patch", "stage", "straight"], "", &[]);
        tool.works(&["label", "stage", "1", ""], "", &["has no name now"]);

        tool.works(&["lock", "stage"], "", &["Stage is locked"]);
        std::thread::sleep(Duration::from_millis(1200));
        let answer = tool.json(&["patch", "stage", "1=2"]);
        assert_eq!(answer["ok"], false);
        let answer = tool.json(&["setup", "apply", "Sunday"]);
        assert_eq!(answer["ok"], false, "{answer}");
        tool.works(&["unlock", "stage"], "", &["not locked any more"]);
        std::thread::sleep(Duration::from_millis(1200));

        let answer = tool.json(&["setup", "apply", "Sunday"]);
        assert_eq!(answer["ok"], true, "{answer}");
        tool.works(&["setup", "apply", "Sunday"], "", &["like that already"]);
        tool.works(&["patch", "stage"], "", &["1 plays 2 (Bass DI)"]);
        tool.works(&["setup", "delete", "Sunday"], "", &[]);
        assert_eq!(stage.status().listeners.len(), 1);

        tool.works(
            &["name", "Hall", "stage"],
            "",
            &["Stage is now called Hall"],
        );
        tool.works(&["logs"], "", &["is locked"]);
        let (_, text) = tool.run(&["logs", "--problems", "--json"], "");
        let entry: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(
            (&entry["level"], &entry["event"]),
            (&"warning".into(), &"change".into())
        );
    });
    std::fs::remove_dir_all(folder).unwrap();
}
