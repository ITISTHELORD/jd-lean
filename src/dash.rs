//! Public, recorded MPEG-DASH with one complete ISO-BMFF file per track.
//! No protected, live, multi-period, segmented or external-manifest inputs.
use crate::{
    clipboard,
    expand::Found,
    hosts::{self, Plan},
    library::Res,
    plugins,
    transfer::{Job, Progress},
    transport as http,
};
use roxmltree::{Document, Node, ParsingOptions};
use url::Url;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const BAD: &str = "DASH needs a complete static MP4 presentation with one file per track.";
const LIMIT: &str = "Live, encrypted, multi-period or segmented DASH is unsupported.";
const FOREIGN: &str = "The DASH manifest points outside its public HTTPS origin.";
const AUDIO: u8 = 8;

// The site publishes two equivalent links to the same recorded video.
// Keep one deterministic address for duplicate detection in LinkGrabber.
fn reddit_id(u: &Url) -> Option<&str> {
    if u.host_str() != Some("v.redd.it")
        || !plugins::safe(u)
        || u.fragment().is_some()
        || u.query().is_some()
    {
        return None;
    }
    let path = u.path().strip_prefix('/')?;
    let id = path
        .strip_suffix("/DASHPlaylist.mpd")
        .or_else(|| path.strip_suffix('/'))
        .unwrap_or(path);
    ((4..=36).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric())).then_some(id)
}
pub(crate) fn reddit_manifest(u: &Url) -> Option<Url> {
    let id = reddit_id(u)?;
    u.join(&format!("/{id}/DASHPlaylist.mpd")).ok()
}
pub(crate) fn route(u: &Url) -> bool {
    if u.host_str() == Some("v.redd.it") {
        return reddit_id(u).is_some();
    }
    plugins::safe(u)
        && crate::types::ext(u.path()).eq_ignore_ascii_case("mpd")
        && clipboard::address(u.as_str()).is_some()
        && u.fragment().is_none()
}
fn tag(n: Node<'_, '_>, name: &str) -> bool {
    n.has_tag_name((NS, name))
}
fn resolve_part(base: &Url, raw: &str) -> Res<Url> {
    if raw.is_empty()
        || raw.len() > 8192
        || raw.contains(['\\', '#'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(FOREIGN.into());
    }
    let link = base.join(raw).map_err(|_| FOREIGN)?;
    if link.origin() != base.origin()
        || !plugins::safe(&link)
        || clipboard::address(link.as_str()).is_none()
    {
        return Err(FOREIGN.into());
    }
    Ok(link)
}
fn scope(n: Node<'_, '_>, base: &Url, require_file: bool) -> Res<Url> {
    let mut found = n.children().filter(|v| tag(*v, "BaseURL"));
    let Some(node) = found.next() else {
        return if require_file {
            Err(BAD.into())
        } else {
            Ok(base.clone())
        };
    };
    if found.next().is_some() || node.children().any(|child| child.is_element()) {
        return Err(BAD.into());
    }
    let link = resolve_part(base, node.text().unwrap_or("").trim())?;
    if require_file {
        let ext = crate::types::ext(link.path()).to_ascii_lowercase();
        if link == *base || !matches!(ext.as_str(), "mp4" | "m4v" | "m4a") {
            return Err(BAD.into());
        }
    } else if !link.path().ends_with('/') {
        return Err(BAD.into());
    }
    Ok(link)
}
struct Stream {
    address: Url,
    height: u16,
    rate: u64,
}
struct Chosen {
    first: Url,
    second: Option<Url>,
    title: String,
    label: String,
}
fn parse(base: &Url, xml: &str, quality: u8) -> Res<Chosen> {
    if !route(base) || xml.len() > 4 * 1024 * 1024 || quality > AUDIO || xml.contains("<!DOCTYPE") {
        return Err(BAD.into());
    }
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 40_000,
            entity_resolver: None,
        },
    )
    .map_err(|_| BAD)?;
    let root = doc.root_element();
    if !tag(root, "MPD") || root.attribute("type").unwrap_or("static") != "static" {
        return Err(LIMIT.into());
    }
    if root.descendants().filter(Node::is_element).any(|n| {
        matches!(
            n.tag_name().name(),
            "ContentProtection"
                | "SegmentList"
                | "SegmentTemplate"
                | "SegmentTimeline"
                | "Location"
                | "PatchLocation"
                | "ContentSteering"
                | "EventStream"
                | "SubRepresentation"
                | "Preselection"
        ) || n.attributes().any(|a| {
            matches!(
                a.name(),
                "href" | "sourceURL" | "base" | "default_KID" | "keyUri" | "availabilityTimeOffset"
            )
        })
    }) {
        return Err(LIMIT.into());
    }
    let mut periods = root.children().filter(|v| tag(*v, "Period"));
    let period = periods.next().ok_or(BAD)?;
    if periods.next().is_some()
        || !matches!(
            period.attribute("start"),
            None | Some("PT0S" | "PT0.0S" | "PT0.00S" | "PT0.000S")
        )
    {
        return Err(LIMIT.into());
    }
    let here = scope(period, &scope(root, base, false)?, false)?;
    let mut videos = Vec::new();
    let mut sounds = Vec::new();
    let mut audio_sets = 0usize;
    let mut has_video = false;
    for set in period.children().filter(|n| tag(*n, "AdaptationSet")) {
        let kind = set.attribute("contentType").unwrap_or_default();
        if matches!(kind, "text" | "image") {
            continue;
        }
        let parent = scope(set, &here, false)?;
        let before = sounds.len();
        for rep in set.children().filter(|n| tag(*n, "Representation")) {
            let field = |k: &str| rep.attribute(k).or_else(|| set.attribute(k));
            let mime = field("mimeType").unwrap_or("");
            has_video |= mime.starts_with("video/") || kind == "video";
            let rate = field("bandwidth")
                .unwrap_or("0")
                .parse::<u64>()
                .map_err(|_| BAD)?;
            let codecs = field("codecs").unwrap_or("").to_ascii_lowercase();
            if codecs.contains("encv") || codecs.contains("enca") {
                return Err(LIMIT.into());
            }
            if mime == "video/mp4" && kind != "audio" {
                let height = field("height")
                    .and_then(|v| v.parse::<u16>().ok())
                    .filter(|v| *v > 0)
                    .ok_or(BAD)?;
                if codecs.contains(',') {
                    return Err(BAD.into());
                }
                videos.push(Stream {
                    address: scope(rep, &parent, true)?,
                    height,
                    rate,
                });
            } else if mime == "audio/mp4" && kind != "video" {
                if !codecs.is_empty() && !codecs.starts_with("mp4a") {
                    continue;
                }
                sounds.push(Stream {
                    address: scope(rep, &parent, true)?,
                    height: 0,
                    rate,
                });
            }
            if sounds.len() + videos.len() > 512 {
                return Err(BAD.into());
            }
        }
        if sounds.len() > before {
            audio_sets += 1;
        }
    }
    if audio_sets > 1 {
        return Err("DASH offers multiple audio groups. Choose a direct track instead.".into());
    }
    let sound = sounds.into_iter().max_by_key(|s| s.rate);
    let preferred = root
        .children()
        .filter(|n| tag(*n, "ProgramInformation"))
        .flat_map(|n| n.children())
        .find(|n| tag(*n, "Title"))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| plugins::clean_part(s));
    let path_name = http::guess(base);
    let default = path_name.rsplit_once('.').map(|v| v.0).unwrap_or("DASH");
    let reddit_title = reddit_id(base).map(|id| format!("Reddit {id}"));
    let title = preferred
        .or(reddit_title.as_deref())
        .unwrap_or(default)
        .chars()
        .take(105)
        .collect::<String>();
    if quality != AUDIO && videos.is_empty() && has_video {
        return Err(BAD.into());
    }
    if quality == AUDIO || videos.is_empty() {
        let audio = sound.ok_or("DASH has no compatible audio track.")?;
        return Ok(Chosen {
            first: audio.address,
            second: None,
            title: http::clean(&format!("{title}.m4a")),
            label: "DASH · M4A audio".into(),
        });
    }
    let limit = hosts::height_limit(quality).unwrap_or(u16::MAX);
    let video = videos
        .into_iter()
        .filter(|v| v.height <= limit)
        .max_by_key(|v| (v.height, v.rate))
        .ok_or("No DASH video fits this limit. Change Quality.")?;
    let audio = sound.ok_or("No separate audio track. Use a direct file to avoid losing sound.")?;
    if video.address == audio.address {
        return Err("DASH listed the same file for video and sound. No tracks were saved.".into());
    }
    let label = format!("DASH · {}p · MP4 + M4A", video.height);
    Ok(Chosen {
        first: video.address,
        second: Some(audio.address),
        title: http::clean(&format!("{title}.mp4")),
        label,
    })
}
fn read(u: &Url, p: &Progress, quality: u8) -> Res<Chosen> {
    let manifest = reddit_manifest(u);
    let source = manifest.as_ref().unwrap_or(u);
    let (here, xml) = plugins::body(
        "DASH",
        source,
        p,
        |v| v.origin() == source.origin() && route(v) && reddit_id(v) == reddit_id(source),
        None,
    )?;
    plugins::check(p)?;
    parse(&here, &xml, quality)
}
pub(crate) fn inspect(u: &Url, p: &Progress, q: u8) -> Res<Found> {
    read(u, p, q).map(|v| Found::Single(v.title))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Res<Plan> {
    let plan = read(u, p, j.yt_quality)?;
    *p.video_format.lock().unwrap() = plan.label;
    let Plan::One(job) = hosts::only(j, plan.first.as_str(), &plan.title)? else {
        return Err(BAD.into());
    };
    if let Some(other) = plan.second {
        Ok(Plan::Tracks(job, other.into()))
    } else {
        Ok(Plan::One(job))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MPD: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static">
      <ProgramInformation><Title>Test story</Title></ProgramInformation>
      <Period start="PT0S"><BaseURL>content/</BaseURL>
        <AdaptationSet mimeType="video/mp4" codecs="avc1.4d401f">
          <Representation bandwidth="1200" height="720"><BaseURL>HD.mp4</BaseURL><SegmentBase indexRange="500-899"><Initialization range="0-499"/></SegmentBase></Representation>
          <Representation bandwidth="3600" height="1080"><BaseURL>FHD.mp4</BaseURL></Representation>
        </AdaptationSet>
        <AdaptationSet contentType="audio">
          <Representation mimeType="audio/mp4" bandwidth="128"><BaseURL>stereo.m4a</BaseURL></Representation>
        </AdaptationSet>
    </Period></MPD>"#;
    fn base() -> Url {
        http::parse("https://cdn.example.org/title/show.mpd").unwrap()
    }
    #[test]
    fn only_complete_public_tracks_within_height_limit() {
        let top = parse(&base(), MPD, 0).unwrap();
        assert_eq!(top.first.path(), "/title/content/FHD.mp4");
        assert_eq!(top.second.unwrap().path(), "/title/content/stereo.m4a");
        let capped = parse(&base(), MPD, 5).unwrap();
        assert_eq!(capped.first.path(), "/title/content/HD.mp4");
        assert_eq!(capped.title, "Test story.mp4");
        assert!(parse(&base(), MPD, 7).is_err());
        let music = parse(&base(), MPD, 8).unwrap();
        assert!(music.second.is_none());
        assert_eq!(music.title, "Test story.m4a");
    }
    #[test]
    fn identical_audio_and_video_must_not_be_combined() {
        let data = MPD.replace("stereo.m4a", "FHD.mp4");
        assert!(parse(&base(), &data, 0)
            .err()
            .unwrap()
            .contains("same file"));
    }
    #[test]
    fn unsafe_or_unsupported_manifests_do_not_fall_through() {
        for value in [
            "<ContentProtection/>",
            "<Location>https://example.net</Location>",
            "<SegmentTemplate/>",
            "<SegmentList/>",
            "<SegmentTimeline/>",
            "<Period/>",
            "<Initialization sourceURL=\"external.m4s\"/>",
            "<BaseURL>https://example.net/</BaseURL>",
        ] {
            let changed = MPD.replace("<Period start=", &format!("{value}<Period start="));
            assert!(parse(&base(), &changed, 0).is_err(), "{value}");
        }
        for link in [
            "//other.example.org/base.mp4",
            "http://cdn.example.org/video.mp4",
            "http://127.0.0.1/x.mp4",
            "x.m4s",
            "video.mp4#bad",
            "https://guest:pass@cdn.example.org/a.mp4",
            "fake.html",
        ] {
            assert!(
                parse(&base(), &MPD.replace("HD.mp4", link), 0).is_err(),
                "{link}"
            )
        }
        assert!(parse(&base(), &MPD.replace("static", "dynamic"), 0).is_err());
        assert!(parse(&base(), &format!("<!DOCTYPE MPD>{MPD}"), 0).is_err());
        assert!(parse(&base(), &MPD.replace("PT0S", "PT5S"), 0).is_err());
        assert!(parse(&base(), &MPD.replace("audio/mp4", "audio/webm"), 0).is_err());
        assert!(parse(&base(), &MPD.replace("video/mp4", "video/webm"), 0).is_err());
    }
}
