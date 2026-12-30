//! Generated local HTTP replies. No calls to a real media site or user files.
use super::*;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;

fn video(url: &str, d: &Path, expected: Option<u64>) -> Job {
    let mut j = Job::make(url, d.to_str().unwrap(), "Test", "sample.mp4", "").unwrap();
    j.playback = Some(Box::new(crate::hosts::Playback {
        id: "0123456789A".into(),
        formats: vec!["18".into()],
        lengths: [expected, None],
        file: None,
    }));
    j
}
fn listen(stream: &TcpListener) -> (std::net::TcpStream, Vec<String>) {
    let now = Instant::now();
    loop {
        if let Ok((sock, _)) = stream.accept() {
            sock.set_nonblocking(false).unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let req = BufReader::new(&sock)
                .lines()
                .map_while(Result::ok)
                .take_while(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase())
                .collect();
            return (sock, req);
        }
        assert!(now.elapsed().as_secs() < 15, "Missing media request");
        thread::sleep(Duration::from_millis(8));
    }
}
fn local() -> (TcpListener, String) {
    let srv = TcpListener::bind("127.0.0.1:0").unwrap();
    srv.set_nonblocking(true).unwrap();
    let url = format!("http://{}/demo", srv.local_addr().unwrap());
    (srv, url)
}
fn network_fixture(changed: bool, header: bool) {
    let (listener, url) = local();
    let d = tempfile::tempdir().unwrap();
    let j = video(&url, d.path(), Some(28));
    let host = thread::spawn(move || {
        let (mut client, req) = listen(&listener);
        assert!(req.iter().all(|l| !l.starts_with("range:")));
        let field = if header { "Content-Length: 28\r\n" } else { "" };
        write!(client,"HTTP/1.1 200 OK\r\n{field}Content-Type: video/mp4\r\nETag: \"stable\"\r\nConnection: close\r\n\r\n").unwrap();
        client.write_all(b"\0\0\0\x18ftypisom").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        drop(client);
        let (mut client, req) = listen(&listener);
        assert!(req.iter().any(|line| line == "range: bytes=12-27"));
        assert!(req.iter().any(|line| line == "if-range: \"stable\""));
        let tag = if changed { "different" } else { "stable" };
        write!(client,"HTTP/1.1 206 Partial Content\r\nContent-Length: 16\r\nContent-Range: bytes 12-27/28\r\nETag: \"{tag}\"\r\nConnection: close\r\n\r\nabcdefghijklmnop").unwrap();
    });
    let p = Progress::default();
    let limit = Limit::new(0);
    if changed {
        let e = direct_stage(&j, &p, &limit, 1, false).unwrap_err();
        assert_eq!(e, "YouTube range recovery failed.");
        assert!(media_retry(&e));
        assert_eq!(fs::metadata(part(&j.scratch(), 0)).unwrap().len(), 12);
        assert!(!d.path().join("sample.mp4").exists());
    } else {
        let (name, count, n, hash) = stage(&j, &p, &limit, 5).unwrap();
        assert_eq!((n, count), (28, 1));
        assert_eq!(p.done.load(Relaxed), 28);
        let out = commit(&j, &name, count, n, &p, hash).unwrap();
        let data = fs::read(d.path().join(out.file)).unwrap();
        assert_eq!(data, b"\0\0\0\x18ftypisomabcdefghijklmnop");
        assert_eq!(
            out.hash,
            Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(!p.video_format.lock().unwrap().contains("helper"));
    }
    host.join().unwrap();
}
#[test]
fn same_entity_recovered_in_rust() {
    network_fixture(false, true)
}
#[test]
fn changing_entity_never_spliced() {
    network_fixture(true, true)
}
#[test]
fn metadata_catches_a_truncated_connection_without_length() {
    network_fixture(false, false)
}
#[test]
fn length_disagreement_never_commits() {
    let (server, url) = local();
    let d = tempfile::tempdir().unwrap();
    let j = video(&url, d.path(), Some(4000));
    let sender = thread::spawn(move || {
        let (mut client, _) = listen(&server);
        write!(client,"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 16\r\nConnection: close\r\n\r\n0000ftypisom1234").unwrap();
    });
    let e = direct_stage(&j, &Progress::default(), &Limit::new(0), 1, false).unwrap_err();
    sender.join().unwrap();
    assert_eq!(e, "YouTube track length changed.");
    assert!(!part(&j.scratch(), 0).exists());
    assert!(media_retry(&e));
}
#[test]
fn known_containers_only() {
    assert!(media_signature(b"0000ftypabcd"));
    assert!(media_signature(b"\x1a\x45\xdf\xa3abcdefgh"));
    assert!(!media_signature(b"<!doctype ht"));
}
