//! Runs the real program, loses some of its packets, and asks for them again.

use std::net::UdpSocket;
use std::process::Command;
use std::time::{Duration, Instant};

use osa_protocol::{MAX_PACKET_LEN, MediaPacket};
use osa_test_signal::tone;
use osa_transport::{Audio, Requester, StreamReceiver, prioritise_thread};
use socket2::SockRef;

#[test]
fn lost_packets_are_sent_again_but_only_to_the_receiver() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let timeout = Some(Duration::from_millis(500));
    socket.set_read_timeout(timeout).unwrap();
    // As large as the real receivers use, in case this thread has to wait.
    SockRef::from(&socket)
        .set_recv_buffer_size(4 << 20)
        .unwrap();
    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    stranger.set_read_timeout(timeout).unwrap();

    let settings = std::env::temp_dir().join(format!("osa-send-test-{}", std::process::id()));
    let mut program = Command::new(env!("CARGO_BIN_EXE_osa-send"))
        .arg(socket.local_addr().unwrap().to_string())
        .args(["--seconds", "3"])
        .env("LOCALAPPDATA", &settings)
        .spawn()
        .unwrap();

    prioritise_thread();
    let mut receiver = StreamReceiver::new();
    let mut requester = Requester::for_receiver();
    let (mut missing, mut wrong, mut lost) = (0, 0, 0);
    let mut check = |audio: Audio| {
        for (n, (&sample, &present)) in audio.samples.iter().zip(audio.present).enumerate() {
            let frame = audio.timestamp + n as u64 / 48;
            let right = tone(n % 48, frame % 480, 48_000) & !0xFF;
            missing += u64::from(!present);
            wrong += u64::from(present && sample != right);
        }
    };
    let epoch = Instant::now();
    let mut buffer = [0; MAX_PACKET_LEN];
    let mut started = false;
    loop {
        let Ok((length, sender)) = socket.recv_from(&mut buffer) else {
            if started {
                break; // the program has finished
            }
            assert!(epoch.elapsed().as_secs() < 30, "nothing was sent");
            continue;
        };
        started = true;
        let packet = &buffer[..length];
        let header = MediaPacket::parse(packet).unwrap().header;
        // Lose the first copy of 20 ms of audio, five times a second. Not near
        // the end, because nobody answers once the program has finished.
        let block = header.timestamp / 48;
        if !header.resent && block < 2500 && (100..120).contains(&(block % 200)) {
            lost += 1;
            continue;
        }
        let now = Instant::now();
        receiver.handle(packet, now, &mut check);
        requester.receive(packet, now.duration_since(epoch).as_secs_f64());
        requester.poll(now.duration_since(epoch).as_secs_f64(), |request| {
            socket.send_to(request, sender).unwrap();
            stranger.send_to(request, sender).unwrap();
        });
    }
    receiver.finish(&mut check);
    assert!(program.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(settings);

    let report = receiver.report();
    assert!(lost >= 1000, "{lost}");
    assert_eq!((missing, wrong, report.missing), (0, 0, 0), "{report:?}");
    assert_eq!(report.received, 18_000, "{report:?}");
    assert!(report.resent >= lost, "{report:?}");
    let answer = stranger.recv_from(&mut buffer);
    assert!(answer.is_err(), "whoever asks must not get the audio");
}
