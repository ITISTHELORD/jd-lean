use crate::{
    library::Res,
    transfer::{Job, Progress},
    transport as http,
};
use scraper::{Html, Selector};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::atomic::Ordering::Relaxed,
    thread,
    time::{Duration, Instant},
};
use url::Url;
pub struct Seed {
    pub url: String,
    pub name: String,
    pub package: String,
    pub checksum: String,
}
impl Seed {
    pub(crate) fn new(u: &str, name: &str, pack: &str) -> Self {
        Self {
            url: u.into(),
            name: name.into(),
            package: pack.into(),
            checksum: String::new(),
        }
    }
}
fn at(h: &str, domain: &str) -> bool {
    h == domain || h.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
}
pub(crate) fn bunkr(h: &str) -> bool {
    [
        "bunkr.cat",
        "bunkrrr.org",
        "bunkr.ax",
        "bunkr.se",
        "bunkr.es",
        "bunkr.ps",
        "bunkr.cx",
        "bunkr.cr",
        "bunkr.si",
        "bunkr.site",
        "bunkr.ph",
        "bunkr.fi",
        "bunkr.pk",
        "bunkr.ws",
        "bunkr.black",
        "bunkr.ac",
        "bunkr.media",
        "bunkr.ru",
        "bunkrr.su",
        "bunkr.su",
        "bunkr.is",
        "bunkr.la",
        "bunkr.sk",
        "bunkr.red",
        "bunkr.ci",
        "bunkr.al",
        "bunkr.biz",
        "bunkrr.ru",
        "bunkr.to",
    ]
    .iter()
    .any(|d| at(h, d))
}
use crate::gofile::valid as valid_id;
fn video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
pub(crate) fn video(u: &Url) -> Option<String> {
    let h = u.host_str()?;
    if matches!(h, "youtu.be" | "www.youtu.be") {
        return u
            .path()
            .trim_matches('/')
            .split('/')
            .next()
            .filter(|s| video_id(s))
            .map(str::to_owned);
    }
    if !at(h, "youtube.com") && !at(h, "youtube-nocookie.com") {
        return None;
    }
    if matches!(u.path().trim_end_matches('/'), "/watch" | "/watch_popup") {
        if let Some((_, v)) = u.query_pairs().find(|(k, v)| k == "v" && video_id(v)) {
            return Some(v.to_string());
        }
    }
    let mut p = u.path_segments()?;
    if matches!(p.next()?, "shorts" | "live" | "embed" | "v" | "e") {
        return p
            .next()
            .filter(|s| video_id(s) && *s != "videoseries" && *s != "live_stream")
            .map(str::to_owned);
    }
    None
}
pub fn canonical(s: &str) -> Option<String> {
    canonical_url(s).map(String::from)
}
fn canonical_url(s: &str) -> Option<Url> {
    if let Some(s) = s.strip_prefix("youtubev2://") {
        let id = s.split('/').next()?;
        return video_id(id)
            .then(|| http::parse(&format!("https://www.youtube.com/watch?v={id}")).ok())?;
    }
    let u = http::validated(s).ok()?;
    if at(u.host_str()?, "gofile.io") && u.path() == "/" {
        let id = u
            .fragment()
            .and_then(|f| f.strip_prefix("file="))
            .filter(|s| valid_id(s))
            .map(str::to_owned)
            .or_else(|| {
                u.query_pairs()
                    .find(|(k, v)| k == "c" && valid_id(v))
                    .map(|(_, v)| v.into_owned())
            })?;
        return http::parse(&format!("https://gofile.io/d/{id}")).ok();
    }
    Some(http::normalize(u))
}
pub fn from_saved(s: &str) -> Option<String> {
    saved_url(s).map(String::from)
}
pub(crate) fn saved_url(s: &str) -> Option<Url> {
    let u = canonical_url(s)?;
    if http::local(&u) || u.host_str()?.ends_with(".invalid") {
        return None;
    }
    Some(u)
}
pub enum Plan {
    One(Job),
    Tracks(Job, String),
    Many(Vec<Seed>),
}
pub(crate) fn only(j: &Job, u: &str, name: &str) -> Res<Plan> {
    let mut k = j.clone();
    k.url = http::parse(u)?.into();
    if !name.is_empty() && !k.custom {
        k.name = http::clean(name);
        k.custom = true
    }
    Ok(Plan::One(k))
}
pub(crate) fn page(mut r: http::Response) -> Res<(Url, String)> {
    if r.code != 200 {
        return Err(format!("Plugin required · host returned HTTP {}", r.code));
    }
    let mut text = String::new();
    r.by_ref()
        .take(4_194_305)
        .read_to_string(&mut text)
        .map_err(|_| "Cannot read page response")?;
    if text.len() > 4_194_304 {
        return Err("Page too large. Try a smaller album.".into());
    }
    Ok((r.url, text))
}
pub(crate) fn bunkr_page(u: &Url) -> bool {
    let h = u.host_str().unwrap_or_default();
    if !bunkr(h) || !crate::plugins::safe(u) {
        return false;
    }
    let path = u.path().trim_matches('/');
    let Some((kind, slug)) = path.split_once('/') else {
        return false;
    };
    match kind {
        "a" | "d" | "v" | "i" | "f" => !slug.is_empty() && slug.len() <= 512 && !slug.contains('/'),
        "file" if h.starts_with("dl.") || h.starts_with("get.") => {
            !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}
fn bunkr_target(u: &Url) -> bool {
    let h = u.host_str().unwrap_or_default();
    let path = u.path().to_ascii_lowercase();
    crate::plugins::safe(u)
        && (bunkr(h) || at(h, "b-cdn.net") || at(h, "bunkr-cache.com"))
        && ![
            "/maintenance",
            "/preview/",
            "/previews/",
            "/thumbnails/",
            "/thumb/",
            "/thumbs/",
            "/placeholder",
        ]
        .iter()
        .any(|k| path.contains(k))
}
#[cfg(test)]
fn parse_album(base: &Url, body: &str, package: &str) -> Res<Vec<Seed>> {
    album_document(base, &Html::parse_document(body), package)
}
fn album_document(base: &Url, doc: &Html, package: &str) -> Res<Vec<Seed>> {
    if !bunkr_page(base) || !base.path().starts_with("/a/") {
        return Err("Expected a Bunkr album.".into());
    }
    if !crate::public_pages::accessible(doc) {
        return Err("Bunkr needs a browser check. Original album kept.".into());
    }
    let title = ["h1", "title"]
        .into_iter()
        .find_map(|s| {
            doc.select(&Selector::parse(s).unwrap())
                .next()
                .map(|t| t.text().collect::<String>().trim().to_owned())
                .filter(|t| !t.is_empty())
        })
        .unwrap_or_else(|| package.into());
    let mut seen = HashSet::new();
    let mut result = vec![];
    let mut push = |mut u: Url, text: &str| -> Res<()> {
        if !bunkr_page(&u)
            || !["/f/", "/i/", "/v/", "/d/"]
                .iter()
                .any(|v| u.path().starts_with(v))
        {
            return Ok(());
        }
        u.set_fragment(None);
        u.set_query(None);
        if !seen.insert(u.to_string()) {
            return Ok(());
        }
        let name = if crate::plugins::clean_part(text) && text.contains('.') {
            http::clean(text)
        } else {
            http::guess(&u)
        };
        result.push(Seed::new(u.as_str(), &name, &title));
        if result.len() > crate::plugins::MAX_FILES {
            return Err("Album exceeds 5,000 links".into());
        }
        Ok(())
    };
    // This is a literal JSON array in recent album pages. Never evaluate script code.
    for script in doc.select(&Selector::parse("script").unwrap()) {
        let text = script.text().collect::<String>();
        let Some((_, tail)) = text.split_once("window.albumFiles") else {
            continue;
        };
        let Some(data) = tail
            .trim_start()
            .strip_prefix('=')
            .map(str::trim_start)
            .filter(|s| s.starts_with('['))
        else {
            continue;
        };
        let bad = "Bunkr returned an incomplete album. Refresh the share.";
        let items = serde_json::Deserializer::from_str(data)
            .into_iter::<Vec<serde_json::Value>>()
            .next()
            .ok_or(bad)?
            .map_err(|_| bad)?;
        for item in items {
            let key = item["slug"]
                .as_str()
                .filter(|s| crate::plugins::slug(s))
                .ok_or(bad)?;
            push(
                base.join(&format!("/f/{key}")).map_err(|_| bad)?,
                item["name"].as_str().unwrap_or(""),
            )?;
        }
    }
    for node in doc.select(&Selector::parse("a[href], [data-file-url]").unwrap()) {
        let Some(raw) = node.attr("data-file-url").or_else(|| node.attr("href")) else {
            continue;
        };
        if let Ok(u) = base.join(raw) {
            let text = node
                .attr("data-name")
                .or_else(|| node.attr("title"))
                .or_else(|| node.attr("data-filename"))
                .unwrap_or("")
                .trim();
            push(u, text)?;
        }
    }
    if result.is_empty() {
        return Err("Bunkr did not expose public album entries. Check the original share.".into());
    }
    Ok(result)
}
fn listed_name(doc: &Html) -> Option<String> {
    for selector in [
        "a[download]",
        "[data-filename]",
        "h1",
        "meta[property='og:title']",
        "title",
    ] {
        for node in doc.select(&Selector::parse(selector).ok()?).take(4) {
            let text = node.text().collect::<String>();
            let value = node
                .attr("download")
                .or_else(|| node.attr("data-filename"))
                .or_else(|| node.attr("content"))
                .unwrap_or(&text)
                .trim();
            let clean = [" | Bunkr", " - Bunkr", " | BUNKR", " - BUNKR"]
                .iter()
                .find_map(|s| value.strip_suffix(s))
                .unwrap_or(value)
                .trim();
            if crate::plugins::clean_part(clean)
                && crate::names::filename(clean)
                && crate::types::category(clean) != 9
            {
                return Some(http::clean(clean));
            }
        }
    }
    None
}
pub(crate) fn bunkr_name(u: &Url, p: &Progress) -> Option<Res<String>> {
    if !bunkr_page(u)
        || !["/f/", "/i/", "/v/"]
            .iter()
            .any(|s| u.path().starts_with(s))
        || u.query().is_some()
    {
        return None;
    }
    Some((|| {
        let (_, body) = crate::plugins::html("Bunkr", u, p, |v| {
            bunkr_page(v) && v.path() == u.path() && v.query().is_none()
        })?;
        let doc = Html::parse_document(&body);
        if !crate::public_pages::accessible(&doc) {
            return Err("Bunkr needs a browser check.".into());
        }
        listed_name(&doc).ok_or("Bunkr did not list a filename.".into())
    })())
}
#[cfg(test)]
fn public_file(base: &Url, html: &str) -> Option<Url> {
    public_file_doc(base, &Html::parse_document(html))
}
fn public_file_doc(base: &Url, doc: &Html) -> Option<Url> {
    if !crate::public_pages::accessible(doc) {
        return None;
    }
    for (sel, key) in [
        (
            "a[download], a#download, a.download, a#download-btn, a.download-button",
            "href",
        ),
        ("[data-download-url]", "data-download-url"),
        ("[data-original-url]", "data-original-url"),
        ("a[aria-label='Download'][href]", "href"),
        ("a[href]", "href"),
        (
            "video[src], video source[src], audio[src], audio source[src]",
            "src",
        ),
        (
            "meta[property='og:video'],meta[property='og:video:url']",
            "content",
        ),
    ] {
        for link in doc.select(&Selector::parse(sel).ok()?) {
            let Some(value) = link.attr(key) else {
                continue;
            };
            let Ok(url) = base.join(value) else { continue };
            if url == *base || !bunkr_target(&url) {
                continue;
            }
            if key == "href" && link.attr("download").is_none() {
                let text = link.text().collect::<String>().trim().to_ascii_lowercase();
                let button = link
                    .attr("id")
                    .is_some_and(|s| matches!(s, "download" | "download-btn" | "downloadButton"))
                    || link
                        .attr("class")
                        .unwrap_or("")
                        .split_ascii_whitespace()
                        .any(|s| {
                            matches!(
                                s,
                                "download" | "download-btn" | "download-button" | "btn-download"
                            )
                        });
                if !button
                    && link.attr("aria-label") != Some("Download")
                    && !text.starts_with("download")
                    && text != "enlarge image"
                {
                    continue;
                }
            }
            if url.path().starts_with("/a/") {
                continue;
            }
            return Some(url);
        }
    }
    None
}
// yt-dlp writes its cookie jar on exit. Never give it the user's original path.
pub(crate) fn session_copy(path: &str) -> Res<tempfile::TempPath> {
    use std::io::Write;
    let data = crate::accounts::youtube_text(path)?;
    let mut tmp = tempfile::Builder::new()
        .prefix("jdlean-yt-")
        .suffix(".txt")
        .tempfile()
        .map_err(|_| "Cannot create temporary YouTube file.")?;
    tmp.write_all(data.as_bytes())
        .and_then(|_| tmp.flush())
        .map_err(|_| "Cannot prepare temporary YouTube file.")?;
    Ok(tmp.into_temp_path())
}
pub(crate) fn video_error(stderr: &str, signed: bool) -> String {
    let s = stderr.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
    let msg = if has(&["429", "too many requests", "rate limit"]) {
        "YouTube rate limit. Wait before retrying."
    } else if has(&[
        "cookies are no longer valid",
        "cookies have expired",
        "invalid cookies",
        "cookies have been rotated",
    ]) {
        "YouTube session expired. Choose a fresh file in Accounts > YouTube."
    } else if has(&[
        "members-only",
        "members only",
        "channel member",
        "join this channel",
        "membership level",
    ]) {
        if signed {
            "YouTube requires eligible membership. Check the profile and membership tier."
        } else {
            "Members only. Select a file in Accounts > YouTube, then retry."
        }
    } else if has(&["not a bot", "confirm you're human", "verification required"]) {
        "YouTube requests verification. Check access on YouTube and try later."
    } else if has(&[
        "private video",
        "sign in",
        "log in",
        "login required",
        "confirm your age",
    ]) {
        if signed {
            "YouTube denied access. Check the session and video permissions."
        } else {
            "Sign-in required. Choose a file in Accounts > YouTube and retry."
        }
    } else if has(&["http error 403", "403 forbidden", "http 403"]) {
        "YouTube declined the stream (403). Try a different quality or open it in Firefox."
    } else if has(&[
        "not available in your country",
        "video unavailable",
        "video is not available",
        "removed by",
    ]) {
        "YouTube video unavailable. Check access to this video."
    } else if has(&[
        "requested format is not available",
        "no video formats",
        "only images",
    ]) {
        "No compatible YouTube streams available. Check access or update the video helper."
    } else {
        "YouTube metadata unavailable. Check the connection and video access."
    };
    msg.into()
}
pub(crate) fn video_title(id: &str, p: &Progress, jar: Option<&str>) -> Res<String> {
    if !video_id(id) {
        return Err("Invalid video id".into());
    }
    let data = media_metadata(
        p,
        jar,
        &[
            "--no-playlist",
            "--skip-download",
            "--ignore-no-formats-error",
            "--print",
            "%(title)j",
            "--",
            &format!("https://www.youtube.com/watch?v={id}"),
        ],
        32768,
    )?;
    let title = serde_json::from_str::<String>(data.trim())
        .map_err(|_| "YouTube returned no usable title.")?;
    if title.trim().is_empty()
        || matches!(title.as_str(), "NA" | "[Private video]" | "[Deleted video]")
    {
        return Err("Title unavailable. Check Accounts > YouTube.".into());
    }
    Ok(crate::names::video_name(&title))
}
pub(crate) const NODE: &str = r"C:\Program Files\nodejs\node.exe";
pub(crate) fn video_command() -> Res<Command> {
    let helper = std::env::current_exe()
        .map_err(|_| "App path unavailable")?
        .with_file_name("media-tools")
        .join("yt-dlp.exe");
    let mut src = std::fs::File::open(&helper)
        .map_err(|_| "YouTube requires the media-tools folder next to JD Lean.exe.")?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = src
            .read(&mut buf)
            .map_err(|_| "Cannot verify video helper.")?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02X}")).collect();
    if hex != "4ECF269CF8D492DF9A1E5C8B52658A2B531BB18CB7739045229707FA3D8C76B6" {
        return Err("YouTube helper verification failed.".into());
    }
    let mut cmd = Command::new(helper);
    cmd.args([
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-cache-dir",
        "--no-remote-components",
        "--no-js-runtimes",
    ]);
    let node = NODE;
    if std::path::Path::new(node).is_file() {
        cmd.args(["--js-runtimes", &format!("node:{node}")]);
    }
    Ok(cmd)
}
pub(crate) static YT_ACCOUNT: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(crate) fn media_metadata(
    p: &Progress,
    jar: Option<&str>,
    args: &[&str],
    limit: u64,
) -> Res<String> {
    let _guard = jar.map(|_| YT_ACCOUNT.lock().unwrap_or_else(|e| e.into_inner()));
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    let mut cmd = video_command()?;
    let session = jar.map(session_copy).transpose()?;
    if let Some(path) = session.as_ref() {
        cmd.arg("--cookies").arg(path.as_os_str());
    }
    let mut child = cmd
        .args([
            "--simulate",
            "--no-progress",
            "--retries",
            "1",
            "--extractor-retries",
            "1",
            "--socket-timeout",
            "12",
        ])
        .args(args)
        .creation_flags(0x08000000)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Cannot launch video helper.")?;
    let mut err = child.stderr.take().unwrap();
    let jar_present = jar.is_some();
    let diagnostic = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.by_ref().take(32768).read_to_end(&mut b);
        let _ = std::io::copy(&mut err, &mut std::io::sink());
        video_error(&String::from_utf8_lossy(&b), jar_present)
    });
    let stream = child.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        let mut b = String::new();
        let _ = stream.take(limit + 1).read_to_string(&mut b);
        b
    });
    let start = Instant::now();
    let ok = loop {
        if p.pause.load(Relaxed) || start.elapsed().as_secs() > 55 {
            let _ = child.kill();
            let _ = child.wait();
            break false;
        }
        match child.try_wait() {
            Ok(Some(exit)) => break exit.success(),
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let data = reader.join().unwrap_or_default();
    let message = diagnostic
        .join()
        .unwrap_or_else(|_| "YouTube request failed.".into());
    if let Some(tmp) = session {
        tmp.close()
            .map_err(|_| "Could not remove temporary YouTube session file.")?;
    }
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    if data.len() as u64 > limit {
        return Err("Metadata exceeds the supported size.".into());
    }
    if !ok {
        if start.elapsed().as_secs() > 55 {
            return Err("YouTube request timed out.".into());
        }
        return Err(message);
    }
    Ok(data)
}
// Exists only on a resolved worker job. A media refusal can be retried
// once using the verified helper, with the original quality and identity.
#[derive(Clone)]
pub(crate) struct Playback {
    pub id: String,
    pub formats: Vec<String>,
    pub lengths: [Option<u64>; 2],
    pub file: Option<String>,
}
impl Playback {
    pub fn args(&self, track: usize) -> Res<(String, String)> {
        let fmt = self.formats.get(track).ok_or("Missing YouTube track.")?;
        if !video_id(&self.id)
            || fmt.is_empty()
            || fmt.len() > 32
            || !fmt
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err("YouTube returned an unsupported format. Try another quality.".into());
        }
        Ok((
            format!("{fmt}[protocol=https]"),
            format!("https://www.youtube.com/watch?v={}", self.id),
        ))
    }
}
struct Video {
    formats: Vec<String>,
    lengths: [Option<u64>; 2],
    signed: bool,
    format: String,
    url: String,
    audio: Option<String>,
    name: String,
}
fn stream_url(u: &str) -> Res<String> {
    let parsed = http::parse(u)?;
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !at(parsed.host_str().unwrap_or_default(), "googlevideo.com")
    {
        return Err("Unexpected YouTube stream host.".into());
    }
    Ok(parsed.into())
}
pub(crate) fn height_limit(q: u8) -> Option<u16> {
    match q {
        2 => Some(2160),
        3 => Some(1440),
        4 => Some(1080),
        5 => Some(720),
        6 => Some(480),
        7 => Some(360),
        _ => None,
    }
}
fn selection(q: u8) -> Res<String> {
    if q > 8 {
        return Err("Unsupported YouTube quality.".into());
    }
    if q == 8 {
        return Ok("ba[ext=m4a][protocol=https]".into());
    }
    let cap = height_limit(q)
        .map(|h| format!("[height<={h}]"))
        .unwrap_or_default();
    let both = format!("b[protocol=https]{cap}");
    let separate = format!("bv[ext=mp4][protocol=https]{cap}+ba[ext=m4a][protocol=https]");
    Ok(if q == 0 {
        format!("{both}/{separate}")
    } else {
        format!("{separate}/{both}")
    })
}
fn streams(data: &str, q: u8) -> Res<Video> {
    let mut lines = data.lines();
    let mut value = || -> Res<String> {
        let row = lines.next().ok_or("Incomplete YouTube metadata.")?;
        if matches!(row, "NA" | "null") {
            return Ok("NA".into());
        }
        serde_json::from_str::<String>(row).map_err(|_| "Unexpected YouTube metadata.".into())
    };
    let direct = value()?;
    let title = value()?;
    let ext = value()?;
    let video = value()?;
    let audio = value()?;
    let height = lines
        .next()
        .and_then(|s| s.trim_matches('"').parse::<u16>().ok())
        .filter(|h| *h > 0);
    let formats = lines
        .next()
        .and_then(|v| serde_json::from_str::<String>(v).ok())
        .map(|s| s.split('+').map(str::to_owned).collect())
        .unwrap_or_default();
    let exact = |field: Option<&str>| -> Res<Option<u64>> {
        match field {
            None | Some("NA" | "null" | "\"NA\"") => Ok(None),
            Some(v) => v
                .trim_matches('"')
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=i64::MAX as u64).contains(n))
                .map(Some)
                .ok_or_else(|| "Invalid YouTube track size.".into()),
        }
    };
    let direct_len = exact(lines.next())?;
    let video_len = exact(lines.next())?;
    let audio_len = exact(lines.next())?;
    if matches!(lines.next(), Some("true" | "\"true\"")) {
        return Err("Live streams are not supported. Wait for the recording.".into());
    }
    if title.trim().is_empty() || title == "NA" || lines.next().is_some() {
        return Err("Expected one YouTube title.".into());
    }
    let pair = video != "NA" || audio != "NA";
    if let Some(cap) = height_limit(q) {
        if height.is_none_or(|h| h > cap) {
            return Err("No stream within the requested height limit.".into());
        }
    }
    let (url, audio, ext) = if q == 8 {
        if pair || ext != "m4a" {
            return Err("Expected an audio-only M4A stream.".into());
        }
        (stream_url(&direct)?, None, "m4a")
    } else if pair {
        (stream_url(&video)?, Some(stream_url(&audio)?), "mp4")
    } else {
        if !matches!(ext.as_str(), "mp4" | "webm" | "3gp") {
            return Err("Unexpected YouTube stream type.".into());
        }
        (stream_url(&direct)?, None, ext.as_str())
    };
    let format = if q == 8 {
        "Audio only · M4A".into()
    } else {
        format!(
            "{} · {}{}",
            height
                .map(|h| format!("{h}p"))
                .unwrap_or_else(|| "Video".into()),
            ext.to_ascii_uppercase(),
            if pair { " · two tracks" } else { "" }
        )
    };
    Ok(Video {
        lengths: if pair {
            [video_len, audio_len]
        } else {
            [direct_len, None]
        },
        formats,
        signed: false,
        format,
        url,
        audio,
        name: http::clean(&format!("{}.{}", crate::names::video_name(&title), ext)),
    })
}
fn youtube(id: &str, p: &Progress, jar: Option<&str>, q: u8) -> Res<Video> {
    if !video_id(id) {
        return Err("Invalid video id".into());
    }
    let url = format!("https://www.youtube.com/watch?v={id}");
    let fmt = selection(q)?;
    let metadata = |file: Option<&str>| {
        media_metadata(
            p,
            file,
            &[
                "--no-playlist",
                "-f",
                &fmt,
                "--print",
                "%(url)j",
                "--print",
                "%(title)j",
                "--print",
                "%(ext)j",
                "--print",
                "%(requested_formats.0.url)j",
                "--print",
                "%(requested_formats.1.url)j",
                "--print",
                "%(height)j",
                "--print",
                "%(format_id)j",
                "--print",
                "%(filesize)j",
                "--print",
                "%(requested_formats.0.filesize)j",
                "--print",
                "%(requested_formats.1.filesize)j",
                "--print",
                "%(is_live)j",
                "--",
                &url,
            ],
            128000,
        )
    };
    // Only try a selected profile when YouTube says it needs one.
    let mut signed = false;
    let data = match metadata(None) {
        Err(e) if jar.is_some() && e.contains("Accounts > YouTube") && !p.pause.load(Relaxed) => {
            signed = true;
            metadata(jar)?
        }
        r => r?,
    };
    let mut info = streams(&data, q)?;
    info.signed = signed;
    Ok(info)
}
pub(crate) fn playlist_id(u: &Url) -> Option<String> {
    let host = u.host_str()?;
    let path = u.path().trim_end_matches('/');
    if !((at(host, "youtube.com") && path == "/playlist")
        || ((at(host, "youtube.com") || at(host, "youtube-nocookie.com"))
            && path == "/embed/videoseries"))
    {
        return None;
    }
    u.query_pairs()
        .find(|(k, v)| {
            k == "list"
                && (8..=96).contains(&v.len())
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        .map(|(_, v)| v.into_owned())
}
pub(crate) fn playlist(data: &str, more: bool) -> Res<Vec<Seed>> {
    let mut result = vec![];
    let mut seen = HashSet::new();
    let mut lines = data.lines();
    while let Some(line) = lines.next() {
        let text = |line: &str| {
            serde_json::from_str::<Option<String>>(line)
                .map(|s| s.unwrap_or_default())
                .map_err(|_| "Invalid playlist metadata. Keep the original link and retry.")
        };
        let id = text(line)?;
        let title = text(lines.next().ok_or("Incomplete playlist entry.")?)?;
        let group = text(lines.next().ok_or("Incomplete playlist title.")?)?;
        if !video_id(&id)
            || matches!(title.as_str(), "[Deleted video]" | "[Private video]")
            || !seen.insert(id.clone())
        {
            continue;
        }
        let group = if matches!(group.as_str(), "" | "NA") {
            "YouTube playlist"
        } else {
            &group
        };
        result.push(Seed::new(
            &format!("https://www.youtube.com/watch?v={id}"),
            &title,
            group,
        ));
    }
    if result.is_empty() && !more {
        return Err("No accessible playlist items.".into());
    }
    if data.lines().count() > 1500 {
        return Err("Use a playlist with at most 500 entries.".into());
    }
    Ok(result)
}
#[cfg(test)]
fn next_page(base: &Url, body: &str) -> Option<Url> {
    next_album_page(base, &Html::parse_document(body))
        .ok()
        .flatten()
}
fn next_album_page(base: &Url, doc: &Html) -> Res<Option<Url>> {
    let problem = "Bunkr returned inconsistent paging. Original album kept.";
    let mut found = None;
    let active = base
        .query_pairs()
        .find(|(k, _)| k == "page")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .unwrap_or(1);
    let links = Selector::parse(
        "a[rel~=next],link[rel~=next],a.next,a[aria-label='Next'],.pagination [data-next-page],.pagination a[href*='page='],nav[aria-label='Pagination'] a[href*='page=']",
    )
    .unwrap();
    let mut skipped = false;
    for a in doc.select(&links) {
        let explicit = a
            .attr("rel")
            .is_some_and(|s| s.split_ascii_whitespace().any(|r| r == "next"))
            || a.attr("aria-label") == Some("Next")
            || a.attr("data-next-page").is_some()
            || a.value().classes().any(|s| s == "next");
        if a.attr("disabled").is_some()
            || a.attr("aria-disabled") == Some("true")
            || a.value().classes().any(|s| s == "disabled")
        {
            continue;
        }
        let mut link = if let Some(href) = a.attr("href") {
            base.join(href).map_err(|_| problem)?
        } else if let Some(page) = a.attr("data-next-page") {
            let mut u = base.clone();
            u.set_query(None);
            u.query_pairs_mut().append_pair("page", page);
            u
        } else {
            continue;
        };
        if link.origin() != base.origin()
            || !crate::plugins::safe(&link)
            || link.path().trim_end_matches('/') != base.path().trim_end_matches('/')
            || crate::clipboard::address(link.as_str()).is_none()
        {
            return Err(problem.into());
        }
        {
            let mut pages = link
                .query_pairs()
                .filter_map(|(k, v)| (k == "page").then_some(v));
            let next = pages.next().and_then(|v| v.parse::<u32>().ok());
            if active == 0
                || active > 100_000
                || pages.next().is_some()
                || link.query_pairs().any(|(k, _)| k != "page")
            {
                return Err(problem.into());
            }
            let n = next.filter(|n| *n > 0).ok_or(problem)?;
            if n != active + 1 {
                if explicit {
                    return Err(problem.into());
                }
                skipped |= n > active;
                continue;
            }
        }
        link.set_fragment(None);
        if found.as_ref().is_some_and(|v| v != &link) {
            return Err(problem.into());
        }
        found = Some(link);
    }
    if skipped && found.is_none() {
        return Err(problem.into());
    }
    Ok(found)
}
fn bunkr_listing(u: &Url, p: &Progress) -> Res<(Url, String)> {
    crate::plugins::html("Bunkr", u, p, |v| {
        bunkr_page(v)
            && v.path().starts_with("/a/")
            && v.path().trim_end_matches('/') == u.path().trim_end_matches('/')
            && v.query() == u.query()
    })
}
fn album_pages(mut base: Url, mut body: String, package: &str, p: &Progress) -> Res<Vec<Seed>> {
    let mut visited = HashSet::new();
    let mut seen = HashSet::new();
    let mut out = vec![];
    let mut total = None;
    let key = base.path().trim_end_matches('/').to_owned();
    loop {
        if p.pause.load(Relaxed) {
            return Err("Paused".into());
        }
        if !bunkr(base.host_str().unwrap_or_default())
            || !base.path().starts_with("/a/")
            || base.path().trim_end_matches('/') != key
            || base.scheme() != "https"
        {
            return Err("Unexpected album destination.".into());
        }
        if !visited.insert(base.clone()) || visited.len() > 20 {
            return Err("Repeated album page or more than 20 pages.".into());
        }
        let doc = Html::parse_document(&body);
        for node in doc.select(&Selector::parse("[data-total-files],#totalFilesAmount").unwrap()) {
            let text = node.text().collect::<String>();
            let advertised = node
                .attr("data-total-files")
                .unwrap_or(&text)
                .trim()
                .replace(',', "")
                .parse::<usize>()
                .map_err(|_| "Invalid Bunkr album count.")?;
            if !matches!(advertised, 1..=crate::plugins::MAX_FILES)
                || total.is_some_and(|n| n != advertised)
            {
                return Err("Inconsistent or oversized Bunkr album. Original kept.".into());
            }
            total = Some(advertised)
        }
        let before = out.len();
        for item in album_document(&base, &doc, package)? {
            if seen.insert(item.url.clone()) {
                out.push(item)
            }
            if out.len() > 5000 {
                return Err("Album exceeds 5,000 links".into());
            }
        }
        if before == out.len() {
            return Err("Album repeated its previous entries. Original link kept.".into());
        }
        let Some(next) = next_album_page(&base, &doc)? else {
            if total.is_some_and(|n| n != out.len()) {
                return Err("Bunkr returned only part of the album. Original kept.".into());
            }
            break;
        };
        drop(doc);
        if visited.contains(&next) || visited.len() >= 20 {
            return Err("Repeated album page or more than 20 pages.".into());
        }
        (base, body) = bunkr_listing(&next, p)?;
    }
    Ok(out)
}
// Manual single-page scan. Collect same-origin links for review without loading any children.
fn discover_page(base: &Url, body: &str, package: &str) -> Res<Vec<Seed>> {
    if http::local(base) {
        return Err("Use a public page.".into());
    }
    let doc = Html::parse_document(body);
    let links = Selector::parse("a[href],video[src],audio[src],source[src],img[src]").unwrap();
    let mut seen = HashSet::new();
    let mut files = vec![];
    for node in doc.select(&links) {
        let Some(link) = node.attr("href").or_else(|| node.attr("src")) else {
            continue;
        };
        let Ok(mut url) = base.join(link) else {
            continue;
        };
        url.set_fragment(None);
        if url.origin() != base.origin() || url == *base || http::parse(url.as_str()).is_err() {
            continue;
        }
        let download = node.attr("download");
        let guess = http::guess(&url);
        if download.is_none()
            && (crate::types::category(&guess) == 9
                || matches!(
                    crate::types::ext(&guess).to_ascii_lowercase().as_str(),
                    "html" | "m3u8"
                ))
        {
            continue;
        }
        if seen.insert(url.clone()) {
            files.push(Seed::new(
                url.as_str(),
                download.filter(|v| !v.is_empty()).unwrap_or(&guess),
                package,
            ));
            if files.len() > 5000 {
                return Err("Page contains more than 5,000 files.".into());
            }
        }
    }
    if files.is_empty() {
        return Err("No same-site file links found. Try a direct link or a plugin.".into());
    }
    Ok(files)
}
// Public single-video pages. Never use a YouTube session on a different site.
struct PublicVideo {
    id: String,
    page: String,
    cdns: &'static [&'static str],
}
pub(crate) fn public_video_page(u: &Url) -> bool {
    public_video(u).is_some()
}
fn public_video(u: &Url) -> Option<PublicVideo> {
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return None;
    }
    let path = u.path().trim_matches('/');
    let host = u.host_str()?;
    match host {
        "vimeo.com" | "www.vimeo.com" | "player.vimeo.com" => {
            let id = if host == "player.vimeo.com" {
                path.strip_prefix("video/")?
            } else {
                path
            };
            if !(1..=15).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some(PublicVideo {
                id: id.into(),
                page: format!("https://vimeo.com/{id}"),
                cdns: &["vimeocdn.com", "vimeo.com", "akamaized.net"],
            })
        }
        "www.dailymotion.com" | "dailymotion.com" | "dai.ly" => {
            let value = if host == "dai.ly" {
                path
            } else {
                path.strip_prefix("video/")?
            };
            if value.contains('/') {
                return None;
            }
            let id = value.split('_').next()?;
            if !(3..=20).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            Some(PublicVideo {
                id: id.into(),
                page: format!("https://www.dailymotion.com/video/{id}"),
                cdns: &["dailymotion.com", "dmcdn.net"],
            })
        }
        _ => None,
    }
}
fn public_stream(page: &PublicVideo, data: &str) -> Res<(Url, String)> {
    let mut lines = data.lines();
    let mut read = || -> Res<String> {
        serde_json::from_str::<String>(lines.next().unwrap_or(""))
            .map_err(|_| "Incomplete public video details.".into())
    };
    let id = read()?;
    let title = read()?;
    let direct = http::parse(&read()?)?;
    if id != page.id
        || title.trim().is_empty()
        || title == "NA"
        || lines.next().is_some()
        || direct.scheme() != "https"
        || direct.port().is_some()
        || !page
            .cdns
            .iter()
            .any(|h| at(direct.host_str().unwrap_or(""), h))
    {
        return Err("Could not verify this video's public MP4 address.".into());
    }
    let name = crate::names::video_name(&title);
    Ok((
        direct,
        http::clean(&format!("{}.mp4", name.trim_end_matches(".mp4"))),
    ))
}
fn progressive_mp4(page: &PublicVideo, j: &Job, p: &Progress) -> Res<Plan> {
    let output = media_metadata(
        p,
        None,
        &[
            "--no-playlist",
            "-f",
            "b[ext=mp4][protocol=https]",
            "--print",
            "%(id)j",
            "--print",
            "%(title)j",
            "--print",
            "%(url)j",
            "--",
            &page.page,
        ],
        32768,
    )
    .map_err(|e| {
        if e == "Paused" || e.contains("media-tools") {
            e
        } else {
            "No public, single-file MP4 found. Check availability or add a direct file URL."
                .to_owned()
        }
    })?;
    let (direct, name) = public_stream(page, &output)?;
    only(j, direct.as_str(), &name)
}
#[test]
fn public_video_targets_only() {
    let page =
        public_video(&http::parse("https://player.vimeo.com/video/12345?context=test").unwrap())
            .unwrap();
    assert_eq!(page.page, "https://vimeo.com/12345");
    let sample = "\"12345\"\n\"Test / Demo\"\n\"https://vod.vimeocdn.com/file.mp4\"";
    assert!(public_stream(&page, sample).unwrap().1.ends_with(".mp4"));
    assert!(public_stream(
        &page,
        &sample.replace("vimeocdn.com", "vimeocdn.com.example.org")
    )
    .is_err());
    assert!(public_stream(&page, &sample.replace("12345", "12346")).is_err());
    assert!(public_stream(&page, &sample.replace("https://", "http://")).is_err());
    for link in [
        "https://dai.ly/xabc23",
        "https://www.dailymotion.com/video/xabc23_example",
    ] {
        assert_eq!(
            public_video(&http::parse(link).unwrap()).unwrap().page,
            "https://www.dailymotion.com/video/xabc23"
        );
    }
    for link in [
        "https://vimeo.com/12345/private",
        "https://dai.ly/xyz/other",
        "https://dailymotion.com.evil.test/video/abc",
        "https://vimeo.com/groups",
    ] {
        assert!(public_video(&http::parse(link).unwrap()).is_none())
    }
}
pub fn resolve(j: &Job, p: &Progress, token: &str, jar: Option<&str>) -> Res<Plan> {
    let u = http::parse(&j.url)?;
    let h = u.host_str().unwrap_or_default();
    if j.scan {
        if http::local(&u) {
            return Err("Scan a public page.".into());
        }
        let resp = http::get(u.as_str(), None, None)?;
        if resp.url.origin() != u.origin()
            || !resp
                .field("Content-Type")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("html")
        {
            return Err("Use the final address of a public HTML page.".into());
        }
        let (base, body) = page(resp)?;
        return discover_page(&base, &body, &j.package).map(Plan::Many);
    }
    if let Some(collection) = crate::youtube_list::collection(&u) {
        return collection.inspect(p, jar);
    }
    if let Some(id) = video(&u) {
        let v = youtube(&id, p, jar, j.yt_quality)?;
        *p.video_format.lock().unwrap() = v.format;
        let mut plan = only(j, &v.url, &v.name)?;
        if let Plan::One(job) = &mut plan {
            job.playback = Some(Box::new(Playback {
                id,
                formats: v.formats,
                lengths: v.lengths,
                file: if v.signed {
                    jar.map(str::to_owned)
                } else {
                    None
                },
            }));
        }
        return match (plan, v.audio) {
            (Plan::One(job), Some(audio)) => Ok(Plan::Tracks(job, audio)),
            (plan, _) => Ok(plan),
        };
    }
    if let Some(page) = public_video(&u) {
        return progressive_mp4(&page, j, p);
    }
    if matches!(h, "gofile.io" | "www.gofile.io") && u.path().starts_with("/d/") {
        return crate::gofile::resolve(j, &u, p, token);
    }
    if bunkr_page(&u) {
        if u.path().starts_with("/a/") {
            let (base, body) = bunkr_listing(&u, p)?;
            return Ok(Plan::Many(album_pages(base, body, &j.package, p)?));
        }
        let mut url = u.clone();
        let mut listed = String::new();
        let mut visited = HashSet::new();
        for _ in 0..4 {
            if !visited.insert(url.clone()) {
                return Err("Bunkr repeated a download page.".into());
            }
            if p.pause.load(Relaxed) {
                return Err("Paused".into());
            }
            let r = http::get(url.as_str(), None, None)?;
            if !bunkr_target(&r.url) {
                return Err(
                    "Bunkr returned an unexpected destination or a maintenance page.".into(),
                );
            }
            if r.code != 200 {
                return Err(crate::plugins::status("Bunkr", r.code));
            }
            let kind = r
                .field("Content-Type")
                .unwrap_or_default()
                .to_ascii_lowercase();
            if kind.starts_with("application/json") || kind.starts_with("text/javascript") {
                return Err("Bunkr requires an interactive page. No file was saved.".into());
            }
            if !kind.contains("html") && !kind.is_empty() && !kind.starts_with("text/") {
                return only(j, r.url.as_str(), &listed);
            }
            let (base, body) = page(r)?;
            let doc = Html::parse_document(&body);
            if listed.is_empty() {
                listed = listed_name(&doc).unwrap_or_default();
            }
            url = public_file_doc(&base, &doc).ok_or(
                "Bunkr · no public file link. Check the original page for availability or verification.",
            )?;
            if !bunkr_page(&url) || crate::types::category(url.path()) != 9 {
                return only(j, url.as_str(), &listed);
            }
        }
        return Err("Bunkr · too many intermediate pages.".into());
    }
    Ok(Plan::One(j.clone()))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn youtube_embed_routes_do_not_treat_the_playlist_sentinel_as_a_video() {
        for s in [
            "https://www.youtube.com/v/ABCDEFGHIJK",
            "https://www.youtube.com/e/ABCDEFGHIJK",
            "https://www.youtube.com/watch_popup?v=ABCDEFGHIJK",
        ] {
            let u = http::parse(s).unwrap();
            assert_eq!(video(&u).as_deref(), Some("ABCDEFGHIJK"));
        }
        for domain in ["www.youtube.com", "www.youtube-nocookie.com"] {
            let u = http::parse(&format!(
                "https://{domain}/embed/videoseries?list=PLabcdefghij"
            ))
            .unwrap();
            assert_eq!(video(&u), None);
            assert!(crate::expand::potential(&u));
            assert_eq!(playlist_id(&u).as_deref(), Some("PLabcdefghij"));
            assert!(crate::youtube_list::collection(&u).is_some());
        }
        assert!(
            video(&http::parse("https://www.youtube.com/embed/live_stream").unwrap()).is_none()
        );
        let lookalike = http::parse(
            "https://www.youtube.com.invalidsite.org/embed/videoseries?list=PLabcdefghij",
        )
        .unwrap();
        assert!(video(&lookalike).is_none() && playlist_id(&lookalike).is_none());
    }
    #[test]
    fn playlist_and_paging() {
        let rows="\"ABCDEFGHIJK\"\n\"One\"\n\"My list\"\n\"ABCDEFGHIJK\"\n\"One\"\n\"My list\"\n\"12345678901\"\n\"[Private video]\"\n\"My list\"";
        let list = playlist(rows, false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].package, "My list");
        assert!(playlist_id(
            &Url::parse("https://www.youtube.com/watch?v=ABCDEFGHIJK&list=PL123456789").unwrap()
        )
        .is_none());
        assert_eq!(
            playlist_id(&Url::parse("https://www.youtube.com/playlist?list=PL123456789").unwrap())
                .unwrap(),
            "PL123456789"
        );
        assert!(playlist(&format!("{rows}\n").repeat(170), false).is_err());
        let base = Url::parse("https://bunkr.cr/a/abc").unwrap();
        assert_eq!(
            next_page(&base, r#"<a rel="next" href="?page=2">More</a>"#)
                .unwrap()
                .query(),
            Some("page=2")
        );
        assert!(next_page(
            &base,
            r#"<link rel="next" href="https://other.example/a/abc?page=3">"#
        )
        .is_none());
    }
    #[test]
    fn html_discovery() {
        let base = Url::parse("https://downloads.example/dir/").unwrap();
        let body = r#"<a href="part.zip">download</a><a href='part.zip#again'></a><source src="../sound.flac"><a href='https://unrelated.example/file.zip'></a><a href='index.html'></a><a download="doc.pdf" href="/get?id=42"></a><a href="file:///C:/test.doc"></a>"#;
        let found = discover_page(&base, body, "Demo").unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(found[1].url, "https://downloads.example/sound.flac");
        assert_eq!(found[2].name, "doc.pdf");
        assert!(discover_page(&Url::parse("http://127.0.0.1/").unwrap(), body, "Demo").is_err())
    }
    #[test]
    fn preserved() {
        assert_eq!(
            from_saved("youtubev2://AbCdEfGhIjK/data").unwrap(),
            "https://www.youtube.com/watch?v=AbCdEfGhIjK"
        );
        assert_eq!(
            from_saved("https://gofile.io/?c=AAbB11#file=12345678-1000-4000-8000-123456789012")
                .unwrap(),
            "https://gofile.io/d/12345678-1000-4000-8000-123456789012"
        );
        assert!(from_saved("http://127.0.0.1/secret").is_none());
        assert!(from_saved("file:///C:/test").is_none());
    }
    #[test]
    fn bunkr_pages() {
        let base = Url::parse("https://bunkr.cr/a/example").unwrap();
        let v=parse_album(&base,r#"<title>Photos</title><a href="/f/foo">1</a><a href="/f/foo">dup</a><a href="https://invalid.example/f/2">ad</a><a href="/v/3">3</a>"#,"album").unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].package, "Photos");
        assert_eq!(public_file(&base,r#"<a download href="https://other.invalid/file"></a><video><source src="https://cdn.bunkr.cr/media.mp4"></video>"#).unwrap().path(),"/media.mp4");
        assert!(public_file(&base, "<html>please sign in</html>").is_none());
    }
    #[test]
    fn structured_albums_only_read_literal_links() {
        let base = Url::parse("https://bunkr.cx/a/group").unwrap();
        let body = r#"<title>Other</title><h1>Title</h1><script>window.albumFiles = [{"slug":"example1","name":"Notes.pdf"},{"slug":"example2","name":"clip.mp4","url":"https://bad.example/file"}]; console.log(0);</script><a href="/f/example2?ref=x">2</a><a href="/d/third" data-name="third.zip"></a>"#;
        let items = parse_album(&base, body, "Album").unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[1].url, "https://bunkr.cx/f/example2");
        assert_eq!(items[0].name, "Notes.pdf");
        assert_eq!(items[0].package, "Title");
        assert!(parse_album(
            &base,
            r#"<script>window.albumFiles=[{"slug":"../bad"}]</script>"#,
            ""
        )
        .is_err());
        assert!(parse_album(&base, r#"<script>window.albumFiles=code()</script>"#, "").is_err());
        assert!(public_file(&base,r#"<video src="/v/maintenance-kek-bunkr.webm"></video><a download href="/thumbs/1.jpg">Download</a>"#).is_none());
        let next = public_file(
            &base,
            r#"<video src="/thumb/1.jpg"></video><a href="/full/photo.jpg">Enlarge image</a>"#,
        )
        .unwrap();
        assert_eq!(next.path(), "/full/photo.jpg");
        assert!(bunkr_page(
            &Url::parse("https://get.bunkr.cr/file/12345").unwrap()
        ));
        assert!(!bunkr_page(
            &Url::parse("https://notbunkr.cr/f/test").unwrap()
        ));
    }
}
pub fn test_video() -> Res<String> {
    let title = crate::names::oembed("YE7VzlLtp-4")?.ok_or("Public title unavailable.")?;
    let v = youtube("YE7VzlLtp-4", &Progress::default(), None, 0)?;
    let name = format!("{} · {}", v.name, v.format);
    Ok(format!(
        "Title {title} · stream {} · no media requested",
        name
    ))
}

#[cfg(test)]
mod session_tests {
    use super::*;
    #[test]
    fn keeps_original() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("chosen.txt");
        let text="\u{feff}# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\ttest\tsynthetic\n";
        std::fs::write(&file, text).unwrap();
        let tmp = session_copy(file.to_str().unwrap()).unwrap();
        let path = tmp.to_path_buf();
        assert_ne!(path, file);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("# Netscape"));
        std::fs::write(&path, "helper changed this").unwrap();
        drop(tmp);
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        std::fs::write(
            &file,
            text.replace("youtube.com", "youtube.com.example.org"),
        )
        .unwrap();
        assert!(session_copy(file.to_str().unwrap()).is_err());
    }
    #[test]
    fn safe_errors() {
        assert!(
            video_error("join this channel to view members-only content", false)
                .contains("Accounts")
        );
        assert!(
            video_error("join this channel to view members-only content", true).contains("tier")
        );
        assert!(!video_error("https://example.test/secret?x=sample 429", true).contains("secret"));
        assert!(video_error("cookies are no longer valid", true).contains("expired"));
    }
}
#[test]
fn checks_both_stream_hosts() {
    let pair="NA\n\"Demo / Title\"\n\"mp4\"\n\"https://a.googlevideo.com/video\"\n\"https://b.googlevideo.com/audio\"\n";
    let v = streams(pair, 0).unwrap();
    assert_eq!(v.name, "Demo – Title.mp4");
    assert!(v.audio.is_some());
    assert!(streams(
        &pair.replace("b.googlevideo.com", "b.googlevideo.com.test"),
        0
    )
    .is_err());
    assert!(streams(&pair.replace("https://a.", "http://a."), 0).is_err());
    let single = "\"https://a.googlevideo.com/video\"\n\"Demo\"\n\"webm\"\n\"NA\"\nNA\n";
    assert!(streams(single, 0).unwrap().audio.is_none());
}

pub fn quality_sample() -> String {
    [0, 4, 8]
        .into_iter()
        .map(|q| {
            let result = match youtube("YE7VzlLtp-4", &Progress::default(), None, q) {
                Ok(v) => format!("{} · {}", v.name, v.format),
                Err(e) => e,
            };
            format!(
                "{} | {result}",
                match q {
                    0 => "Auto",
                    4 => "Up to 1080p",
                    _ => "Audio only",
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn actual_offline_helper_format_fields() {
    for (q, text, lengths, formats) in [
        (
            0,
            include_str!("../qa/yt-auto.txt"),
            [Some(1728), None],
            "18",
        ),
        (
            4,
            include_str!("../qa/yt-pair.txt"),
            [Some(4567), Some(625)],
            "137+140",
        ),
        (
            8,
            include_str!("../qa/yt-audio.txt"),
            [Some(625), None],
            "140",
        ),
    ] {
        assert!(
            streams(text, q).is_err(),
            "placeholder hosts must not be used"
        );
        let text = text.replace("example.invalid", "test.googlevideo.com");
        let data = streams(&text, q).unwrap();
        assert_eq!(data.lengths, lengths);
        assert_eq!(data.formats.join("+"), formats);
        assert!(streams(&text.replace("false", "true"), q).is_err());
    }
    let text = include_str!("../qa/yt-auto.txt").replace("example.invalid", "test.googlevideo.com");
    for bad in ["0", "-4", "18446744073709551615", "NA\nextra"] {
        assert!(streams(&text.replace("1728", bad), 0).is_err());
    }
}
#[test]
fn formats_and_limits() {
    assert!(selection(0).unwrap().starts_with("b["));
    assert!(selection(1).unwrap().starts_with("bv["));
    assert!(selection(9).is_err());
    let video = "\"https://a.googlevideo.com/1\"\n\"Sample\"\n\"mp4\"\nNA\nNA\n720\n";
    for (q, cap) in [
        (2, 2160),
        (3, 1440),
        (4, 1080),
        (5, 720),
        (6, 480),
        (7, 360),
    ] {
        assert_eq!(
            selection(q)
                .unwrap()
                .matches(&format!("height<={cap}"))
                .count(),
            2
        );
        assert_eq!(streams(video, q).is_ok(), cap >= 720);
    }
    assert!(streams(video, 8).is_err());
    let audio = video.replace("mp4", "m4a").replace("720", "NA");
    assert_eq!(streams(&audio, 8).unwrap().name, "Sample.m4a");
    assert!(streams(&audio, 4).is_err());
}

#[test]
fn retry_uses_original_format_and_only_a_watch_id() {
    let mut item = Playback {
        id: "YE7VzlLtp-4".into(),
        formats: vec!["399".into(), "140".into()],
        lengths: [Some(789), Some(123)],
        file: None,
    };
    assert_eq!(item.args(0).unwrap().0, "399[protocol=https]");
    assert_eq!(item.args(1).unwrap().0, "140[protocol=https]");
    assert!(item.args(2).is_err());
    for bad in [
        "",
        "399+other",
        "--config=test",
        "[other]",
        "https://example.test/",
    ] {
        item.formats[0] = bad.into();
        assert!(item.args(0).is_err());
    }
    item.id = "not-a-video-id".into();
    assert!(item.args(1).is_err());
    assert!(video_error("HTTP Error 403: Forbidden", false).contains("403"));
}
