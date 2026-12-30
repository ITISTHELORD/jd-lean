//! MEGA public shares and user-authorized Cloud Drive downloads. No writes to the remote drive.
use crate::{
    accounts::{Access, Profile},
    hosts::Seed,
    library::Res,
    transfer::{self, Finished, Job, Limit, Progress},
    transport,
};
use mega::{Client, NodeKind, Nodes};
use std::{
    future::Future,
    io::{self, Write},
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    task::{Context, Poll},
    time::Duration,
};
use url::Url;
fn block<T>(f: impl Future<Output = Res<T>>) -> Res<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "MEGA runtime unavailable.")?
        .block_on(f)
}
fn connection() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(concat!("JDLean/", env!("CARGO_PKG_VERSION")))
        .http1_only()
        .pool_max_idle_per_host(0)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
}
fn client() -> Res<Client> {
    let http = connection()
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| "MEGA HTTPS client unavailable.")?;
    Client::builder()
        .https(true)
        .max_retries(2)
        .min_retry_delay(Duration::from_millis(850))
        .timeout(Some(Duration::from_secs(45)))
        .build(http)
        .map_err(|_| "MEGA client unavailable.".into())
}
// Do not stringify the underlying errors. They can include request URLs and fields.
fn login_problem(e: mega::Error, has_code: bool) -> String {
    use mega::{Error as E, ErrorCode as C};
    match e {
        E::MegaError{code}=> {
            let help=match code{
                C::EMFAREQUIRED=>"Enter the current six-digit code from your authenticator.",
                C::EFAILED if has_code=>"The two-factor code was not accepted. Use a fresh code.",
                C::EFAILED=>"Sign-in was rejected. Check your details and two-factor settings.",
                C::ENOENT|C::EKEY|C::EACCESS=>"Sign-in rejected. Check the email and password on mega.nz. Avoid repeated guesses.",
                C::EINCOMPLETE=>"Finish account registration on mega.nz first.",
                C::ERATELIMIT|C::ETOOMANY|C::ETOOMANYCONNECTIONS=>"Too many attempts. Stop retrying and wait before trying again.",
                C::EAGAIN|C::ETEMPUNAVAIL|C::EINTERNAL=>"Temporary service error. Please try later.",
                C::EBLOCKED=>"Access is blocked. Check the account notice on mega.nz before retrying.",
                C::ESID=>"The saved session has expired. Sign in again to create a fresh session.",
                C::EAPPKEY=>"MEGA rejected this client. Changing your password will not fix this.",
                C::EEXPIRED=>"MEGA reports expired access. Check your sign-in on mega.nz.",
                _=>"MEGA declined this request. Check the account status on mega.nz."
            };
            format!("MEGA ({})  {help}",code as i32)
        }
        E::Transport{stage,reason,status}=>{
            let when=if stage=="connection setup"{"The password step was never reached."}else{"Avoid repeated attempts."};
            let cause=match status {
                0=>reason.to_owned(),
                401..=403=>format!("HTTP {status}. Access refused. Check for an account or verification prompt in the official MEGA app."),
                429=> "HTTP 429. Rate limit reached. Wait before retrying.".into(),
                500..=599=>format!("HTTP {status}. Temporary service error."),
                _=>format!("HTTP {status}. Request failed."),
            };
            format!("MEGA {stage} • {cause} {when}")
        }
        E::MaxRetriesReached|E::ReqwestError{..}|E::IoError{..}=>"MEGA connection or service failed. Use Public test before retrying. Your password was not verified.".into(),
        E::JsonError{..}|E::InvalidResponseType|E::InvalidResponseFormat|E::MissingResponseField{..}|E::UnknownUserLoginVersion{..}=>"JD Lean could not read MEGA’s login response. This may need a client update. Avoid repeat attempts.".into(),
        _=>"JD Lean could not establish a MEGA session. Check mega.nz first. No profile saved.".into()
    }
}
#[test]
fn login_errors_are_specific() {
    use mega::ErrorCode as C;
    for (code, part) in [
        (C::EMFAREQUIRED, "authenticator"),
        (C::EFAILED, "fresh code"),
        (C::ETOOMANY, "Stop retrying"),
        (C::ENOENT, "email"),
        (C::EAPPKEY, "client"),
    ] {
        assert!(login_problem(code.into(), true).contains(part));
    }
    assert!(login_problem(mega::Error::MaxRetriesReached, false).contains("Public test"));
}
#[test]
fn login_transport_is_sanitized() {
    for status in [0, 401, 402, 403, 429, 503] {
        let msg = login_problem(
            mega::Error::Transport {
                stage: "connection setup",
                reason: "timeout",
                status,
            },
            false,
        );
        assert!(msg.contains("never reached"));
        if status > 0 {
            assert!(msg.contains(&status.to_string()))
        }
    }
}
pub fn login(email: &str, password: &str, mfa: &str) -> Res<String> {
    if !email
        .split_once('@')
        .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
        || email.contains(char::is_whitespace)
    {
        return Err("Check your MEGA email address.".into());
    }
    if password.is_empty() {
        return Err("Enter your MEGA password.".into());
    }
    if !mfa.is_empty() && (mfa.len() != 6 || !mfa.bytes().all(|b| b.is_ascii_digit())) {
        return Err(
            "Use a six-digit authenticator code or leave it blank if two-factor sign-in is off."
                .into(),
        );
    }
    block(async {
        let mut c = client()?;
        c.login(email, password, (!mfa.is_empty()).then_some(mfa))
            .await
            .map_err(|e| login_problem(e, !mfa.is_empty()))?;
        match c.serialize_session().await {
            Ok(s) => Ok(s),
            Err(_) => {
                let _ = c.logout().await;
                Err("Cannot create MEGA session.".into())
            }
        }
    })
}
async fn connected(s: Option<&str>) -> Res<Client> {
    let mut c = client()?;
    if let Some(session) = s {
        c.resume_session(session)
            .await
            .map_err(|e| login_problem(e, false))?
    }
    Ok(c)
}
pub fn verify(s: &str) -> Res<()> {
    block(async {
        // A successful network resume has already validated the session with MEGA.
        // Optional profile metadata must not determine if sign-in worked.
        if connected(Some(s)).await?.has_user_session() {
            Ok(())
        } else {
            Err("MEGA could not confirm this saved session.".into())
        }
    })
}
pub fn public_probe() -> Res<()> {
    block(async {
        let mut r = connection()
            .timeout(Duration::from_secs(18))
            .build()
            .map_err(|_| "Cannot start MEGA client.")?
            .post("https://g.api.mega.co.nz/cs?id=1")
            .header("Content-Type", "application/json")
            .body(r#"[{"a":"gmf"}]"#)
            .send()
            .await
            .map_err(|_| "MEGA service unavailable.")?;
        if !r.status().is_success() {
            return Err(format!("MEGA HTTP {}", r.status().as_u16()));
        }
        let mut b = Vec::new();
        while let Some(c) = r.chunk().await.map_err(|_| "MEGA response interrupted.")? {
            if b.len() + c.len() > 512 * 1024 {
                return Err("Unexpected MEGA response size.".into());
            }
            b.extend_from_slice(&c)
        }
        let doc: serde_json::Value =
            serde_json::from_slice(&b).map_err(|_| "Invalid MEGA response.")?;
        if !doc[0]["bstrg"].is_number() {
            return Err("MEGA configuration unavailable.".into());
        }
        Ok(())
    })
}
pub fn logout(s: &str) -> Res<()> {
    block(async {
        connected(Some(s))
            .await?
            .logout()
            .await
            .map_err(|_| "MEGA logout failed. Local session retained.".into())
    })
}
fn code(s: &str, size: usize) -> bool {
    s.len() == size
        && s.bytes()
            .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'-' | b'_'))
}
fn file(n: &mega::Node) -> bool {
    matches!(n.kind(), NodeKind::File)
}
fn private_path(nodes: &Nodes, n: &mega::Node, root: &str) -> Option<String> {
    let mut at = n;
    let mut parts = Vec::new();
    for _ in 0..128 {
        let parent = at.parent()?;
        if parent == root {
            parts.reverse();
            return Some(if parts.is_empty() {
                "MEGA · Cloud Drive".to_owned()
            } else {
                format!("MEGA · {}", parts.join(" / "))
            });
        }
        at = nodes.get_node_by_handle(parent)?;
        parts.push(transport::clean(at.name()));
    }
    None
}
pub fn drive(id: &str, s: &str) -> Res<Vec<Seed>> {
    block(async {
        let c = connected(Some(s)).await?;
        let nodes = c
            .fetch_own_nodes()
            .await
            .map_err(|_| "Could not read the MEGA Cloud Drive tree.")?;
        let root = nodes
            .cloud_drive()
            .ok_or("Cloud Drive root unavailable.")?
            .handle();
        let mut list = vec![];
        for n in nodes.iter().filter(|n| file(n)) {
            if let Some(pkg) = private_path(&nodes, n, root) {
                list.push(Seed::new(
                    &format!("https://jdlean.invalid/mega/{id}/{}", n.handle()),
                    n.name(),
                    &pkg,
                ));
                if list.len() > 5000 {
                    return Err("Cloud Drive exceeds the 5,000-file import limit. Use a smaller shared folder.".into());
                }
            }
        }
        finish_list(list)
    })
}
fn finish_list(mut list: Vec<Seed>) -> Res<Vec<Seed>> {
    if list.is_empty() {
        return Err("No downloadable MEGA files in this selection.".into());
    }
    list.sort_by(|a, b| (&a.package, &a.name).cmp(&(&b.package, &b.name)));
    Ok(list)
}
pub fn is_share(host: &str) -> bool {
    matches!(
        host,
        "mega.nz" | "www.mega.nz" | "mega.co.nz" | "www.mega.co.nz"
    )
}
struct Share {
    link: String,
    folder: bool,
    pick: Option<(String, String)>,
}
fn share(u: &Url) -> Res<Share> {
    let err = "Use a complete MEGA file or folder link including its key.";
    if !is_share(u.host_str().unwrap_or("")) || u.scheme() != "https" || u.port().is_some() {
        return Err(err.into());
    }
    let frag = u.fragment().ok_or(err)?;
    let legacy = frag.starts_with('!') || frag.starts_with("F!");
    let mut chain = if legacy {
        frag.split('!').collect::<Vec<_>>()
    } else {
        u.path().trim_matches('/').split('/').collect::<Vec<_>>()
    };
    let (kind, id, key) = if legacy && chain.len() == 3 {
        (
            if chain[0] == "F" { "folder" } else { "file" },
            chain[1],
            chain[2],
        )
    } else if !legacy && chain.len() == 2 {
        (chain[0], chain[1], frag)
    } else {
        return Err(err.into());
    };
    chain = key.split('/').collect();
    let folder = kind == "folder";
    if !(folder || kind == "file") || !code(id, 8) || !code(chain[0], if folder { 22 } else { 43 })
    {
        return Err(err.into());
    }
    let pick = if chain.len() == 1 {
        None
    } else if folder
        && chain.len() == 3
        && matches!(chain[1], "file" | "folder")
        && code(chain[2], 8)
    {
        Some((chain[1].into(), chain[2].into()))
    } else {
        return Err(err.into());
    };
    Ok(Share {
        link: format!("https://mega.nz/{kind}/{id}#{}", chain[0]),
        folder,
        pick,
    })
}
pub(crate) fn recognised(u: &Url) -> bool {
    share(u).is_ok()
}
pub(crate) fn is_folder(u: &Url) -> bool {
    share(u).is_ok_and(|s| s.folder && s.pick.as_ref().is_none_or(|(kind, _)| kind == "folder"))
}
fn public_list(nodes: &Nodes, spec: &Share) -> Res<Vec<Seed>> {
    let root = if let Some((_, id)) = &spec.pick {
        nodes.get_node_by_handle(id)
    } else {
        nodes.roots().find(|n| !file(n))
    }
    .ok_or("MEGA folder unavailable.")?;
    let mut out = vec![];
    for n in nodes.iter().filter(|n| file(n)) {
        if private_path(nodes, n, root.handle()).is_none() {
            continue;
        }
        let group = n
            .parent()
            .and_then(|h| nodes.get_node_by_handle(h))
            .map(|d| d.name())
            .unwrap_or("MEGA folder");
        out.push(Seed::new(
            &format!("{}/file/{}", spec.link, n.handle()),
            n.name(),
            group,
        ));
        if out.len() > 5000 {
            return Err("Choose a MEGA folder with at most 5,000 files.".into());
        }
    }
    finish_list(out)
}
pub(crate) fn list_only(u: &Url, p: &Progress, profile: Option<&Profile>) -> Res<Vec<Seed>> {
    if !is_folder(u) {
        return Err("Select a MEGA folder.".into());
    }
    let spec = share(u)?;
    let session = profile.and_then(|v| match &v.access {
        Access::Mega(s) => Some(s.as_str()),
        _ => None,
    });
    block(async {
        crate::plugins::check(p)?;
        let c = connected(session).await?;
        let nodes = tokio::time::timeout(Duration::from_secs(30), c.fetch_public_nodes(&spec.link))
            .await
            .map_err(|_| "MEGA folder timed out.")?
            .map_err(|_| "MEGA could not open this folder. Check the key, permissions or quota.")?;
        crate::plugins::check(p)?;
        public_list(&nodes, &spec)
    })
}
pub fn public_name(u: &Url) -> Res<String> {
    let spec = share(u)?;
    if spec.folder {
        return Err("MEGA folder. Choose Expand to list its contents.".into());
    }
    block(async {
        let c = client()?;
        let nodes = tokio::time::timeout(Duration::from_secs(12), c.fetch_public_nodes(&spec.link))
            .await
            .map_err(|_| "MEGA name check timed out.")?
            .map_err(|_| "MEGA could not read public file metadata.")?;
        let name = nodes
            .roots()
            .next()
            .filter(|n| file(n))
            .map(|n| transport::clean(n.name()))
            .ok_or("MEGA file unavailable.")?;
        Ok(name)
    })
}
pub enum Output {
    File(Finished),
    Many(Vec<Seed>),
}
pub fn run(j: &Job, p: &Progress, limit: &Limit, profile: Option<&Profile>) -> Res<Output> {
    let u = transport::parse(&j.url)?;
    let session = profile.and_then(|p| {
        if let Access::Mega(s) = &p.access {
            Some(s.as_str())
        } else {
            None
        }
    });
    block(async {
        let c = connected(session).await?;
        let nodes;
        let handle;
        if u.host_str() == Some("jdlean.invalid") {
            let ids: Vec<_> = u.path().split('/').collect();
            if ids.len() != 4
                || ids[1] != "mega"
                || profile.is_none_or(|a| a.id != ids[2])
                || session.is_none()
                || !code(ids[3], 8)
            {
                return Err("Enable the original MEGA profile for this file.".into());
            }
            nodes = c
                .fetch_own_nodes()
                .await
                .map_err(|_| "Could not read MEGA Cloud Drive.")?;
            handle = ids[3].to_owned();
            let root = nodes.cloud_drive().ok_or("No Cloud Drive root.")?;
            let n = nodes
                .get_node_by_handle(&handle)
                .ok_or("Cloud file no longer available.")?;
            private_path(&nodes, n, root.handle()).ok_or("File is outside Cloud Drive.")?;
        } else {
            let spec = share(&u)?;
            nodes = c.fetch_public_nodes(&spec.link).await.map_err(|_| {
                "MEGA could not open this share. Check the key, permissions or quota."
            })?;
            if !spec.folder {
                handle = nodes
                    .roots()
                    .next()
                    .ok_or("Empty MEGA share.")?
                    .handle()
                    .into()
            } else if let Some((_, id)) = spec.pick.as_ref().filter(|(k, _)| k == "file") {
                handle = id.clone()
            } else {
                return public_list(&nodes, &spec).map(Output::Many);
            }
        }
        let n = nodes
            .get_node_by_handle(&handle)
            .filter(|n| file(n))
            .ok_or("MEGA file unavailable.")?;
        if n.condensed_mac().is_none() || n.aes_iv().is_none() {
            return Err("Missing MEGA integrity information.".into());
        }
        let name = if j.custom {
            j.name.clone()
        } else {
            transport::clean(n.name())
        };
        let size = n.size();
        p.size.store(size, Relaxed);
        p.done.store(0, Relaxed);
        if p.pause.load(Relaxed) {
            return Err("Paused".into());
        }
        let mut dest = transfer::cloud_output(j, size)?;
        let sink = Sink {
            dest: &mut dest,
            p,
            limit,
            size,
        };
        let result = c.download_node(n, sink).await;
        if p.pause.load(Relaxed) {
            return Err("Paused".into());
        }
        result.map_err(|_| {
            "MEGA transfer or integrity check failed. Check availability and quota."
        })?;
        dest.sync_all().map_err(|_| "Cannot flush MEGA file.")?;
        drop(dest);
        transfer::commit(j, &name, 1, size, p, None).map(Output::File)
    })
}
struct Sink<'a> {
    dest: &'a mut std::fs::File,
    p: &'a Progress,
    limit: &'a Limit,
    size: u64,
}
impl futures::io::AsyncWrite for Sink<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let bytes = buf.len().min(65536);
        if self.p.pause.load(Relaxed)
            || self.p.done.load(Relaxed).saturating_add(bytes as u64) > self.size
        {
            return Poll::Ready(Err(io::Error::other("Stopped")));
        }
        self.limit
            .wait(bytes, self.p, &AtomicBool::new(false))
            .map_err(io::Error::other)?;
        self.dest.write_all(&buf[..bytes])?;
        self.p.done.fetch_add(bytes as u64, Relaxed);
        Poll::Ready(Ok(bytes))
    }
    fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.dest.flush())
    }
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}
#[test]
fn share_formats() {
    for s in [
        "https://mega.nz/folder/Abcd1234#1234567890123456789012/file/12345678",
        "https://mega.nz/#F!Abcd1234!1234567890123456789012",
    ] {
        let u = transport::parse(s).unwrap();
        assert!(share(&u).unwrap().folder);
    }
    assert!(share(&transport::parse("https://mega.nz/file/Abcd1234").unwrap()).is_err());
    assert!(
        share(&transport::parse("https://mega.nz.evil.test/file/Abcd1234#missing").unwrap())
            .is_err()
    );
}
#[test]
fn login_errors_on_loopback_only() {
    use std::{io::Read, net::TcpListener};
    for (steps, expected) in [
        (vec![(503, "{}")], "HTTP 503"),
        (vec![(200, "-3"), (200, "[-26]")], "authenticator"),
        (vec![(200, r#"[{"v":1}]"#), (429, "{}")], "HTTP 429"),
        (
            vec![(200, r#"[{"v":1}]"#), (200, "[-9]")],
            "Sign-in rejected",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let fixture = std::thread::spawn(move || {
            for (status, body) in steps {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).unwrap();
                assert!(buf[..n].starts_with(b"POST /cs?"));
                write!(socket,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap()
            }
        });
        let result = block(async {
            let mut c = Client::builder()
                .origin(origin)
                .max_retries(2)
                .build(
                    reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .unwrap(),
                )
                .unwrap();
            c.login("only@example.test", "synthetic", None)
                .await
                .map_err(|e| login_problem(e, false))
        });
        fixture.join().unwrap();
        let message = result.unwrap_err();
        assert!(message.contains(expected), "{}", message);
        assert!(!message.contains("example.test"));
    }
}
// Generated test material only. Authentication, storage and resume are exercised
// together against a disposable three-request loopback server without a real profile.
#[test]
fn login_and_reopen_with_optional_metadata() {
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpListener,
    };
    let steps: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../qa/mega_fixture.json")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let fixture = std::thread::spawn(move || {
        for (i, step) in steps.into_iter().enumerate() {
            let end = std::time::Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < end =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    _ => panic!("Missing expected synthetic MEGA request"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut read = BufReader::new(&socket);
            let mut line = String::new();
            read.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /cs?"));
            assert_eq!(line.contains("&sid="), i == 2);
            let mut len = 0;
            loop {
                line.clear();
                assert!(read.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = size.trim().parse::<usize>().unwrap()
                }
            }
            assert!((1..=4096).contains(&len));
            let mut bytes = vec![0; len];
            read.read_exact(&mut bytes).unwrap();
            let sent: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(sent[0]["a"], if i == 0 { "us0" } else { "us" });
            assert_eq!(sent[0].get("user").is_some(), i < 2);
            assert_eq!(sent[0].get("uh").is_some(), i == 1);
            let body = step.to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap()
        }
    });
    let result = block(async {
        let make = || {
            Client::builder()
                .origin(origin.clone())
                .max_retries(1)
                .build(
                    reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .unwrap(),
                )
                .unwrap()
        };
        let mut c = make();
        c.login("user@example.test", "synthetic-only", None)
            .await
            .map_err(|e| login_problem(e, false))?;
        let session = c
            .serialize_session()
            .await
            .map_err(|_| "fixture serialization")?;
        let dir = std::env::temp_dir().join(format!(
            "jd63-synthetic-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        let mut book = crate::accounts::Book::default();
        book.add("Fictional", Access::Mega(session))?;
        let file = crate::accounts::path(&dir);
        crate::vault::save(&file, &book)?;
        drop(c);
        drop(book);
        let reopened = crate::accounts::Book::load(&dir)?;
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
        let Access::Mega(value) = &reopened.active(0).unwrap().access else {
            panic!()
        };
        let mut new_client = make();
        new_client
            .resume_session(value)
            .await
            .map_err(|e| login_problem(e, false))?;
        assert!(new_client.has_user_session());
        Ok(())
    });
    result.unwrap();
    fixture.join().unwrap();
}
#[test]
fn truncated_session_fails_before_network() {
    block(async {
        let mut c = client()?;
        for s in ["", "AQ", "AQID", "AmFiY2Q"] {
            assert!(matches!(
                c.resume_session(s).await,
                Err(mega::Error::InvalidSessionKind)
            ));
        }
        Ok(())
    })
    .unwrap()
}
