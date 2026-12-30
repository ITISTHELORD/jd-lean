//! Explicit inspection of public on-demand HLS. Supports same-origin clear
//! TS and fragmented MP4, with one continuous initialization section.
use crate::{hosts::Seed, library::Res, plugins, transfer::Progress, transport as http};
use std::collections::HashSet;
use url::Url;
pub(crate) enum Manifest {
    Choices(Vec<Seed>),
    Media(Vec<Url>),
    Fragments(Vec<Url>),
}
const UNSUPPORTED:&str="HLS needs a complete, unencrypted, single-rendition MPEG-TS or fMP4 playlist. Live, protected and alternate tracks are unsupported.";
const INVALID: &str = "Incomplete or unsupported HLS playlist. No file was saved.";
pub(crate) fn route(u: &Url) -> bool {
    plugins::safe(u)
        && crate::types::ext(u.path()).eq_ignore_ascii_case("m3u8")
        && crate::clipboard::address(u.as_str()).is_some()
}
fn target(base: &Url, line: &str) -> Res<Url> {
    if line.contains(['\\', '#'])
        || line.contains(char::is_whitespace)
        || line.contains(char::is_control)
        || line.len() > 8192
    {
        return Err(INVALID.into());
    }
    let u = base.join(line).map_err(|_| INVALID)?;
    if u == *base
        || u.origin() != base.origin()
        || !plugins::safe(&u)
        || crate::clipboard::address(u.as_str()).is_none()
    {
        return Err(
            "HLS contains a private, signed or cross-origin link. Nothing was requested from it."
                .into(),
        );
    }
    Ok(u)
}
fn label(s: &str) -> Res<String> {
    let mut resolution = None;
    let mut bandwidth = None;
    for kv in s.split(',') {
        let Some((k, v)) = kv.trim().split_once('=') else {
            continue;
        };
        match k {
            "AUDIO" | "VIDEO" | "SUBTITLES" => return Err(UNSUPPORTED.into()),
            "BANDWIDTH" => bandwidth = v.parse::<u64>().ok().filter(|n| *n > 0),
            "RESOLUTION" => {
                resolution = v.split_once('x').and_then(|(w, h)| {
                    let (w, h) = (w.parse::<u16>().ok()?, h.parse::<u16>().ok()?);
                    (w > 0 && h > 0).then_some(h)
                })
            }
            _ => {}
        }
    }
    let kbps = bandwidth.ok_or(INVALID)? / 1000;
    Ok(if let Some(h) = resolution {
        format!("{h}p · {kbps} kbps")
    } else {
        format!("{kbps} kbps")
    })
}
pub(crate) fn file_name(u: &Url) -> String {
    output_name(u, false)
}
pub(crate) fn output_name(u: &Url, fragmented: bool) -> String {
    let raw = http::guess(u);
    let name = raw.rsplit_once('.').map(|(stem, _)| stem).unwrap_or("HLS");
    http::clean(&format!(
        "{}.{}",
        name.chars().take(105).collect::<String>(),
        if fragmented { "mp4" } else { "ts" }
    ))
}
pub(crate) fn parse(base: &Url, body: &str) -> Res<Manifest> {
    if !route(base) || body.len() > 4 * 1024 * 1024 {
        return Err(INVALID.into());
    }
    let mut lines = body.lines().map(str::trim).filter(|s| !s.is_empty());
    if lines.next() != Some("#EXTM3U") {
        return Err(INVALID.into());
    }
    let mut quality = None;
    let mut expect = false;
    let mut fragmented = false;
    let mut ended = false;
    let mut versions = Vec::new();
    let mut segments = Vec::new();
    let mut known = HashSet::new();
    let group = file_name(base);
    let group = group.trim_end_matches(".ts");
    for line in lines {
        if line.starts_with('#') && !line.starts_with("#EXT") {
            continue;
        }
        if ended {
            return Err(INVALID.into());
        }
        if let Some(raw) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            if expect || quality.is_some() || !segments.is_empty() {
                return Err(INVALID.into());
            }
            quality = Some(label(raw)?);
        } else if let Some(raw) = line.strip_prefix("#EXT-X-MAP:") {
            if fragmented
                || expect
                || quality.is_some()
                || !versions.is_empty()
                || !segments.is_empty()
            {
                return Err(UNSUPPORTED.into());
            }
            let location = raw
                .strip_prefix("URI=\"")
                .and_then(|v| v.strip_suffix('"'))
                .filter(|v| !v.is_empty() && !v.contains('"'))
                .ok_or(UNSUPPORTED)?;
            let init = target(base, location)?;
            if !matches!(
                crate::types::ext(init.path()).to_ascii_lowercase().as_str(),
                "mp4" | "m4s" | "m4a"
            ) {
                return Err(UNSUPPORTED.into());
            }
            fragmented = true;
            segments.push(init);
        } else if let Some(info) = line.strip_prefix("#EXTINF:") {
            let seconds = info
                .split(',')
                .next()
                .unwrap_or("")
                .parse::<f64>()
                .map_err(|_| INVALID)?;
            if !seconds.is_finite()
                || seconds <= 0.
                || seconds > 3600.
                || expect
                || quality.is_some()
                || !versions.is_empty()
            {
                return Err(INVALID.into());
            }
            expect = true;
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if line.starts_with("#EXT") {
            if !matches!(
                line,
                "#EXT-X-INDEPENDENT-SEGMENTS" | "#EXT-X-PLAYLIST-TYPE:VOD"
            ) && ![
                "#EXT-X-TARGETDURATION:",
                "#EXT-X-MEDIA-SEQUENCE:",
                "#EXT-X-PROGRAM-DATE-TIME:",
                "#EXT-X-VERSION:",
                "#EXT-X-START:",
            ]
            .iter()
            .any(|t| line.starts_with(t))
            {
                return Err(UNSUPPORTED.into());
            }
        } else {
            let u = target(base, line)?;
            if let Some(kind) = quality.take() {
                if !route(&u) || versions.len() >= 64 {
                    return Err(INVALID.into());
                }
                if known.insert(u.clone()) {
                    versions.push(Seed::new(
                        u.as_str(),
                        &format!("{group} · {kind}.ts"),
                        group,
                    ))
                }
            } else if expect {
                let ext = crate::types::ext(u.path()).to_ascii_lowercase();
                if segments.len() >= 10_000
                    || if fragmented {
                        !matches!(ext.as_str(), "m4s" | "mp4" | "m4a" | "cmfv" | "cmfa")
                            || segments.first() == Some(&u)
                    } else {
                        ext != "ts"
                    }
                {
                    return Err(UNSUPPORTED.into());
                }
                segments.push(u);
                expect = false;
            } else {
                return Err(INVALID.into());
            }
        }
    }
    if expect || quality.is_some() {
        return Err(INVALID.into());
    }
    match (versions.is_empty(), segments.is_empty(), ended) {
        (false, true, false) => Ok(Manifest::Choices(versions)),
        (true, false, true) if fragmented && segments.len() > 1 => {
            Ok(Manifest::Fragments(segments))
        }
        (true, false, true) if !fragmented => Ok(Manifest::Media(segments)),
        _ => Err(UNSUPPORTED.into()),
    }
}
pub(crate) fn read(u: &Url, p: &Progress) -> Res<Manifest> {
    if !route(u) {
        return Err("Use an HTTPS .m3u8 link without sign-in parameters.".into());
    }
    let (here, body) = plugins::body("HLS", u, p, |v| v.origin() == u.origin() && route(v), None)?;
    plugins::check(p)?;
    parse(&here, &body)
}
pub(crate) fn inspect(u: &Url, p: &Progress) -> Res<crate::expand::Found> {
    use crate::expand::Found;
    match read(u, p)? {
        Manifest::Choices(list) => Ok(Found::Many(list)),
        Manifest::Media(_) => Ok(Found::Single(file_name(u))),
        Manifest::Fragments(_) => Ok(Found::Single(output_name(u, true))),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_renditions_keep_their_names() {
        let base = Url::parse("https://cdn.example.org/v/movie.m3u8").unwrap();
        let data="#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720\nhd.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\nfull.m3u8\n";
        let Manifest::Choices(out) = parse(&base, data).unwrap() else {
            panic!()
        };
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].url, "https://cdn.example.org/v/full.m3u8");
        assert_eq!(out[0].name, "movie · 720p · 2000 kbps.ts");
        assert!(parse(&base, &data.replace("hd.m3u8", "other.mp4")).is_err());
        assert!(parse(&base, &data.replace("BANDWIDTH=", "AUDIO=\"a\",BANDWIDTH=")).is_err());
    }
    #[test]
    fn allow_plain_complete_ts_only() {
        let base = Url::parse("https://cdn.example.org/v/demo.m3u8").unwrap();
        let data="#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:5.0,\nclip_0.ts\n#EXTINF:4,\nclip_1.ts\n#EXT-X-ENDLIST";
        let Manifest::Media(out) = parse(&base, data).unwrap() else {
            panic!()
        };
        assert_eq!(out.len(), 2);
        for bad in [
            "https://127.0.0.1/clip.ts",
            "https://other.invalid/out.ts",
            "http://cdn.example.org/v/clip.ts",
            "https://u@cdn.example.org/clip.ts",
            "clip_1.ts?token=x",
            "data:text/plain,bad",
            "f.mp4",
            "f.ts#unexpected",
            "",
        ] {
            assert!(parse(&base, &data.replace("clip_1.ts", bad)).is_err());
        }
        for tag in [
            "#EXT-X-KEY:METHOD=AES-128,URI=\"bad\"",
            "#EXT-X-MAP:URI=\"init.mp4\"",
            "#EXT-X-DISCONTINUITY",
            "#EXT-X-BYTERANGE:188",
            "#EXT-X-GAP",
            "#EXT-X-MEDIA:TYPE=AUDIO",
            "#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES",
            "#EXT-X-PART:DURATION=1",
        ] {
            assert!(parse(&base, &data.replace("#EXTM3U", &format!("#EXTM3U\n{tag}"))).is_err());
        }
        assert!(parse(&base, &data.replace("#EXT-X-ENDLIST", "")).is_err());
        assert!(parse(&base, &data.replace("5.0", "NaN")).is_err());
    }
    #[test]
    fn one_initialization_file_and_fixed_origin() {
        let base = Url::parse("https://cdn.example.org/public/example.m3u8").unwrap();
        let data="#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:3,\nvideo.m4s\n#EXT-X-ENDLIST";
        let Manifest::Fragments(list) = parse(&base, data).unwrap() else {
            panic!()
        };
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path(), "/public/init.mp4");
        assert_eq!(output_name(&base, true), "example.mp4");
        for bad in [
            "https://unrelated.example/public/init.mp4",
            "init.mp4?token=test",
            "init.mp4\",BYTERANGE=\"10@0",
            "../run.js",
            "",
        ] {
            assert!(parse(&base, &data.replace("init.mp4", bad)).is_err());
        }
        assert!(parse(&base, &data.replace("video.m4s", "video.ts")).is_err());
        assert!(parse(&base, &data.replace("video.m4s", "init.mp4")).is_err());
        assert!(parse(&base, &data.replace("#EXTINF:3,\nvideo.m4s\n", "")).is_err());
        assert!(parse(
            &base,
            &data.replace("#EXTINF:3,", "#EXT-X-KEY:METHOD=SAMPLE-AES\n#EXTINF:3,")
        )
        .is_err());
    }
}
