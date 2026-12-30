//! Sequential same-origin MPEG-TS or fMP4 segments. Checkpoints cover complete segments
//! only and contain no media URLs. A changed playlist or file starts afresh.
use super::*;
use crate::{hls, hosts::Seed, plugins};
use std::io::{Seek, SeekFrom};
use url::Url;
const PACKET: usize = 188;
const MAX_SEGMENT: u64 = 128 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct Checkpoint {
    source: String,
    next: usize,
    bytes: u64,
    prefix: String,
}
fn digest(h: &Sha256) -> String {
    h.clone()
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn fingerprint(urls: &[Url]) -> String {
    let mut sha = Sha256::new();
    for u in urls {
        sha.update(u.as_str().as_bytes());
        sha.update([0]);
    }
    digest(&sha)
}
struct Output {
    file: File,
    folder: PathBuf,
    key: PathBuf,
    pos: Checkpoint,
    hash: Sha256,
    fragmented: bool,
}
impl Output {
    #[cfg(test)]
    fn open(j: &Job, urls: &[Url], p: &Progress) -> Res<Self> {
        Self::open_as(j, urls, p, false)
    }
    fn open_as(j: &Job, urls: &[Url], p: &Progress, fragmented: bool) -> Res<Self> {
        use std::os::windows::fs::MetadataExt;
        let folder = j.scratch();
        if !folder.exists() {
            fs::create_dir(&folder).map_err(disk)?;
        }
        let meta = folder.symlink_metadata().map_err(disk)?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err("Invalid HLS work folder.".into());
        }
        let data = part(&folder, 0);
        let key = folder.join("hls.bin");
        for f in [&data, &key, &key.with_extension("pending")] {
            ensure_file(f)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .share_mode(0)
            .open(data)
            .map_err(disk)?;
        let mut hash = Sha256::new();
        let source = if fragmented {
            format!("mp4:{}", fingerprint(urls))
        } else {
            fingerprint(urls)
        };
        let mut pos = Checkpoint {
            source,
            next: 0,
            bytes: 0,
            prefix: String::new(),
        };
        if let Ok(old) = vault::read::<Checkpoint>(&key) {
            let plausible = if fragmented {
                old.bytes >= old.next as u64 * 8
            } else {
                old.bytes >= old.next as u64 * PACKET as u64 && old.bytes % PACKET as u64 == 0
            };
            if old.source == pos.source
                && old.next > 0
                && old.next <= urls.len()
                && plausible
                && old.bytes <= file.metadata().map_err(disk)?.len()
            {
                let mut buf = vec![0u8; 256 * 1024];
                let mut left = old.bytes;
                while left > 0 {
                    plugins::check(p)?;
                    let amount = (buf.len() as u64).min(left) as usize;
                    file.read_exact(&mut buf[..amount]).map_err(disk)?;
                    hash.update(&buf[..amount]);
                    left -= amount as u64;
                }
                if old.prefix == digest(&hash) {
                    pos = old;
                } else {
                    hash = Sha256::new();
                }
            }
        }
        file.set_len(pos.bytes).map_err(disk)?;
        file.seek(SeekFrom::Start(pos.bytes)).map_err(disk)?;
        p.done.store(pos.bytes, Relaxed);
        p.size.store(0, Relaxed);
        Ok(Self {
            file,
            folder,
            key,
            pos,
            hash,
            fragmented,
        })
    }
    fn rewind(&mut self, p: &Progress) -> Res<()> {
        self.file.set_len(self.pos.bytes).map_err(disk)?;
        self.file
            .seek(SeekFrom::Start(self.pos.bytes))
            .map_err(disk)?;
        p.done.store(self.pos.bytes, Relaxed);
        Ok(())
    }
    fn append(
        &mut self,
        chunk: &[u8],
        p: &Progress,
        limit: &Limit,
        stage: &mut Segment,
    ) -> Res<()> {
        if stage.bytes + chunk.len() as u64 > MAX_SEGMENT {
            return Err("HLS segment exceeds 128 MiB.".into());
        }
        for data in chunk.chunks(64 * 1024) {
            plugins::check(p)?;
            let offset = (PACKET - (stage.bytes % PACKET as u64) as usize) % PACKET;
            if !self.fragmented && data.iter().skip(offset).step_by(PACKET).any(|&v| v != 0x47) {
                return Err("The provider returned an invalid MPEG-TS segment.".into());
            }
            limit.wait(data.len(), p, &p.pause)?;
            self.file.write_all(data).map_err(disk)?;
            stage.hash.update(data);
            stage.bytes += data.len() as u64;
            p.done.store(self.pos.bytes + stage.bytes, Relaxed);
        }
        Ok(())
    }
    fn checkpoint(&mut self, segment: Segment, expected: Option<u64>) -> Res<()> {
        if (!self.fragmented
            && (segment.bytes < PACKET as u64 * 2 || !segment.bytes.is_multiple_of(PACKET as u64)))
            || segment.bytes == 0
            || expected.is_some_and(|n| n != segment.bytes)
        {
            return Err("Network · incomplete HLS segment.".into());
        }
        if self.fragmented {
            crate::isobmff::check(
                &mut self.file,
                self.pos.bytes,
                segment.bytes,
                self.pos.next == 0,
            )?;
        }
        self.file.sync_data().map_err(disk)?;
        let next = Checkpoint {
            source: self.pos.source.clone(),
            next: self.pos.next + 1,
            bytes: self.pos.bytes + segment.bytes,
            prefix: digest(&segment.hash),
        };
        vault::save(&self.key, &next)?;
        self.hash = segment.hash;
        self.pos = next;
        Ok(())
    }
    fn finish(self, j: &Job, name: &str, p: &Progress) -> Res<Finished> {
        let Self {
            file,
            key,
            folder,
            pos,
            hash,
            ..
        } = self;
        drop(file);
        let result = commit(j, name, 1, pos.bytes, p, Some(hash));
        if result.is_ok()
            || result
                .as_ref()
                .is_err_and(|e| e.starts_with("SHA-256 mismatch"))
        {
            let _ = fs::remove_file(key);
            let _ = fs::remove_dir(folder);
        }
        result
    }
}
struct Segment {
    hash: Sha256,
    bytes: u64,
}
impl Segment {
    fn new(out: &Output) -> Self {
        Self {
            hash: out.hash.clone(),
            bytes: 0,
        }
    }
}
async fn step(
    out: &mut Output,
    client: &reqwest::Client,
    u: &Url,
    p: &Progress,
    limit: &Limit,
) -> Res<()> {
    let mut r = client
        .get(u.clone())
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|_| "Network · HLS request failed.")?;
    let code = r.status().as_u16();
    if code != 200 {
        if code >= 500 {
            return Err("Network · HLS server unavailable.".into());
        }
        return Err(plugins::status("HLS segment", code));
    }
    let kind = r
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        kind.as_str(),
        "" | "application/octet-stream" | "binary/octet-stream"
    ) && !(out.fragmented
        && matches!(
            kind.as_str(),
            "video/mp4"
                | "audio/mp4"
                | "application/mp4"
                | "video/iso.segment"
                | "audio/iso.segment"
        ))
        && !(!out.fragmented && matches!(kind.as_str(), "video/mp2t" | "video/mpeg"))
    {
        return Err("HLS returned an unexpected media type.".into());
    }
    let length = r.content_length();
    if length.is_some_and(|n| n > MAX_SEGMENT) {
        return Err("HLS segment exceeds 128 MiB.".into());
    }
    room(&out.folder, length.unwrap_or(MAX_SEGMENT))?;
    let mut segment = Segment::new(out);
    while let Some(data) = r
        .chunk()
        .await
        .map_err(|_| "Network · HLS response ended early.")?
    {
        out.append(&data, p, limit, &mut segment)?;
    }
    plugins::check(p)?;
    out.checkpoint(segment, length)
}
pub(crate) enum ResultItem {
    File(Finished),
    Choices(Vec<Seed>),
}
pub(crate) fn run(
    j: &Job,
    u: &Url,
    p: &Progress,
    limit: &Limit,
    retries: usize,
) -> Res<ResultItem> {
    let (list, fragmented) = match hls::read(u, p)? {
        hls::Manifest::Choices(v) => return Ok(ResultItem::Choices(v)),
        hls::Manifest::Media(parts) => (parts, false),
        hls::Manifest::Fragments(parts) => (parts, true),
    };
    if list.is_empty()
        || list
            .iter()
            .any(|v| v.origin() != u.origin() || !plugins::safe(v))
    {
        return Err("Unexpected HLS destination.".into());
    }
    let ext = if fragmented { "mp4" } else { "ts" };
    let name = if j.custom || j.checked_single {
        let stem = j
            .name
            .strip_suffix(".ts")
            .or_else(|| j.name.strip_suffix(".mp4"))
            .unwrap_or(&j.name);
        if !j.custom && !matches!(crate::types::ext(&j.name), "ts" | "mp4") {
            hls::output_name(u, fragmented)
        } else {
            http::clean(&format!(
                "{}.{ext}",
                stem.chars().take(105).collect::<String>()
            ))
        }
    } else {
        hls::output_name(u, fragmented)
    };
    *p.filename.lock().unwrap() = name.clone();
    let mut out = Output::open_as(j, &list, p, fragmented)?;
    if out.pos.next < list.len() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Could not open HLS reader.")?;
        runtime.block_on(async {
            let client =
                tokio::time::timeout(Duration::from_secs(14), plugins::public_client("HLS", u))
                    .await
                    .map_err(|_| "HLS host lookup timed out.")??;
            for (i, link) in list.iter().enumerate().skip(out.pos.next) {
                *p.video_format.lock().unwrap() =
                    format!("HLS · segment {} of {}", i + 1, list.len());
                for n in 0..=retries.min(8) {
                    plugins::check(p)?;
                    p.attempt.store(n as u64, Relaxed);
                    match step(&mut out, &client, link, p, limit).await {
                        Ok(()) => break,
                        Err(err) => {
                            out.rewind(p)?;
                            if n >= retries.min(8) || !err.starts_with("Network") {
                                return Err(err);
                            }
                            for _ in 0..(10 << n.min(3)) {
                                plugins::check(p)?;
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
            Ok::<(), String>(())
        })?;
    }
    if out.pos.next != list.len() {
        return Err("Network · incomplete HLS file.".into());
    }
    p.size.store(out.pos.bytes, Relaxed);
    *p.video_format.lock().unwrap() = if fragmented {
        "HLS · fMP4".into()
    } else {
        "HLS · MPEG-TS".into()
    };
    out.finish(j, &name, p).map(ResultItem::File)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn packet(id: u8) -> Vec<u8> {
        let mut data = vec![id; PACKET * 7];
        for b in data.iter_mut().step_by(PACKET) {
            *b = 0x47
        }
        data
    }
    fn fixture() -> (tempfile::TempDir, Job, Vec<Url>, Progress, Limit) {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::make(
            "https://cdn.example.org/list.m3u8",
            dir.path().to_str().unwrap(),
            "",
            "",
            "",
        )
        .unwrap();
        let parts = ["a.ts", "b.ts"]
            .map(|s| Url::parse(&job.url).unwrap().join(s).unwrap())
            .to_vec();
        (dir, job, parts, Progress::default(), Limit::new(0))
    }
    fn add(out: &mut Output, p: &Progress, l: &Limit, data: &[u8]) {
        let mut segment = Segment::new(out);
        for chunk in data.chunks(73) {
            out.append(chunk, p, l, &mut segment).unwrap();
        }
        out.checkpoint(segment, Some(data.len() as u64)).unwrap();
    }
    #[test]
    fn resume_verified_prefix_and_discard_partial() {
        let (dir, j, links, p, l) = fixture();
        let mut out = Output::open(&j, &links, &p).unwrap();
        add(&mut out, &p, &l, &packet(1));
        let mut s = Segment::new(&out);
        out.append(&packet(7)[..370], &p, &l, &mut s).unwrap();
        assert!(out.checkpoint(s, None).is_err());
        drop(out);
        let mut out = Output::open(&j, &links, &p).unwrap();
        assert_eq!(out.pos.next, 1);
        assert_eq!(p.done.load(Relaxed), packet(1).len() as u64);
        add(&mut out, &p, &l, &packet(2));
        let saved = out.finish(&j, "demo.ts", &p).unwrap();
        let data = [packet(1), packet(2)].concat();
        assert_eq!(fs::read(dir.path().join(saved.file)).unwrap(), data);
        assert_eq!(saved.hash, digest(&Sha256::new().chain_update(&data)));
        assert!(!j.scratch().exists());
    }
    #[test]
    fn damaged_changed_and_untrusted_segments() {
        let (_dir, j, mut links, p, l) = fixture();
        let mut out = Output::open(&j, &links, &p).unwrap();
        add(&mut out, &p, &l, &packet(2));
        drop(out);
        fs::write(part(&j.scratch(), 0), packet(3)).unwrap();
        let mut out = Output::open(&j, &links, &p).unwrap();
        assert_eq!(out.pos.next, 0);
        add(&mut out, &p, &l, &packet(2));
        drop(out);
        links.reverse();
        let mut out = Output::open(&j, &links, &p).unwrap();
        assert_eq!(out.pos.next, 0);
        let mut segment = Segment::new(&out);
        assert!(out
            .append(b"<html>not a file", &p, &l, &mut segment)
            .is_err());
        p.pause.store(true, Relaxed);
        assert!(out.append(&packet(4), &p, &l, &mut segment).is_err());
    }
    #[test]
    #[ignore = "uses the verified local FFmpeg to generate a silent MPEG-TS fixture"]
    fn real_video_packet_boundaries() {
        use std::os::windows::process::CommandExt;
        verified_mux().unwrap();
        let (dir, j, links, p, l) = fixture();
        let path = dir.path().join("colour.ts");
        assert!(std::process::Command::new(MUX)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=teal:s=128x72:r=10",
                "-t",
                "2",
                "-c:v",
                "mpeg2video",
                "-an",
                "-f",
                "mpegts"
            ])
            .arg(&path)
            .creation_flags(0x08000000)
            .status()
            .unwrap()
            .success());
        let data = fs::read(path).unwrap();
        let half = data.len() / PACKET / 2 * PACKET;
        let mut out = Output::open(&j, &links, &p).unwrap();
        add(&mut out, &p, &l, &data[..half]);
        drop(out);
        let mut out = Output::open(&j, &links, &p).unwrap();
        assert_eq!(out.pos.next, 1);
        add(&mut out, &p, &l, &data[half..]);
        let result = out.finish(&j, "output.ts", &p).unwrap();
        let final_file = dir.path().join(result.file);
        assert_eq!(fs::read(&final_file).unwrap(), data);
        assert!(std::process::Command::new(MUX)
            .args(["-nostdin", "-v", "error", "-xerror", "-i"])
            .arg(final_file)
            .args(["-an", "-f", "null", "-"])
            .creation_flags(0x08000000)
            .status()
            .unwrap()
            .success());
    }
    #[test]
    #[ignore = "generates an unencrypted, silent fMP4 fixture with verified local FFmpeg"]
    fn real_fragmented_movie_plays_after_pause() {
        use std::os::windows::process::CommandExt;
        let _verified = verified_mux().unwrap();
        let (dir, j, _, p, l) = fixture();
        assert!(std::process::Command::new(MUX)
            .current_dir(dir.path())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=purple:s=144x80:r=10",
                "-t",
                "3",
                "-c:v",
                "libx264",
                "-g",
                "10",
                "-an",
                "-f",
                "hls",
                "-hls_time",
                "1",
                "-hls_segment_type",
                "fmp4",
                "-hls_playlist_type",
                "vod",
                "list.m3u8"
            ])
            .creation_flags(0x08000000)
            .status()
            .unwrap()
            .success());
        let manifest = fs::read_to_string(dir.path().join("list.m3u8")).unwrap();
        let hls::Manifest::Fragments(links) =
            hls::parse(&Url::parse(&j.url).unwrap(), &manifest).unwrap()
        else {
            panic!()
        };
        assert!(links.len() >= 3);
        let mut out = Output::open_as(&j, &links, &p, true).unwrap();
        let mut bytes = Vec::new();
        for (i, u) in links.iter().enumerate() {
            let src = fs::read(dir.path().join(u.path().trim_start_matches('/'))).unwrap();
            if i == 1 {
                let mut partial = Segment::new(&out);
                out.append(&src[..20], &p, &l, &mut partial).unwrap();
                assert!(out.checkpoint(partial, None).is_err());
                drop(out);
                out = Output::open_as(&j, &links, &p, true).unwrap();
                assert_eq!(out.pos.next, 1);
                assert_eq!(out.pos.bytes, bytes.len() as u64);
            }
            add(&mut out, &p, &l, &src);
            bytes.extend(src);
        }
        let result = out.finish(&j, "checked.mp4", &p).unwrap();
        let saved = dir.path().join(result.file);
        assert_eq!(fs::read(&saved).unwrap(), bytes);
        assert!(std::process::Command::new(MUX)
            .args(["-nostdin", "-v", "error", "-xerror", "-i"])
            .arg(saved)
            .args(["-an", "-f", "null", "-"])
            .creation_flags(0x08000000)
            .status()
            .unwrap()
            .success());
    }
}
