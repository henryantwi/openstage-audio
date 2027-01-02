//! Runs the real program, next to a computer that lives in this test.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

use common::{Tool, free_port, stage};
use osa_control::SystemCode;
use osa_live::random_id;
use osa_protocol::Announcement;

fn code_in(text: &str) -> String {
    let is_code = |word: &&str| word.len() == 23 && word.matches('-').count() == 3;
    text.split_whitespace().find(is_code).unwrap().to_owned()
}

/// A computer that says it is there, and then answers nothing.
struct Hall(Arc<AtomicBool>, Option<JoinHandle<()>>);

impl Hall {
    fn new(code: &str, network: u16) -> Self {
        let key = SystemCode::parse(code).unwrap().key();
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_broadcast(true).unwrap();
        let SocketAddr::V4(address) = socket.local_addr().unwrap() else {
            unreachable!()
        };
        let announcement = Announcement {
            device_id: random_id(),
            key_tag: key.tag,
            run_id: 1,
            address,
            asking: false,
            leaving: false,
            sources: 1,
            sinks: 0,
            revision: 1,
            name: "Hall".into(),
        };
        let packet = announcement.encode(|content| key.sign(content)).unwrap();
        let quit = Arc::new(AtomicBool::new(false));
        let ended = Arc::clone(&quit);
        let thread = std::thread::spawn(move || {
            while !ended.load(Relaxed) {
                socket
                    .send_to(&packet, ("127.255.255.255", network))
                    .unwrap();
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        Self(quit, Some(thread))
    }
}

impl Drop for Hall {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
        self.1.take().unwrap().join().unwrap();
    }
}

#[test]
fn computers_are_paired_connected_and_disconnected() {
    let folder = std::env::temp_dir().join(format!("osa-tool-{:016x}", random_id()));
    let network = free_port();
    let tool = |name: &str| Tool {
        folder: folder.join(name),
        network,
    };
    let (stage_tool, desk) = (tool("stage"), tool("desk"));
    stage(&folder.join("stage"), network, |stage| {
        desk.fails(&["list"], "", "osa pair");
        // The first computer makes a code, and the second one types it in.
        let text = stage_tool.works(&["pair"], "n\n", &["without one yet: Stage", "Saved"]);
        let code = code_in(&text);
        stage_tool.works(&["code"], "", &[&code]);
        stage_tool.works(&["pair"], "", &["already has"]);
        let other = if code.starts_with('7') { "8" } else { "7" };
        let wrong = format!("{other}{}", &code[1..]);
        let typed = format!("y\n{wrong}\n{}\n", code.to_lowercase());
        let expected = [
            "with a system code: Stage",
            "typing mistake",
            "same code: Stage",
        ];
        desk.works(&["pair"], &typed, &expected);

        let expected = [
            "1. Stage/console: 2 channels",
            "1. Stage/speakers: not connected",
        ];
        desk.works(&["list"], "", &expected);
        desk.fails(
            &["connect", "stage", "studio"],
            "",
            "there is no \"studio\"",
        );
        desk.works(&["connect"], "9\n1\nstage\n", &["from 1 to 1", "It works"]);
        assert_eq!(stage.status().listeners.len(), 1);
        desk.works(&["list"], "", &["Stage/speakers: playing Stage/console"]);

        stage_tool.works(&["name", "Big Stage"], "", &[]);
        stage_tool.fails(&["name", "a/b"], "", "without /");
        stage_tool.works(&["lock"], "", &[]);
        std::thread::sleep(Duration::from_millis(1500));
        desk.fails(&["disconnect", "big stage"], "", "osa unlock");
        stage_tool.works(&["unlock"], "", &[]);
        std::thread::sleep(Duration::from_millis(1500));
        desk.works(
            &["disconnect", "big stage/speakers"],
            "",
            &["is disconnected"],
        );
        assert_eq!(stage.status().listeners.len(), 0);

        // The DAW on the second computer is closed.
        std::fs::write(folder.join("desk").join("status.txt"), "").unwrap();
        desk.works(&["name", "Desk"], "", &[]);
        let expected = ["Desk/inputs will play Big Stage/console when it is opened"];
        desk.works(&["connect", "big stage", "desk/inputs"], "", &expected);
        let expected = ["Desk/inputs: closed, and will play Big Stage/console"];
        desk.works(&["list"], "", &expected);
        // An address in the driver's settings wins, so nobody should think otherwise.
        let settings = folder.join("desk").join("settings.txt");
        std::fs::write(&settings, "from = 192.168.1.20").unwrap();
        desk.works(&["list"], "", &["closed, and set by an address"]);
        let disconnect = ["disconnect", "desk/inputs"];
        desk.fails(&disconnect, "", "an address in that computer's settings");
        // Its port counts too.
        let port = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let text = format!("port = {}", port.local_addr().unwrap().port());
        std::fs::write(&settings, text).unwrap();
        desk.fails(&disconnect, "", "another program uses its port");
        drop(port);
        desk.works(&disconnect, "", &["Desk/inputs is disconnected"]);

        // A firewall lets announcements through, but nothing that is sent to Hall.
        let hall = Hall::new(&code, network);
        let expected = "Hall was found, but does not answer";
        desk.works(&["list"], "", &[expected]);
        desk.works(&["check"], "", &["PROBLEM: Hall was found"]);
        drop(hall);

        // A new code cuts this computer off from the others.
        desk.works(
            &["pair", "--new"],
            "n\ny\n",
            &["audio between it", "If it is yours", "Saved"],
        );
        let expected = ["Big Stage was found too, but it has another system code"];
        desk.works(&["list"], "", &expected);
        let expected = ["Other computers found: none", "another system code"];
        desk.works(&["check"], "", &expected);
    });
    std::fs::remove_dir_all(folder).unwrap();
}
