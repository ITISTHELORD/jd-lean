use crate::{
    engine,
    library::Res,
    transport::{self as http, Response},
    vault,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, MoveFileW};
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub enum Phase {
    Ready,
    Running,
    Paused,
    Stopping,
    Complete,
    Problem,
    Plugin,
    Sent,
    Checking,
}
impl Phase {
    pub fn busy(&self) -> bool {
        matches!(self, Self::Running | Self::Stopping | Self::Checking)
    }
    pub fn name(&self) -> &'static str {
        use Phase::*;
        match self {
            Ready => "Queued",
            Running => "Downloading",
            Stopping => "Pausing",
            Paused => "Paused",
            Complete => "Finished",
            Problem => "Review",
            Plugin => "Use plugin",
            Sent => "Sent to JD",
            Checking => "Extracting",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub url: String,
    pub name: String,
    pub host: String,
    pub folder: String,
    pub package: String,
    pub status: Phase,
    pub priority: i32,
    pub added: i64,
    pub checksum: String,
    pub hash: String,
    pub done: u64,
    pub size: u64,
    pub note: String,
    pub custom: bool,
    #[serde(default)]
    pub scan: bool,
    #[serde(default)]
    pub yt_quality: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checked_single: bool,
    #[serde(skip)]
    pub archive_auth: Option<crate::accounts::Access>,
    #[serde(skip)]
    pub(crate) playback: Option<Box<crate::hosts::Playback>>,
}
impl Job {
    pub fn make(address: &str, folder: &str, group: &str, name: &str, hash: &str) -> Res<Self> {
        Self::new_job(address, folder, group, name, hash, false)
    }
    pub fn new_job(
        address: &str,
        folder: &str,
        group: &str,
        name: &str,
        hash: &str,
        collecting: bool,
    ) -> Res<Self> {
        let u = http::parse(address.trim())?;
        // A missing removable destination must not lose a clipboard event.
        if !engine::directory(folder) || (!collecting && !Path::new(folder).is_dir()) {
            return Err("Choose an existing drive folder.".into());
        }
        let hash = hash.trim().to_ascii_lowercase();
        if !hash.is_empty() && (hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err("Expected SHA-256 must contain 64 hexadecimal characters.".into());
        }
        let host = u.host_str().unwrap_or("").to_string();
        let custom = !name.trim().is_empty();
        let mut token = [0; 16];
        getrandom::fill(&mut token).map_err(|_| "Windows random source unavailable")?;
        Ok(Self {
            id: token.iter().map(|b| format!("{b:02x}")).collect(),
            name: if custom {
                http::clean(name)
            } else {
                crate::names::initial(&u)
            },
            url: u.into(),
            folder: folder.into(),
            package: if group.trim().is_empty() {
                host.clone()
            } else {
                group.trim().to_string()
            },
            status: Phase::Ready,
            priority: 0,
            added: chrono::Utc::now().timestamp_millis(),
            checksum: hash,
            hash: String::new(),
            size: 0,
            done: 0,
            note: String::new(),
            host,
            custom,
            scan: false,
            yt_quality: 0,
            checked_single: false,
            playback: None,
            archive_auth: None,
        })
    }
    pub fn youtube_item(&self) -> bool {
        !self.scan
            && self.host.contains("youtu")
            && http::parse(&self.url).is_ok_and(|u| {
                crate::hosts::video(&u).is_some() || crate::youtube_list::collection(&u).is_some()
            })
    }
    pub fn dash_item(&self) -> bool {
        !self.scan
            && (self.host == "v.redd.it"
                || self
                    .url
                    .split_once('?')
                    .map_or(self.url.as_str(), |v| v.0)
                    .as_bytes()
                    .last_chunk::<4>()
                    .is_some_and(|s| s.eq_ignore_ascii_case(b".mpd")))
            && http::parse(&self.url)
                .is_ok_and(|u| crate::dash::route(&u) && !crate::public::recognised(&u))
    }
    pub fn quality_item(&self) -> bool {
        self.youtube_item() || self.dash_item()
    }
    pub fn can_quality(&self) -> bool {
        self.quality_item()
            && (self.done == 0 || self.status == Phase::Problem)
            && matches!(self.status, Phase::Paused | Phase::Problem | Phase::Plugin)
    }
    pub fn category(&self) -> i32 {
        if self.status != Phase::Complete
            && ((self.host.contains("youtu")
                && http::parse(&self.url).is_ok_and(|u| crate::hosts::video(&u).is_some()))
                || self.dash_item())
        {
            if self.yt_quality == 8 {
                3
            } else {
                2
            }
        } else {
            crate::types::category(&self.name)
        }
    }
    pub fn scratch(&self) -> PathBuf {
        Path::new(&self.folder).join(format!(".jdlean-{}", self.id))
    }
}
#[derive(Default)]
pub struct Progress {
    pub pause: AtomicBool,
    pub done: AtomicU64,
    pub size: AtomicU64,
    pub verify: AtomicBool,
    pub attempt: AtomicU64,
    pub filename: Mutex<String>,
    pub video_format: Mutex<String>,
}
pub struct Limit {
    pub rate: AtomicU64,
    next: Mutex<Instant>,
}
impl Limit {
    pub fn new(kib: u64) -> Self {
        Self {
            rate: AtomicU64::new(kib),
            next: Mutex::new(Instant::now()),
        }
    }
    pub(crate) fn wait(&self, n: usize, p: &Progress, bad: &AtomicBool) -> Res<()> {
        let rate = self.rate.load(Relaxed);
        if rate == 0 {
            return Ok(());
        }
        let due = {
            let mut next = self.next.lock().unwrap();
            *next = (*next).max(Instant::now())
                + Duration::from_secs_f64(n as f64 / (rate as f64 * 1024.));
            *next
        };
        while Instant::now() < due && rate == self.rate.load(Relaxed) {
            if p.pause.load(Relaxed) || bad.load(Relaxed) {
                return Err("Paused".into());
            }
            thread::sleep(
                due.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(50)),
            )
        }
        Ok(())
    }
    pub fn change(&self, kib: u64) {
        self.rate.store(kib, Relaxed);
        *self.next.lock().unwrap() = Instant::now();
    }
}
#[derive(Serialize, Deserialize, PartialEq)]
struct Manifest {
    tag: String,
    size: u64,
    count: usize,
    url_hash: String,
}
#[derive(Debug)]
pub struct Finished {
    pub file: String,
    pub size: u64,
    pub hash: String,
}
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain([0]).collect()
}
pub fn room(p: &Path, n: u64) -> Res<()> {
    let mut free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide(p).as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || free < n.saturating_add(1024 * 1024 * 8) {
        return Err("Not enough free space in the selected folder.".into());
    }
    Ok(())
}
fn disk(e: std::io::Error) -> String {
    format!(
        "Disk error {}. Check the destination.",
        e.raw_os_error().unwrap_or(0)
    )
}
fn part(folder: &Path, i: usize) -> PathBuf {
    folder.join(format!("{i}.part"))
}
fn check(r: &Response) -> Res<()> {
    if !matches!(r.code, 200 | 206)
        && crate::pixeldrain::host(r.url.host_str().unwrap_or_default())
        && matches!(r.code, 401 | 403 | 404 | 410 | 429 | 509)
    {
        return Err(crate::pixeldrain::error(r.code));
    }
    match r.code {
        200 | 206 => {}
        401 | 403 | 407 => return Err(format!("Plugin required · HTTP {}", r.code)),
        408 | 429 | 500 | 502 | 503 | 504 => return Err(format!("Temporary HTTP {}", r.code)),
        _ => return Err(format!("HTTP {}", r.code)),
    }
    let kind = r
        .field("Content-Type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if kind.starts_with("text/html")
        || kind.starts_with("application/xhtml")
        || kind.contains("mpegurl")
        || kind.contains("dash+xml")
    {
        return Err("Plugin required · web page, login or media playlist".into());
    }
    if r.field("Content-Encoding")
        .is_some_and(|s| !s.eq_ignore_ascii_case("identity"))
    {
        return Err("Plugin required · encoded response".into());
    }
    Ok(())
}
fn etag(r: &Response) -> String {
    r.field("ETag")
        .filter(|s| {
            s.len() >= 2
                && s.starts_with('"')
                && s.ends_with('"')
                && s.len() <= 1024
                && !s[1..s.len() - 1].contains('"')
                && !s.contains(['\r', '\n'])
        })
        .unwrap_or_default()
}
fn ensure_file(p: &Path) -> Res<()> {
    if let Ok(meta) = p.symlink_metadata() {
        if !meta.is_file() || meta.is_symlink() {
            return Err("Invalid partial file".into());
        }
    }
    Ok(())
}
fn extent(size: u64, count: usize, index: usize) -> (u64, u64) {
    let span = size / (count as u64);
    (
        span * index as u64,
        if index == count - 1 {
            size
        } else {
            span * (index + 1) as u64
        },
    )
}
fn truncated(file: &Path) -> Res<File> {
    ensure_file(file)?;
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .share_mode(0)
        .open(file)
        .map_err(disk)
}
fn copy_into(
    r: &mut impl Read,
    f: &mut File,
    expected: Option<u64>,
    p: &Progress,
    limit: &Limit,
    bad: &AtomicBool,
    mut digest: Option<&mut Sha256>,
) -> Res<u64> {
    let mut buf = vec![0u8; 128 * 1024];
    let mut received = 0u64;
    let mut initial = Vec::new();
    loop {
        if p.pause.load(Relaxed) || bad.load(Relaxed) {
            return Err("Paused".into());
        }
        let rate = limit.rate.load(Relaxed);
        let step = if rate == 0 {
            buf.len()
        } else {
            ((rate.min(8192) * 128) as usize).clamp(512, buf.len())
        };
        let got = r
            .read(&mut buf[..step])
            .map_err(|_| "Network read interrupted".to_string())?;
        if got == 0 {
            break;
        }
        if expected.is_some_and(|n| received + got as u64 > n) {
            return Err("Invalid response length".into());
        }
        if initial.len() < 64 {
            initial.extend_from_slice(&buf[..got.min(64 - initial.len())]);
            let head = String::from_utf8_lossy(&initial)
                .trim_start_matches('\u{feff}')
                .trim_start()
                .to_ascii_lowercase();
            if head.starts_with("<!doctype html") || head.starts_with("<html") {
                return Err("Plugin required · HTML response".into());
            }
        }
        limit.wait(got, p, bad)?;
        f.write_all(&buf[..got]).map_err(disk)?;
        if let Some(h) = digest.as_deref_mut() {
            h.update(&buf[..got]);
        }
        received += got as u64;
        p.done.fetch_add(got as u64, Relaxed);
    }
    if expected.is_some_and(|n| received != n) {
        return Err("Network response ended early".into());
    }
    f.sync_data().map_err(disk)?;
    Ok(received)
}
fn range_segment(
    j: &Job,
    m: &Manifest,
    i: usize,
    p: &Progress,
    limit: &Limit,
    bad: &AtomicBool,
) -> Res<()> {
    let dir = j.scratch();
    let file = part(&dir, i);
    let (start, stop) = extent(m.size, m.count, i);
    ensure_file(&file)?;
    let n = file.metadata().map_or(0, |x| x.len());
    if n == stop - start {
        return Ok(());
    }
    if n > stop - start {
        return Err("Unexpected partial file size.".into());
    }
    let a = start + n;
    let mut r = http::file(j, Some((a, Some(stop - 1))), Some(&m.tag))?;
    check(&r)?;
    let key: String = Sha256::digest(format!("{}\n{}", j.url, r.url).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if key != m.url_hash
        || r.code != 206
        || etag(&r) != m.tag
        || r.field("Content-Range").and_then(|v| http::range_value(&v))
            != Some((a, stop - 1, m.size))
    {
        return Err("Server changed its range response. Retry or use JDownloader.".into());
    }
    let mut f = OpenOptions::new()
        .append(true)
        .create(true)
        .share_mode(0)
        .open(&file)
        .map_err(disk)?;
    if f.metadata().map_err(disk)?.len() != n {
        return Err("Partial file changed.".into());
    }
    copy_into(&mut r, &mut f, Some(stop - a), p, limit, bad, None)?;
    Ok(())
}
fn stage(
    j: &Job,
    p: &Progress,
    limit: &Limit,
    chunks: usize,
) -> Res<(String, usize, u64, Option<Sha256>)> {
    stage_bounded(j, p, limit, chunks, false)
}
fn stage_bounded(
    j: &Job,
    p: &Progress,
    limit: &Limit,
    chunks: usize,
    sample: bool,
) -> Res<(String, usize, u64, Option<Sha256>)> {
    // A newly resolved YouTube track has its own length. Never reuse a previous
    // track's counters or request parallel ranges on a short-lived media URL.
    let chunks = if let Some(playback) = &j.playback {
        let known = playback.lengths[usize::from(j.id == "audio")].unwrap_or(0);
        p.size.store(if sample { 0 } else { known }, Relaxed);
        p.done.store(0, Relaxed);
        1
    } else {
        chunks
    };
    let result = direct_stage(j, p, limit, chunks, sample).and_then(|row| {
        if j.playback.is_some() && !sample {
            let file = part(&j.scratch(), 0);
            let mut prefix = [0u8; 12];
            if row.1 != 1
                || row.2 < 12
                || File::open(file)
                    .and_then(|mut f| f.read_exact(&mut prefix))
                    .is_err()
                || !media_signature(&prefix)
            {
                return Err("YouTube returned an invalid media file.".into());
            }
        }
        Ok(row)
    });
    finish_stage(j, p, limit, sample, result)
}
type Staged = (String, usize, u64, Option<Sha256>);
fn finish_stage(
    j: &Job,
    p: &Progress,
    limit: &Limit,
    sample: bool,
    result: Res<Staged>,
) -> Res<Staged> {
    match result {
        Err(e) if j.playback.is_some() && media_retry(&e) && !p.pause.load(Relaxed) => {
            let expected = p.size.load(Relaxed);
            let (n, digest) = helper_stage(j, p, limit, sample, expected)?;
            Ok((j.name.clone(), 1, n, Some(digest)))
        }
        other => other,
    }
}
fn interrupted(e: &str) -> bool {
    matches!(
        e,
        "Network response ended early" | "Network read interrupted"
    )
}
fn media_signature(head: &[u8; 12]) -> bool {
    &head[4..8] == b"ftyp" || head[..4] == [0x1a, 0x45, 0xdf, 0xa3]
}
fn media_retry(e: &str) -> bool {
    interrupted(e)
        || matches!(
            e,
            "Plugin required · HTTP 403"
                | "HTTP 410"
                | "Unexpected partial response."
                | "YouTube track length changed."
                | "YouTube returned an invalid media file."
                | "YouTube range recovery failed."
                | "Network error 12002"
                | "Network error 12030"
                | "Network error 12031"
                | "Network error 12152"
        )
}
fn check_media_length(expected: u64, received: u64) -> Res<()> {
    if expected > 0 && expected != received {
        return Err(
            "YouTube transfer incomplete. Partial file withheld. Resume or choose another quality."
                .into(),
        );
    }
    Ok(())
}
fn direct_stage(
    j: &Job,
    p: &Progress,
    limit: &Limit,
    chunks: usize,
    sample: bool,
) -> Res<(String, usize, u64, Option<Sha256>)> {
    let dir = j.scratch();
    if !dir.exists() {
        fs::create_dir(&dir).map_err(disk)?
    }
    let meta = dir.symlink_metadata().map_err(disk)?;
    use std::os::windows::fs::MetadataExt;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err("Invalid work folder.".into());
    }
    let mf = dir.join("state.bin");
    let old: Option<Manifest> = vault::read(&mf).ok();
    let request_ranges =
        j.playback.is_none() && (old.as_ref().is_some_and(|m| !m.tag.is_empty()) || chunks > 1);
    let mut r = http::file(
        j,
        if request_ranges {
            Some((0, Some(0)))
        } else {
            None
        },
        None,
    )?;
    check(&r)?;
    if sample {
        let mut digest = Sha256::new();
        let n = copy_into(
            &mut r.take(10241),
            &mut truncated(&part(&dir, 0))?,
            None,
            p,
            limit,
            &AtomicBool::new(false),
            Some(&mut digest),
        )?;
        return Ok((j.name.clone(), 1, n, Some(digest)));
    }
    let mut name = if j.custom {
        j.name.clone()
    } else {
        r.field("Content-Disposition")
            .and_then(|v| http::disposition(&v))
            .map(|s| http::clean(&s))
            .unwrap_or_else(|| crate::names::transfer_name(j, &r.url))
    };
    if name == "download.bin" {
        name = j.name.clone()
    }
    *p.filename.lock().unwrap() = name.clone();
    let mut tag = etag(&r);
    let size = if r.code == 206 {
        let (a, b, len) = r
            .field("Content-Range")
            .and_then(|v| http::range_value(&v))
            .ok_or("Malformed content range")?;
        if a != 0 || b != 0 || !request_ranges {
            return Err("Unexpected partial response.".into());
        }
        Some(len)
    } else {
        r.field("Content-Length")
            .map(|v| v.parse::<u64>())
            .transpose()
            .map_err(|_| "Invalid content length")?
    };
    let size = if let Some(playback) = &j.playback {
        let known = playback.lengths[usize::from(j.id == "audio")];
        if matches!((size,known),(Some(header),Some(exact)) if header!=exact) {
            return Err("YouTube track length changed.".into());
        }
        size.or(known)
    } else {
        size
    };
    let total = size.unwrap_or(0);
    if total > i64::MAX as u64 {
        return Err("Unsupported file size.".into());
    }
    p.size.store(total, Relaxed);
    p.done.store(0, Relaxed);
    let split = r.code == 206 && !tag.is_empty() && total > 0;
    if !split && r.code == 206 {
        r = http::file(j, None, None)?;
        check(&r)?;
        if r.code != 200 || r.field("Content-Length").and_then(|v| v.parse().ok()) != size {
            return Err("Unexpected length for single connection".into());
        }
        tag = etag(&r);
    }
    let fingerprint: String = Sha256::digest(format!("{}\n{}", j.url, r.url).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut count = if split {
        chunks.clamp(1, 8).min((total / 1048576).max(1) as usize)
    } else {
        1
    };
    if let Some(old) = old
        .as_ref()
        .filter(|v| split && v.tag == tag && v.size == total && v.url_hash == fingerprint)
    {
        count = old.count.clamp(1, 8)
    }
    let m = Manifest {
        tag,
        size: total,
        count,
        url_hash: fingerprint,
    };
    let reuse = split && old.as_ref() == Some(&m);
    let mut already = 0;
    for i in 0..8 {
        let path = part(&dir, i);
        ensure_file(&path)?;
        if let Ok(meta) = path.metadata() {
            let (a, b) = extent(total, count, i.min(count - 1));
            if reuse && i < count && meta.len() <= b - a {
                already += meta.len()
            } else {
                fs::remove_file(path).map_err(disk)?
            }
        }
    }
    room(
        &dir,
        total
            .saturating_sub(already)
            .saturating_add(if count > 1 { total } else { 0 }),
    )?;
    p.done.store(already, Relaxed);
    vault::save(&mf, &m)?;
    let bad = AtomicBool::new(false);
    if split {
        drop(r);
        let outcome = thread::scope(|scope| {
            let mut list = Vec::new();
            let bad = &bad;
            let info = &m;
            for i in 0..count {
                list.push(scope.spawn(move || {
                    let result = range_segment(j, info, i, p, limit, bad);
                    if result.is_err() {
                        bad.store(true, Relaxed)
                    }
                    result
                }))
            }
            let mut outcome = Ok(());
            for handle in list {
                if let Err(msg) = handle
                    .join()
                    .unwrap_or_else(|_| Err("Worker stopped".into()))
                {
                    if msg != "Paused" || outcome.is_ok() {
                        outcome = Err(msg)
                    }
                }
            }
            outcome
        });
        outcome?;
        Ok((name, count, total, None))
    } else {
        let mut digest = Sha256::new();
        let result = copy_into(
            &mut r,
            &mut truncated(&part(&dir, 0))?,
            size,
            p,
            limit,
            &bad,
            Some(&mut digest),
        );
        // Repair a short one-connection download in place only under a strong
        // validator. range_segment verifies URL, tag and the exact byte span.
        if result.as_ref().is_err_and(|e| interrupted(e))
            && !m.tag.is_empty()
            && total > 0
            && p.done.load(Relaxed) > 0
            && p.done.load(Relaxed) < total
            && !p.pause.load(Relaxed)
        {
            drop(r);
            match range_segment(j, &m, 0, p, limit, &bad) {
                Ok(()) => return Ok((name, 1, total, None)),
                Err(e)
                    if j.playback.is_some()
                        && (e.starts_with("Server changed") || e == "HTTP 416") =>
                {
                    let _ = fs::remove_file(&mf);
                    return Err("YouTube range recovery failed.".into());
                }
                Err(e) if e.starts_with("Server changed") || e == "HTTP 416" => {
                    let _ = fs::remove_file(&mf);
                    return Err(
                        "Network source changed or declined resume. Retry from the start.".into(),
                    );
                }
                Err(e) => return Err(e),
            }
        }
        let n = result?;
        p.size.store(n, Relaxed);
        Ok((name, 1, n, Some(digest)))
    }
}
pub fn zone(path: &Path) -> Res<()> {
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier");
    fs::write(stream, b"[ZoneTransfer]\r\nZoneId=3\r\n").map_err(|_| {
        "Cannot apply Windows internet-zone marking. Choose an NTFS destination.".to_string()
    })
}
pub fn finish_path(staged: &Path, folder: &Path, name: &str) -> Res<String> {
    let f = Path::new(name);
    let stem = f.file_stem().and_then(|v| v.to_str()).unwrap_or("file");
    let ext = f
        .extension()
        .and_then(|v| v.to_str())
        .map(|x| format!(".{x}"))
        .unwrap_or_default();
    for n in 0..10000 {
        let part = if n == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let target = folder.join(&part);
        if unsafe { MoveFileW(wide(staged).as_ptr(), wide(&target).as_ptr()) } != 0 {
            return Ok(part);
        }
        let er = std::io::Error::last_os_error();
        if !matches!(er.raw_os_error(), Some(80 | 183)) {
            return Err(disk(er));
        }
    }
    Err("Too many files with the same name.".into())
}
pub(crate) fn cloud_output(j: &Job, size: u64) -> Res<File> {
    use std::os::windows::fs::MetadataExt;
    let dir = j.scratch();
    if !dir.exists() {
        fs::create_dir(&dir).map_err(disk)?
    }
    let meta = dir.symlink_metadata().map_err(disk)?;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err("Invalid MEGA work folder.".into());
    }
    room(&dir, size)?;
    truncated(&part(&dir, 0))
}
pub(crate) fn commit(
    j: &Job,
    name: &str,
    count: usize,
    total: u64,
    p: &Progress,
    streamed: Option<Sha256>,
) -> Res<Finished> {
    let dir = j.scratch();
    p.verify.store(true, Relaxed);
    let output = if count == 1 {
        part(&dir, 0)
    } else {
        dir.join("assembled.tmp")
    };
    let mut joined = if count > 1 {
        Some(truncated(&output)?)
    } else {
        None
    };
    // Fresh sequential files are hashed in one pass. Ranged and resumed files need a linear verification pass.
    let h = if let Some(h) = streamed {
        if fs::metadata(&output).map_err(disk)?.len() != total {
            return Err("File length verification failed".into());
        }
        h
    } else {
        let mut h = Sha256::new();
        let mut b = vec![0u8; 512 * 1024];
        let mut seen = 0;
        for i in 0..count {
            let mut f = File::open(part(&dir, i)).map_err(disk)?;
            loop {
                if p.pause.load(Relaxed) {
                    return Err("Paused".into());
                }
                let n = f.read(&mut b).map_err(disk)?;
                if n == 0 {
                    break;
                }
                h.update(&b[..n]);
                seen += n as u64;
                if let Some(out) = &mut joined {
                    out.write_all(&b[..n]).map_err(disk)?
                }
            }
        }
        if let Some(f) = joined {
            f.sync_all().map_err(disk)?
        }
        if seen != total {
            return Err("File length verification failed".into());
        }
        h
    };
    let hash: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !j.checksum.is_empty() && hash != j.checksum {
        let _ = fs::remove_file(dir.join("state.bin"));
        return Err("SHA-256 mismatch. File withheld.".into());
    }
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    zone(&output)?;
    let file = finish_path(&output, Path::new(&j.folder), name)?;
    if count > 1 {
        for i in 0..count {
            let _ = fs::remove_file(part(&dir, i));
        }
    }
    let _ = fs::remove_file(dir.join("state.bin"));
    let _ = fs::remove_dir(dir);
    Ok(Finished {
        file,
        size: total,
        hash,
    })
}
pub fn run(
    j: &Job,
    p: Arc<Progress>,
    limit: Arc<Limit>,
    chunks: usize,
    retries: usize,
) -> Res<Finished> {
    for n in 0..=retries {
        if p.pause.load(Relaxed) {
            return Err("Paused".into());
        }
        p.attempt.store(n as u64, Relaxed);
        match stage(j, &p, &limit, chunks) {
            Ok((name, count, len, digest)) => return commit(j, &name, count, len, &p, digest),
            Err(e)
                if n < retries && (e.starts_with("Network") || e.starts_with("Temporary HTTP")) =>
            {
                for _ in 0..(if e.contains("429") {
                    600
                } else {
                    20 << n.min(4)
                }) {
                    if p.pause.load(Relaxed) {
                        return Err("Paused".into());
                    }
                    thread::sleep(Duration::from_millis(50))
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err("Retry limit reached.".into())
}

#[cfg(test)]
#[path = "media_trial.rs"]
mod media_trial;

#[path = "hls_transfer.rs"]
pub(crate) mod hls_transfer;
const MUX: &str = r"C:\ffmpeg\bin\ffmpeg.exe";
pub(crate) fn verified_mux() -> Res<File> {
    let mut f =
        File::open(MUX).map_err(|_| "Separate tracks need the local FFmpeg installation.")?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(disk)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02X}")).collect();
    if hex != "E99C7EE1F570E74043E9E9307EBB14B23D9557065BDA1AA1663CC12DBDA1151F" {
        return Err("Local FFmpeg changed. Verify its version before combining tracks.".into());
    }
    Ok(f)
}
fn join_tracks(video: &Path, audio: &Path, out: &Path, p: &Progress) -> Res<u64> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    let mut cmd = Command::new(MUX);
    cmd.args(["-nostdin", "-loglevel", "error", "-n"]);
    for input in [video, audio] {
        cmd.args([
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-enable_drefs",
            "0",
            "-use_absolute_path",
            "0",
            "-i",
        ])
        .arg(input);
    }
    let mut child = cmd
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c",
            "copy",
            "-map_metadata",
            "-1",
            "-f",
            "mp4",
        ])
        .arg(out)
        .env_remove("FFREPORT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "Cannot start local FFmpeg.")?;
    let start = Instant::now();
    loop {
        if p.pause.load(Relaxed) || start.elapsed().as_secs() > 1800 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if p.pause.load(Relaxed) {
                "Paused"
            } else {
                "Combining tracks timed out."
            }
            .into());
        }
        match child.try_wait() {
            Ok(Some(exit)) if exit.success() => break,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Could not combine both YouTube tracks.".into());
            }
        }
    }
    let size = fs::metadata(out).map_err(disk)?.len();
    if size == 0 {
        return Err("Empty combined video.".into());
    }
    Ok(size)
}
// Keep both temporary tracks outside durable queue state. Each starts with an
// independently resolved URL. Only a verified, zone-marked MP4 is published.
pub fn tracks(
    j: &Job,
    audio: &str,
    p: Arc<Progress>,
    limit: Arc<Limit>,
    retries: usize,
) -> Res<Finished> {
    let _mux = verified_mux()?;
    let tmp = tempfile::Builder::new()
        .prefix(".jdlean-")
        .rand_bytes(20)
        .tempdir_in(&j.folder)
        .map_err(disk)?;
    let mut final_job = j.clone();
    final_job.id = tmp
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix(".jdlean-"))
        .ok_or("Cannot create track folder.")?
        .to_owned();
    if final_job.scratch() != tmp.path() {
        return Err("Unexpected track path.".into());
    }
    let mut track = j.clone();
    track.folder = tmp.path().to_str().ok_or("Invalid folder.")?.to_owned();
    track.custom = true;
    track.checksum.clear();
    let mut required = 0u64;
    let mut paths = Vec::new();
    for (id, url) in [("video", j.url.as_str()), ("audio", audio)] {
        track.id = id.into();
        track.url = url.into();
        let mut attempt = 0;
        let size = loop {
            if p.pause.load(Relaxed) {
                return Err("Paused".into());
            }
            p.attempt.store(attempt as u64, Relaxed);
            match stage(&track, &p, &limit, 1) {
                Ok((_, 1, len, _)) if len > 0 => break len,
                Ok(_) => return Err("Empty or invalid media track.".into()),
                Err(e) if attempt < retries && e.starts_with("Network") => {
                    attempt += 1;
                    for _ in 0..20 {
                        if p.pause.load(Relaxed) {
                            return Err("Paused".into());
                        }
                        thread::sleep(Duration::from_millis(50))
                    }
                }
                Err(e) => return Err(e),
            }
        };
        required = required.saturating_add(size);
        paths.push(part(&track.scratch(), 0));
    }
    room(tmp.path(), required)?;
    let size = join_tracks(&paths[0], &paths[1], &part(tmp.path(), 0), &p)?;
    p.size.store(size, Relaxed);
    p.done.store(size, Relaxed);
    commit(&final_job, &j.name, 1, size, &p, None)
}

#[test]
#[ignore = "uses the verified local FFmpeg to generate and mux two synthetic tracks"]
fn synthetic_tracks_round_trip() {
    use std::{net::TcpListener, os::windows::process::CommandExt, process::Command};
    verified_mux().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (generator, name) in [
        ("color=c=teal:s=128x72:r=10", "sample.mp4"),
        ("sine=frequency=440", "sample.m4a"),
    ] {
        assert!(Command::new(MUX)
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                generator,
                "-t",
                "0.5"
            ])
            .arg(dir.join(name))
            .creation_flags(0x08000000)
            .status()
            .unwrap()
            .success());
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let payloads = ["sample.mp4", "sample.m4a"].map(|file| fs::read(dir.join(file)).unwrap());
    let server = thread::spawn(move || {
        for payload in payloads {
            let (mut client, _) = listener.accept().unwrap();
            let mut req = [0; 4096];
            let mut len = 0;
            while !req[..len].ends_with(b"\r\n\r\n") {
                let n = client.read(&mut req[len..]).unwrap();
                assert!(n > 0);
                len += n
            }
            assert!(!String::from_utf8_lossy(&req[..len])
                .to_ascii_lowercase()
                .contains("cookie:"));
            write!(client,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n\r\n",payload.len()).unwrap();
            client.write_all(&payload).unwrap();
        }
    });
    let job = Job::make(
        &format!("http://{addr}/video"),
        dir.to_str().unwrap(),
        "Video",
        "Sample.mp4",
        "",
    )
    .unwrap();
    let result = tracks(
        &job,
        &format!("http://{addr}/audio"),
        Arc::new(Progress::default()),
        Arc::new(Limit::new(0)),
        0,
    )
    .unwrap();
    server.join().unwrap();
    // Windows paths are case-insensitive. Existing sample.mp4 must be preserved.
    assert_eq!(result.file, "Sample (1).mp4");
    let file = dir.join(&result.file);
    let bytes = fs::read(&file).unwrap();
    assert_eq!(result.size, bytes.len() as u64);
    assert_eq!(
        result.hash,
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    assert!(bytes.windows(4).any(|w| w == b"vide") && bytes.windows(4).any(|w| w == b"soun"));
    assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
}

// The regular Rust transfer is preferred. For a rejected YouTube stream,
// re-resolve the same format through the verified downloader's native path.
// No stream URLs, credentials or arbitrary options are accepted on the CLI.
fn helper_stage(
    j: &Job,
    p: &Progress,
    limit: &Limit,
    sample: bool,
    expected: u64,
) -> Res<(u64, Sha256)> {
    use std::{os::windows::process::CommandExt, process::Stdio};
    let retry = j.playback.as_deref().ok_or("Missing YouTube source.")?;
    let (fmt, url) = retry.args(usize::from(j.id == "audio"))?;
    let _guard = retry.file.as_ref().map(|_| {
        crate::hosts::YT_ACCOUNT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    });
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    let mut cmd = crate::hosts::video_command()?;
    let jar = retry
        .file
        .as_deref()
        .map(crate::hosts::session_copy)
        .transpose()?;
    if let Some(path) = jar.as_ref() {
        cmd.arg("--cookies").arg(path.as_os_str());
    }
    let folder = j.scratch();
    room(&folder, if sample { 0 } else { expected })?;
    let dest = part(&folder, 0);
    ensure_file(&dest)?;
    let mut tmp = tempfile::Builder::new()
        .prefix("media-")
        .tempfile_in(&folder)
        .map_err(disk)?;
    *p.filename.lock().unwrap() = j.name.clone();
    {
        let mut detail = p.video_format.lock().unwrap();
        if !detail.contains("helper") {
            detail.push_str(" · media helper")
        }
    }
    p.done.store(0, Relaxed);
    p.size.store(expected, Relaxed);
    cmd.args(["--http-chunk-size", "5M"]);
    if sample {
        cmd.arg("--test");
    }
    let mut child = cmd
        .args([
            "--no-playlist",
            "--no-simulate",
            "--quiet",
            "--no-progress",
            "--no-warnings",
            "--no-continue",
            "--no-part",
            "--socket-timeout",
            "12",
            "--retries",
            "2",
            "--extractor-retries",
            "1",
            "--downloader",
            "native",
            "-f",
            &fmt,
            "-o",
            "-",
            "--",
            &url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "Cannot start YouTube media helper.")?;
    let mut stderr = child.stderr.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let signed = jar.is_some();
    let diagnostic = thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.by_ref().take(32768).read_to_end(&mut b);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        crate::hosts::video_error(&String::from_utf8_lossy(&b), signed)
    });
    let bad = AtomicBool::new(false);
    let mut hash = Sha256::new();
    let (bytes, success) = thread::scope(|scope| {
        let monitor = scope.spawn(|| {
            let mut last = 0;
            let mut since = Instant::now();
            loop {
                let n = p.done.load(Relaxed);
                if n != last {
                    last = n;
                    since = Instant::now()
                }
                if p.pause.load(Relaxed)
                    || bad.load(Relaxed)
                    || since.elapsed() > Duration::from_secs(120)
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                match child.try_wait() {
                    Ok(Some(e)) => return e.success(),
                    Ok(None) => thread::sleep(Duration::from_millis(75)),
                    Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return false;
                    }
                }
            }
        });
        let result = copy_into(
            &mut stdout,
            tmp.as_file_mut(),
            None,
            p,
            limit,
            &bad,
            Some(&mut hash),
        );
        if result.is_err() {
            bad.store(true, Relaxed)
        }
        drop(stdout);
        (result, monitor.join().unwrap_or(false))
    });
    let msg = diagnostic
        .join()
        .unwrap_or_else(|_| "YouTube transfer failed.".into());
    if let Some(path) = jar {
        path.close()
            .map_err(|_| "Could not remove temporary YouTube file.")?
    }
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    let n = bytes.map_err(|e| {
        if e.starts_with("Plugin required") {
            "YouTube returned a web page. Check access in Firefox.".to_string()
        } else {
            e
        }
    })?;
    if !success || n < 12 {
        return Err(if msg.starts_with("YouTube metadata unavailable") {
            "YouTube transfer failed. Try another quality or open in Firefox.".into()
        } else {
            msg
        });
    }
    use std::io::Seek;
    tmp.as_file_mut().rewind().map_err(disk)?;
    let mut head = [0; 12];
    tmp.as_file_mut().read_exact(&mut head).map_err(disk)?;
    if !media_signature(&head) {
        return Err("YouTube sent an unexpected file type. Nothing saved.".into());
    }
    if sample && n > 16384 {
        return Err("Unexpected test length.".into());
    }
    if !sample {
        check_media_length(expected, n)?;
    }
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    tmp.persist(&dest).map_err(|e| disk(e.error))?;
    let _ = fs::remove_file(folder.join("state.bin"));
    p.size.store(n, Relaxed);
    Ok((n, hash))
}
pub fn retry_sample(id: &str) -> Res<String> {
    let tmp = tempfile::tempdir().map_err(disk)?;
    let dir = tmp
        .path()
        .to_str()
        .ok_or("Temporary directory unavailable.")?;
    if id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return Err("Invalid video.".into());
    }
    let mut job = Job::make(
        &format!("https://www.youtube.com/watch?v={id}"),
        dir,
        "Test",
        "",
        "",
    )?;
    let mut report = String::new();
    for quality in [0, 4] {
        let p = Progress::default();
        job.yt_quality = quality;
        let (mut video, audio) = match crate::hosts::resolve(&job, &p, "", None)? {
            crate::hosts::Plan::One(v) => (v, None),
            crate::hosts::Plan::Tracks(v, a) => (v, Some(a)),
            _ => return Err("Expected video.".into()),
        };
        for track in if audio.is_some() {
            vec!["video", "audio"]
        } else {
            vec!["combined"]
        } {
            video.id = track.to_owned();
            if track == "audio" {
                video.url = audio.clone().unwrap()
            }
            *p.video_format.lock().unwrap() = String::new();
            let (name, count, n, hash) = stage_bounded(&video, &p, &Limit::new(0), 1, true)?;
            let method = if p.video_format.lock().unwrap().contains("helper") {
                "media helper"
            } else {
                "native"
            };
            if !(12..=16384).contains(&n) {
                return Err("Unexpected test length.".into());
            }
            let output = commit(&video, &name, count, n, &p, hash)?;
            let b = fs::read(tmp.path().join(output.file)).map_err(disk)?;
            if b.get(4..8) != Some(&b"ftyp"[..])
                || output.hash
                    != Sha256::digest(&b)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
            {
                return Err("MP4 signature or digest mismatch.".into());
            }
            report.push_str(&format!(
                "{track} · {method} · {n} bytes · signature and SHA-256 OK\n"
            ));
            if quality == 0 && track == "combined" {
                // Exercise a simulated short response through the actual fallback,
                // never through a real account or a user's working folder.
                let scratch = video.scratch();
                fs::create_dir(&scratch).map_err(disk)?;
                fs::write(part(&scratch, 0), b"short partial").map_err(disk)?;
                let data = finish_stage(
                    &video,
                    &p,
                    &Limit::new(0),
                    true,
                    Err("Network response ended early".into()),
                )?;
                let out = commit(&video, &data.0, data.1, data.2, &p, data.3)?;
                let repaired = fs::read(tmp.path().join(out.file)).map_err(disk)?;
                if repaired.get(4..8) != Some(&b"ftyp"[..])
                    || repaired.len() > 16384
                    || out.hash
                        != Sha256::digest(&repaired)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>()
                {
                    return Err("Recovered sample validation failed.".into());
                }
                report.push_str(&format!(
                    "Simulated early close · helper · {} bytes · signature and SHA-256 OK\n",
                    repaired.len()
                ));
            }
        }
    }
    tmp.close().map_err(disk)?;
    Ok(report)
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    #[test]
    fn bounded_media_retry() {
        for e in [
            "Network response ended early",
            "Network read interrupted",
            "Plugin required · HTTP 403",
            "HTTP 410",
        ] {
            assert!(media_retry(e));
        }
        for e in [
            "Paused",
            "Invalid partial file",
            "Temporary HTTP 429",
            "Plugin required · HTTP 401",
            "Disk error 5",
            "SHA-256 mismatch",
        ] {
            assert!(!media_retry(e));
        }
        assert!(check_media_length(225443840, 16400).is_err());
        assert!(check_media_length(225443840, 225443840).is_ok());
        assert!(check_media_length(12, 13).is_err());
    }
    fn cutoff(changed: bool) {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture.bin", listener.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let job = Job::make(&url, dir.path().to_str().unwrap(), "QA", "fixture.bin", "").unwrap();
        let server = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            for request in 0..2 {
                let start = Instant::now();
                let mut client = loop {
                    if let Ok((stream, _)) = listener.accept() {
                        break stream;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(12),
                        "no range recovery"
                    );
                    thread::sleep(Duration::from_millis(5));
                };
                // Accepted Windows sockets inherit non-blocking mode from
                // the listener. Wait for the complete HTTP request.
                client.set_nonblocking(false).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let lines: Vec<_> = BufReader::new(&client)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|s| !s.is_empty())
                    .map(|s| s.to_lowercase())
                    .collect();
                if request == 0 {
                    write!(client,"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nhello ").unwrap();
                    client.shutdown(std::net::Shutdown::Write).unwrap();
                } else {
                    assert!(lines.iter().any(|s| s == "range: bytes=6-11"));
                    assert!(lines.iter().any(|s| s == "if-range: \"v1\""));
                    let tag = if changed { "v2" } else { "v1" };
                    write!(client,"HTTP/1.1 206 Partial Content\r\nContent-Length: 6\r\nContent-Range: bytes 6-11/12\r\nETag: \"{tag}\"\r\nConnection: close\r\n\r\nworld!").unwrap();
                }
            }
        });
        let outcome = run(&job, Arc::default(), Arc::new(Limit::new(0)), 1, 0);
        if server.join().is_err() {
            panic!(
                "Fixture error. Client failure: {:?}",
                outcome.as_ref().err()
            );
        }
        let path = dir.path().join("fixture.bin");
        if changed {
            assert!(
                outcome
                    .err()
                    .is_some_and(|s| s.starts_with("Network source changed"))
                    && !path.exists()
            );
        } else {
            assert_eq!(outcome.unwrap().size, 12);
            assert_eq!(fs::read(path).unwrap(), b"hello world!");
        }
    }
    #[test]
    fn repairs_short_http_response() {
        cutoff(false)
    }
    #[test]
    fn refuses_mixed_http_versions() {
        cutoff(true)
    }

    #[test]
    #[ignore = "temporary local transfer the size of the reported failure"]
    fn complete_after_cutoff_215_mib() {
        use std::{
            io::{BufRead, BufReader},
            net::TcpListener,
        };
        const TOTAL: usize = 215 * 1024 * 1024;
        const BREAK: usize = 13 * 1024 * 1024 + 571;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/large.bin", listener.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let job = Job::make(&url, dir.path().to_str().unwrap(), "QA", "large.bin", "").unwrap();
        let server = thread::spawn(move || {
            let mut sha = Sha256::new();
            for (from, to) in [(0, BREAK), (BREAK, TOTAL)] {
                let deadline = Instant::now() + Duration::from_secs(30);
                let mut stream = loop {
                    if let Ok((s, _)) = listener.accept() {
                        break s;
                    }
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(12)))
                    .unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let headers: Vec<_> = BufReader::new(&stream)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase())
                    .collect();
                if from == 0 {
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {TOTAL}\r\n").unwrap();
                } else {
                    assert!(headers.contains(&format!("range: bytes={BREAK}-{}", TOTAL - 1)));
                    assert!(headers.contains(&"if-range: \"same\"".to_owned()));
                    write!(stream,"HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {BREAK}-{}/{TOTAL}\r\n",TOTAL-BREAK,TOTAL-1).unwrap();
                }
                write!(stream, "ETag: \"same\"\r\nConnection: close\r\n\r\n").unwrap();
                let mut block = vec![0u8; 65536];
                for i in (from..to).step_by(block.len()) {
                    block.fill(((i / 65536) % 251) as u8);
                    let bytes = &block[..(to - i).min(block.len())];
                    sha.update(bytes);
                    stream.write_all(bytes).unwrap();
                }
                stream.shutdown(std::net::Shutdown::Write).unwrap();
            }
            sha.finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        });
        let done = run(&job, Arc::default(), Arc::new(Limit::new(0)), 1, 0).unwrap();
        let expected = server.join().unwrap();
        assert_eq!(done.size, TOTAL as u64);
        assert_eq!(done.hash, expected);
        let mut file = File::open(dir.path().join(&done.file)).unwrap();
        let mut digest = Sha256::new();
        assert_eq!(file.metadata().unwrap().len(), TOTAL as u64);
        let mut buf = vec![0u8; 65536];
        loop {
            let n = file.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        assert_eq!(
            digest
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            expected
        );
    }
}
