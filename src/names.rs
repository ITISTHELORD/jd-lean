//! Background names for new copies and explicitly selected transfers.
//! No saved-library scan, no generic GET fallback and no account on a file host.
use crate::{
    accounts::{Access, Book},
    hosts,
    library::Res,
    transfer::{Job, Phase, Progress},
    transport as http,
};
use reqwest::{header, redirect};
use std::{
    collections::{HashSet, VecDeque},
    net::IpAddr,
    path::Path,
    sync::{atomic::Ordering::Relaxed, mpsc, Arc},
    time::Duration,
};
use url::Url;

pub fn video_name(s: &str) -> String {
    http::clean(
        &s.replace(['/', '\\'], " – ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}
pub(crate) fn filename(s: &str) -> bool {
    let Some((base, ext)) = s.rsplit_once('.') else {
        return false;
    };
    !base.is_empty()
        && (1..=16).contains(&ext.len())
        && ext.bytes().all(|c| c.is_ascii_alphanumeric())
        && !matches!(
            ext.to_ascii_lowercase().as_str(),
            "html" | "htm" | "php" | "aspx" | "asp" | "jsp" | "cgi" | "do"
        )
}
pub(crate) fn meaningful(u: &Url) -> Option<String> {
    for (key, value) in u.query_pairs() {
        let k = key.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "response-content-disposition" | "content-disposition"
        ) {
            if let Some(n) = http::disposition(&value) {
                return Some(http::clean(&n));
            }
        }
        if matches!(
            k.as_str(),
            "filename"
                | "file_name"
                | "download_filename"
                | "file"
                | "name"
                | "download"
                | "attachment"
                | "title"
        ) && filename(&value)
            && !value.contains("://")
        {
            return Some(http::clean(&value));
        }
    }
    let mut parts = u.path_segments()?.rev().filter(|v| !v.is_empty());
    let last = parts.next()?;
    let raw = if matches!(last, "download" | "raw") {
        parts.next().unwrap_or(last)
    } else {
        last
    };
    let n = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
    if filename(&n) {
        Some(http::clean(&n))
    } else {
        None
    }
}
pub fn initial(u: &Url) -> String {
    if let Some(id) = hosts::video(u) {
        return format!("YouTube – {id}");
    }
    if let Some(series) = crate::youtube_list::collection(u) {
        return series.initial_name();
    }
    meaningful(u).unwrap_or_else(|| http::guess(u))
}
pub fn transfer_name(j: &Job, u: &Url) -> String {
    if let Some(n) = meaningful(u) {
        return n;
    }
    if filename(&j.name) {
        return j.name.clone();
    }
    initial(u)
}
fn eligible(j: &Job) -> bool {
    !j.custom
        && !j.scan
        && j.done == 0
        && matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
        && !j.url.starts_with("https://jdlean.invalid/")
}
pub(crate) fn remote_ip(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_documentation()
                || x == 0
                || x >= 224
                || x == 100 && (64..=127).contains(&y)
                || x == 192 && y == 0 && z == 0
                || x == 198 && (18..=19).contains(&y))
        }
        IpAddr::V6(v) => {
            let k = v.segments();
            (k[0] & 0xe000) == 0x2000
                && k[0] != 0x2002
                && !(k[0] == 0x2001 && (k[1] <= 0x1ff || k[1] == 0xdb8))
        }
    }
}
fn target(u: &Url) -> bool {
    let host = u.host_str().unwrap_or("").trim_end_matches('.');
    matches!(u.scheme(), "http" | "https")
        && u.port().is_none()
        && !http::local(u)
        && u.username().is_empty()
        && u.password().is_none()
        && ![
            ".local",
            ".home",
            ".localhost",
            ".internal",
            ".invalid",
            ".onion",
            ".lan",
        ]
        .iter()
        .any(|d| host.ends_with(d))
        && !host.eq_ignore_ascii_case("localhost")
        && host.contains('.')
        && u.as_str().len() <= 8192
}
fn from_headers(headers: &header::HeaderMap, final_url: &Url) -> Res<String> {
    if let Some(n) = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(http::disposition)
    {
        let s = http::clean(&n);
        if s != "download.bin" {
            return Ok(s);
        }
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("html")
    {
        if let Some(n) = meaningful(final_url) {
            return Ok(n);
        }
    }
    Err("No filename in the headers. The name may appear on Resume.".into())
}
async fn head_only(u: &Url, ips: &[std::net::SocketAddr]) -> Res<reqwest::Response> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve_to_addrs(u.host_str().ok_or("Missing host.")?, ips)
        .redirect(redirect::Policy::none())
        .user_agent(concat!("JDLean/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "Cannot start name lookup.")?;
    client
        .head(u.clone())
        .send()
        .await
        .map_err(|_| "Could not check file headers. Use Find names to retry.".into())
}
async fn headers(mut u: Url, p: &Progress) -> Res<String> {
    // Resolve and validate every hop, then use those exact addresses for TLS/HTTP.
    for _ in 0..5 {
        if p.pause.load(Relaxed) {
            return Err("Stopped".into());
        }
        if !target(&u) {
            return Err("Skipped a local or nonstandard destination.".into());
        }
        let host = u.host_str().unwrap();
        let port = u.port_or_known_default().ok_or("Unknown port.")?;
        let ips: Vec<_> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| "File host unavailable.")?
            .collect();
        if ips.is_empty() || ips.iter().any(|a| !remote_ip(a.ip())) {
            return Err("Skipped a non-public server.".into());
        }
        let r = head_only(&u, &ips).await?;
        if matches!(r.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let next = r
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|l| u.join(l).ok())
                .ok_or("Missing destination.")?;
            if u.scheme() == "https" && next.scheme() != "https" {
                return Err("Skipped an insecure redirect.".into());
            }
            u = next;
            continue;
        }
        if !r.status().is_success() {
            return Err(format!(
                "File host returned HTTP {} for HEAD. No download started.",
                r.status().as_u16()
            ));
        }
        return from_headers(r.headers(), &u);
    }
    Err("Too many redirects for filename lookup.".into())
}
pub(crate) fn oembed(id: &str) -> Res<Option<String>> {
    if id.len() != 11
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err("Invalid video.".into());
    }
    let mut endpoint = Url::parse("https://www.youtube.com/oembed").unwrap();
    endpoint
        .query_pairs_mut()
        .append_pair("url", &format!("https://www.youtube.com/watch?v={id}"))
        .append_pair("format", "json");
    let r = http::get(endpoint.as_str(), None, None)?;
    if matches!(r.code, 400 | 401 | 403 | 404) {
        return Ok(None);
    }
    if r.code != 200 {
        return Err(format!(
            "YouTube title request returned HTTP {}. Try later.",
            r.code
        ));
    }
    if r.url.host_str() != Some("www.youtube.com") || r.url.path() != "/oembed" {
        return Err("YouTube redirected the metadata request.".into());
    }
    use std::io::Read;
    let v: serde_json::Value = serde_json::from_reader(r.take(65536))
        .map_err(|_| "YouTube returned unreadable title data.")?;
    Ok(v["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(video_name))
}
fn lookup(raw: &str, dir: &Path, p: &Progress) -> Res<String> {
    let u = http::parse(raw)?;
    let host = u.host_str().unwrap_or("");
    if let Some(id) = hosts::video(&u) {
        if let Some(title) = oembed(&id)? {
            return Ok(title);
        }
        if p.pause.load(Relaxed) {
            return Err("Stopped".into());
        }
        // Never send a copied URL, referrer, playlist parameter or query to the helper.
        let profile = Book::load(dir)?.active(3).cloned();
        let file = profile.as_ref().and_then(|p| {
            if let Access::Youtube(path) = &p.access {
                Some(path.as_str())
            } else {
                None
            }
        });
        return hosts::video_title(&id, p, file);
    }
    if crate::youtube_list::collection(&u).is_some() {
        return Err("Choose Expand in LinkGrabber to list this playlist.".into());
    }
    if crate::megacloud::is_share(host) {
        return crate::megacloud::public_name(&u);
    }
    if crate::expand::potential(&u) {
        return Err("Choose Expand in LinkGrabber to inspect this link.".into());
    }
    if let Some(result) = crate::hosts::bunkr_name(&u, p) {
        return result;
    }
    if let Some(result) = crate::filester::name(&u, p) {
        return result;
    }
    if let Some(result) = crate::pixeldrain::name(&u, p) {
        return result;
    }
    if !target(&u) {
        return Err("No automatic lookup for this destination.".into());
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Cannot start name lookup.")?;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), headers(u, p))
            .await
            .map_err(|_| "File header check timed out.")?
    })
}
struct Pending {
    job: String,
    original: String,
    stop: Arc<Progress>,
    reply: mpsc::Receiver<Res<String>>,
}
#[derive(Default)]
pub struct Lookups {
    todo: VecDeque<String>,
    queued: HashSet<String>,
    active: Option<Pending>,
}
impl Lookups {
    pub fn len(&self) -> usize {
        self.todo.len() + usize::from(self.active.is_some())
    }
    pub fn contains(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|p| p.job == id) || self.queued.contains(id)
    }
    pub fn push(&mut self, j: &Job, manual: bool) -> bool {
        if !eligible(j) || self.len() >= 500 || self.contains(&j.id) {
            return false;
        }
        let Ok(u) = http::parse(&j.url) else {
            return false;
        };
        if !manual
            && hosts::video(&u).is_none()
            && (meaningful(&u).is_some() || crate::youtube_list::collection(&u).is_some())
        {
            return false;
        }
        self.queued.insert(j.id.clone());
        self.todo.push_back(j.id.clone());
        true
    }
    pub fn cancel(&mut self) {
        self.todo.clear();
        self.queued.clear();
        if let Some(task) = &self.active {
            task.stop.pause.store(true, Relaxed)
        }
    }
    pub fn poll(&mut self, jobs: &mut [Job], dir: &Path) -> bool {
        let mut changed = false;
        if let Some(a) = self.active.take() {
            let current = jobs
                .iter_mut()
                .find(|j| j.id == a.job && j.name == a.original && eligible(j));
            if current.is_none() {
                a.stop.pause.store(true, Relaxed)
            }
            let result = match a.reply.try_recv() {
                Ok(v) => v,
                Err(mpsc::TryRecvError::Disconnected) => Err("Name lookup stopped.".into()),
                Err(mpsc::TryRecvError::Empty) => {
                    self.active = Some(a);
                    return false;
                }
            };
            if let Some(j) = current.filter(|_| !a.stop.pause.load(Relaxed)) {
                match result {
                    Ok(name) => {
                        if !name.is_empty() && name != "download.bin" {
                            j.name = http::clean(&name)
                        }
                        if j.status == Phase::Paused {
                            j.note.clear()
                        }
                    }
                    Err(e) => {
                        if j.status == Phase::Paused {
                            j.note = e
                        }
                    }
                }
            }
            changed = true;
        }
        while let Some(id) = self.todo.pop_front() {
            self.queued.remove(&id);
            let Some(j) = jobs.iter().find(|j| j.id == id && eligible(j)) else {
                changed = true;
                continue;
            };
            let url = j.url.clone();
            let folder = dir.to_owned();
            let (send, reply) = mpsc::channel();
            let stop = Arc::new(Progress::default());
            self.active = Some(Pending {
                job: id,
                original: j.name.clone(),
                stop: stop.clone(),
                reply,
            });
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(220));
                if !stop.pause.load(Relaxed) {
                    let r = std::panic::catch_unwind(|| lookup(&url, &folder, &stop))
                        .unwrap_or_else(|_| Err("Name lookup failed.".into()));
                    let _ = send.send(r);
                }
            });
            break;
        }
        changed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_labels() {
        for (u,n) in [
            ("https://example.test/Studio%20Pack.zip","Studio Pack.zip"),
            ("https://example.test/x?filename=My+Game.7z","My Game.7z"),
            ("https://example.test/file/song.flac/download","song.flac"),
            ("https://example.test/file?id=4&response-content-disposition=attachment%3B%20filename%3Ddemo.zip","demo.zip"),
            ("https://youtu.be/YE7VzlLtp-4?t=6","YouTube – YE7VzlLtp-4"),
            ("https://www.youtube.com/shorts/YE7VzlLtp-4","YouTube – YE7VzlLtp-4"),
        ]{assert_eq!(initial(&Url::parse(u).unwrap()),n)}
        assert_eq!(video_name("Part A / Part B"), "Part A – Part B");
    }
    #[test]
    fn header_names() {
        let mut h = header::HeaderMap::new();
        let u = Url::parse("https://example.test/download").unwrap();
        h.insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_static(
                "attachment; filename=\"fallback.zip\"; filename*=UTF-8''Caf%C3%A9%20set.zip",
            ),
        );
        assert_eq!(from_headers(&h, &u).unwrap(), "Café set.zip");
        h.clear();
        assert_eq!(
            from_headers(&h, &Url::parse("https://cdn.test/my%20track.opus").unwrap()).unwrap(),
            "my track.opus"
        );
        assert!(from_headers(&h, &u).is_err())
    }
    #[test]
    fn no_local_probes() {
        for ip in [
            "127.0.0.1",
            "0.0.0.0",
            "10.2.3.4",
            "192.168.0.10",
            "100.64.1.1",
            "169.254.169.254",
            "::1",
            "fc00::3",
            "::ffff:7f00:1",
            "2002:7f00::1",
        ] {
            assert!(!remote_ip(ip.parse().unwrap()))
        }
        for u in [
            "http://localhost/",
            "https://user:hi@a.test/",
            "https://jdlean.invalid/tor/1",
            "https://server.example:8000/",
            "http://host.internal",
        ] {
            assert!(!target(&Url::parse(u).unwrap()))
        }
    }

    #[test]
    fn results_cannot_start_downloads_or_overwrite_edits() {
        let folder = tempfile::tempdir().unwrap();
        let mut job = Job::make(
            "https://youtu.be/YE7VzlLtp-4",
            folder.path().to_str().unwrap(),
            "",
            "",
            "",
        )
        .unwrap();
        job.status = Phase::Paused;
        let mut lookups = Lookups::default();
        assert!(lookups.push(&job, false));
        assert!(!lookups.push(&job, true));
        assert_eq!(job.category(), 2);
        lookups.cancel();
        for mode in 0..4 {
            let mut j = job.clone();
            let (send, reply) = mpsc::channel();
            lookups.active = Some(Pending {
                job: j.id.clone(),
                original: j.name.clone(),
                reply,
                stop: Arc::new(Progress::default()),
            });
            if mode == 1 {
                j.custom = true;
                j.name = "My name".into()
            }
            if mode == 2 {
                j.status = Phase::Running
            }
            if mode == 3 {
                lookups.cancel()
            }
            let before = j.name.clone();
            send.send(Ok("New title".into())).unwrap();
            assert!(lookups.poll(std::slice::from_mut(&mut j), folder.path()));
            assert_eq!(
                j.name,
                if mode == 0 {
                    "New title"
                } else {
                    before.as_str()
                }
            );
            assert_eq!(
                j.status,
                if mode == 2 {
                    Phase::Running
                } else {
                    Phase::Paused
                }
            );
            assert!(lookups.len() == 0);
        }
        let mut normal = Job::make(
            "https://cdn.test/id?file=video.mp4",
            folder.path().to_str().unwrap(),
            "",
            "",
            "",
        )
        .unwrap();
        normal.status = Phase::Paused;
        assert!(!lookups.push(&normal, false));
        assert!(lookups.push(&normal, true));
        assert_eq!(
            transfer_name(&normal, &Url::parse("https://cdn.test/opaque").unwrap()),
            "video.mp4"
        );
    }
}
#[test]
fn local_header_fixture() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let url = Url::parse(&format!("http://fixture.test:{}/get?id=42", addr.port())).unwrap();
    assert!(!target(&url));
    let t = std::thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        let mut req = [0; 4096];
        let mut len = 0;
        while !req[..len].ends_with(b"\r\n\r\n") {
            let n = client.read(&mut req[len..]).unwrap();
            assert!(n > 0);
            len += n
        }
        let request = String::from_utf8_lossy(&req[..len]).to_ascii_lowercase();
        assert!(request.starts_with("head /get?id=42 "));
        assert!(!request.contains("cookie:") && !request.contains("authorization:"));
        write!(client,"HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"Fixture.zip\"\r\nContent-Length: 9999999\r\nConnection: close\r\n\r\n").unwrap();
    });
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let response = rt.block_on(head_only(&url, &[addr])).unwrap();
    assert_eq!(
        from_headers(response.headers(), &url).unwrap(),
        "Fixture.zip"
    );
    t.join().unwrap();
}
