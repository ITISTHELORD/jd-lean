//! Public, single-page video adapters. Rust owns routing, destination validation,
//! output naming, pause, chunks and transfer. The verified local extractor can
//! return metadata only. It never receives cookies for these services.
use crate::{
    hosts::{self, Plan},
    library::Res,
    plugins::{self, slug},
    transfer::{Job, Progress},
    transport as http,
};
use serde_json::Value;
use url::Url;
pub(crate) struct Clip {
    pub(crate) name: &'static str,
    key: &'static str,
    url: String,
    cdns: &'static [&'static str],
    id: Option<String>,
}
impl Clip {
    fn audio(&self) -> bool {
        matches!(
            self.key,
            "Vocaroo" | "Bandcamp" | "Soundcloud" | "ReverbNation" | "Audiomack" | "Mixcloud"
        )
    }
    fn formats(&self) -> &'static str {
        if self.audio() {
            "ba[ext=mp3][protocol=https]/ba[ext=m4a][protocol=https]/ba[ext=ogg][protocol=https]/ba[ext=opus][protocol=https]"
        } else {
            "b[ext=mp4][protocol=https]"
        }
    }
}
fn single_id(u: &Url, name: &str) -> Option<String> {
    let mut keys = u.query_pairs().filter(|(k, _)| k == name);
    let id = keys.next()?.1.into_owned();
    if keys.next().is_some() || !simple(&id) {
        return None;
    }
    Some(id)
}
fn band(sub: &str) -> bool {
    sub.len() <= 63
        && sub.len() >= 2
        && !sub.starts_with('-')
        && !sub.ends_with('-')
        && sub != "www"
        && !sub.contains('.')
        && sub.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}
fn digits(s: &str) -> bool {
    !s.is_empty() && s.len() <= 25 && s.bytes().all(|c| c.is_ascii_digit())
}
fn simple(s: &str) -> bool {
    slug(s) && s.len() >= 3
}
fn valid_title(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 240
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        && !matches!(s, "." | "..")
}
pub(crate) fn imdb_clip(base: &Url, u: &Url) -> Option<Url> {
    if !plugins::safe(u) || !matches!(u.host_str()?, "www.imdb.com" | "m.imdb.com" | "imdb.com") {
        return None;
    }
    let mut parent = base.path().trim_matches('/').split('/');
    let actor = parent.next()?;
    let key = parent.next()?;
    let child = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    if child.get(0..2) != Some(&[actor, key][..]) {
        return None;
    }
    let id = imdb_id(&child)?;
    http::parse(&format!("https://www.imdb.com/video/{id}/")).ok()
}
fn imdb_id<'a>(parts: &[&'a str]) -> Option<&'a str> {
    let id = match parts {
        ["video" | "videoplayer", id]
        | ["video", id, "embed"]
        | ["video" | "videoplayer", "imdb" | "screenplay" | "trailer" | "studio", id] => *id,
        ["title", title, "video" | "videoplayer", id]
            if title.strip_prefix("tt").is_some_and(digits) =>
        {
            *id
        }
        ["list", list, "video" | "videoplayer", id]
            if list.strip_prefix("ls").is_some_and(digits) =>
        {
            *id
        }
        _ => return None,
    };
    (id.len() <= 24 && id.strip_prefix("vi").is_some_and(digits)).then_some(id)
}
pub(crate) fn route(u: &Url) -> Option<Clip> {
    if !plugins::safe(u) {
        return None;
    }
    let h = u.host_str()?;
    let domain = h.strip_prefix("www.").unwrap_or(h);
    let path = u.path().trim_matches('/');
    let parts: Vec<_> = path.split('/').collect();
    let make = |name, key, url, cdns: &'static [&'static str], id: Option<&str>| {
        Some(Clip {
            name,
            key,
            url,
            cdns,
            id: id.map(str::to_string),
        })
    };
    match (domain, parts.as_slice()) {
        ("redgifs.com", ["watch" | "ifr" | "embed", id]) if simple(id) => {
            let v = id.to_ascii_lowercase();
            make(
                "RedGIFs",
                "RedGifs",
                format!("https://www.redgifs.com/watch/{v}"),
                &["redgifs.com"],
                Some(&v),
            )
        }
        ("streamable.com", [id] | ["e", id] | ["s", id]) if simple(id) => make(
            "Streamable",
            "Streamable",
            format!("https://streamable.com/{id}"),
            &["streamable.com", "streamablecdn.com"],
            Some(id),
        ),
        ("bitchute.com", ["video" | "embed", id]) if simple(id) => make(
            "BitChute",
            "BitChute",
            format!("https://www.bitchute.com/video/{id}/"),
            &["bitchute.com"],
            Some(id),
        ),
        ("coub.com", ["view" | "embed", id]) if simple(id) => make(
            "Coub",
            "Coub",
            format!("https://coub.com/view/{id}"),
            &["coub.com"],
            Some(id),
        ),
        ("imdb.com" | "m.imdb.com", path) if imdb_id(path).is_some() => {
            let id = imdb_id(path)?;
            make(
                "IMDb",
                "Imdb",
                format!("https://www.imdb.com/video/{id}/"),
                &[
                    "imdb.com",
                    "media-imdb.com",
                    "amazon.com",
                    "media-amazon.com",
                ],
                None,
            )
        }
        ("rumble.com", [slug])
            if slug.starts_with('v') && slug.ends_with(".html") && valid_title(slug) =>
        {
            make(
                "Rumble",
                "Rumble",
                format!("https://rumble.com/{slug}"),
                &["rumble.com", "rmbl.ws"],
                None,
            )
        }
        ("rumble.com", ["embed", id]) if simple(id) => make(
            "Rumble",
            "RumbleEmbed",
            format!("https://rumble.com/embed/{id}/"),
            &["rumble.com", "rmbl.ws"],
            Some(id),
        ),
        ("tiktok.com", [user, "video", id])
            if user.strip_prefix('@').is_some_and(valid_title) && digits(id) =>
        {
            make(
                "TikTok",
                "TikTok",
                format!("https://www.tiktok.com/{path}"),
                &[
                    "tiktok.com",
                    "tiktokcdn.com",
                    "tiktokcdn-eu.com",
                    "tiktokcdn-us.com",
                    "tiktokv.com",
                    "byteoversea.com",
                ],
                Some(id),
            )
        }
        ("clips.twitch.tv", [id]) | ("twitch.tv", [_, "clip", id]) if simple(id) => make(
            "Twitch clips",
            "TwitchClips",
            format!("https://clips.twitch.tv/{id}"),
            &[
                "twitch.tv",
                "twitchcdn.net",
                "ttvnw.net",
                "twitchsvc.net",
                "clips-media-assets2.twitch.tv",
            ],
            None,
        ),
        ("kick.com", [_, "clips", id]) if simple(id) && parts.first().is_some_and(|s| slug(s)) => {
            make(
                "Kick clips",
                "KickClip",
                format!("https://kick.com/{path}"),
                &["kick.com", "kickcdn.com"],
                None,
            )
        }
        ("ok.ru" | "odnoklassniki.ru", ["video" | "videoembed", id]) if digits(id) => make(
            "OK.ru",
            "Odnoklassniki",
            format!("https://ok.ru/video/{id}"),
            &["ok.ru", "mycdn.me", "okcdn.ru"],
            Some(id),
        ),
        ("vk.com" | "vkvideo.ru", [v])
            if v.strip_prefix("video").is_some_and(|s| {
                s.split_once('_')
                    .is_some_and(|(owner, id)| digits(owner.trim_start_matches('-')) && digits(id))
            }) =>
        {
            make(
                "VK Video",
                "VK",
                format!("https://vk.com/{v}"),
                &[
                    "vk.com",
                    "vkuser.net",
                    "vk-cdn.net",
                    "userapi.com",
                    "vkvideo.ru",
                ],
                None,
            )
        }
        ("9gag.com", ["gag", id]) if simple(id) => make(
            "9GAG",
            "NineGag",
            format!("https://9gag.com/gag/{id}"),
            &["9gag.com", "9cache.com"],
            Some(id),
        ),
        ("newgrounds.com", ["portal", "view", id]) if digits(id) => make(
            "Newgrounds",
            "Newgrounds",
            format!("https://www.newgrounds.com/portal/view/{id}"),
            &["newgrounds.com", "ngfiles.com"],
            Some(id),
        ),
        ("flickr.com", ["photos", user, id])
            if valid_title(&user.replace('@', "_")) && digits(id) =>
        {
            make(
                "Flickr",
                "Flickr",
                format!("https://www.flickr.com/photos/{user}/{id}/"),
                &["flickr.com", "staticflickr.com"],
                Some(id),
            )
        }
        ("x.com" | "twitter.com", [user, "status", id]) if slug(user) && digits(id) => make(
            "X / Twitter",
            "Twitter",
            format!("https://x.com/{user}/status/{id}"),
            &["twimg.com"],
            None,
        ),
        ("xhamster.com", ["videos", v]) if valid_title(v) => make(
            "xHamster",
            "XHamster",
            format!("https://xhamster.com/videos/{v}"),
            &["xhcdn.com", "xhamster.com"],
            None,
        ),
        ("xvideos.com", [id, label])
            if id
                .strip_prefix("video")
                .is_some_and(|tail| simple(tail.trim_start_matches('.')))
                && valid_title(label) =>
        {
            make(
                "XVideos",
                "XVideos",
                format!("https://www.xvideos.com/{path}"),
                &["xvideos-cdn.com", "xvideos.com", "xv-cdn.net"],
                None,
            )
        }
        ("eporner.com", [id, label])
            if id.starts_with("video-") && slug(id) && valid_title(label) =>
        {
            make(
                "Eporner",
                "Eporner",
                format!("https://www.eporner.com/{path}/"),
                &["eporner.com"],
                None,
            )
        }
        ("xnxx.com", [v, label])
            if v.strip_prefix("video-").is_some_and(simple) && valid_title(label) =>
        {
            make(
                "XNXX",
                "XNXX",
                format!("https://www.xnxx.com/{path}"),
                &["xnxx.com", "xnxx-cdn.com"],
                None,
            )
        }
        ("txxx.com", ["videos", id, label]) if digits(id) && valid_title(label) => make(
            "Txxx",
            "Txxx",
            format!("https://txxx.com/{path}/"),
            &["txxx.com", "txxx.tube"],
            Some(id),
        ),
        ("facebook.com" | "m.facebook.com", ["watch"]) => {
            let id = single_id(u, "v")?;
            if !digits(&id) {
                return None;
            }
            make(
                "Facebook",
                "Facebook",
                format!("https://www.facebook.com/watch/?v={id}"),
                &["fbcdn.net", "facebook.com"],
                Some(&id),
            )
        }
        ("facebook.com" | "m.facebook.com", ["reel", id] | [_, "videos", id]) if digits(id) => {
            make(
                "Facebook",
                "Facebook",
                format!("https://www.facebook.com/watch/?v={id}"),
                &["fbcdn.net", "facebook.com"],
                Some(id),
            )
        }
        ("instagram.com", ["reel" | "p" | "tv", id]) if simple(id) => make(
            "Instagram",
            "Instagram",
            format!("https://www.instagram.com/{path}/"),
            &["cdninstagram.com", "fbcdn.net"],
            None,
        ),
        ("bilibili.com", ["video", id])
            if id.strip_prefix("av").is_some_and(digits)
                || id.strip_prefix("BV").is_some_and(simple) =>
        {
            make(
                "Bilibili",
                "BiliBili",
                format!("https://www.bilibili.com/video/{id}"),
                &["bilivideo.com", "bilivideo.cn", "biliapi.net"],
                None,
            )
        }
        ("videa.hu", ["videok", category, label]) if slug(category) && valid_title(label) => make(
            "Videa",
            "Videa",
            format!("https://videa.hu/{path}"),
            &["videa.hu", "videa-cdn.hu"],
            None,
        ),
        ("ted.com", ["talks", id]) if slug(id) => make(
            "TED",
            "TedTalk",
            format!("https://www.ted.com/talks/{id}"),
            &["ted.com", "tedcdn.com"],
            None,
        ),
        ("fast.wistia.net" | "fast.wistia.com", ["embed", "iframe", id]) if simple(id) => make(
            "Wistia",
            "Wistia",
            format!("https://fast.wistia.net/embed/iframe/{id}"),
            &["wistia.com", "wistia.net"],
            Some(id),
        ),
        ("play.vidyard.com", [id]) if simple(id) => make(
            "Vidyard",
            "Vidyard",
            format!("https://play.vidyard.com/{id}"),
            &["vidyard.com", "vidyardcdn.com"],
            None,
        ),
        ("videopress.com", ["v" | "embed", id]) if simple(id) => make(
            "VideoPress",
            "VideoPress",
            format!("https://videopress.com/v/{id}"),
            &["videopress.com", "wordpress.com"],
            Some(id),
        ),
        (
            "peertube.tv" | "framatube.org" | "video.blender.org" | "tilvids.com" | "diode.zone",
            ["w", id] | ["videos", "watch" | "embed", id],
        ) if simple(id) => make(
            "PeerTube",
            "PeerTube",
            format!("https://{domain}/{path}"),
            &[
                "peertube.tv",
                "framatube.org",
                "video.blender.org",
                "tilvids.com",
                "diode.zone",
            ],
            None,
        ),
        ("pornhub.com" | "pornhub.org", ["view_video.php"]) => {
            let id = single_id(u, "viewkey")?;
            make(
                "PornHub",
                "PornHub",
                format!("https://www.{domain}/view_video.php?viewkey={id}"),
                &["phncdn.com", "pornhub.com", "pornhub.org"],
                Some(&id),
            )
        }
        ("tnaflix.com", [cat, label, id])
            if valid_title(cat)
                && label.len() <= 360
                && id.strip_prefix("video").is_some_and(digits)
                && percent_encoding::percent_decode_str(label)
                    .decode_utf8()
                    .is_ok_and(|t| plugins::clean_part(&t) && !t.contains(['?', '#', '%'])) =>
        {
            make(
                "TNAFlix",
                "TNAFlix",
                format!("https://www.tnaflix.com/{path}"),
                &["tnaflix.com", "tnaflix-cdn.com", "moviefap.com"],
                None,
            )
        }
        ("vocaroo.com" | "voca.ro", [id]) if simple(id) => make(
            "Vocaroo",
            "Vocaroo",
            format!("https://vocaroo.com/{id}"),
            &["vocaroo.com", "vocaroo.net"],
            Some(id),
        ),
        ("soundcloud.com" | "m.soundcloud.com", [user, track])
            if slug(user)
                && slug(track)
                && !matches!(
                    *user,
                    "search"
                        | "stream"
                        | "discover"
                        | "you"
                        | "popular"
                        | "stations"
                        | "tags"
                        | "upload"
                        | "settings"
                        | "login"
                        | "pages"
                )
                && !matches!(
                    *track,
                    "albums"
                        | "sets"
                        | "likes"
                        | "tracks"
                        | "reposts"
                        | "popular-tracks"
                        | "followers"
                        | "following"
                ) =>
        {
            make(
                "SoundCloud",
                "Soundcloud",
                format!("https://soundcloud.com/{user}/{track}"),
                &["sndcdn.com", "soundcloud.com"],
                None,
            )
        }
        (host, ["track", id])
            if host.strip_suffix(".bandcamp.com").is_some_and(band) && simple(id) =>
        {
            make(
                "Bandcamp",
                "Bandcamp",
                format!("https://{host}/track/{id}"),
                &["bcbits.com", "bandcamp.com"],
                None,
            )
        }
        ("reverbnation.com", [user, "song", id])
            if slug(user) && valid_title(id) && id.split('-').next().is_some_and(digits) =>
        {
            make(
                "ReverbNation",
                "ReverbNation",
                format!("https://www.reverbnation.com/{path}"),
                &["reverbnation.com"],
                None,
            )
        }
        ("audiomack.com", [user, "song", id]) if slug(user) && simple(id) => make(
            "Audiomack",
            "Audiomack",
            format!("https://audiomack.com/{path}"),
            &["audiomack.com", "audiomack.net"],
            None,
        ),
        ("mixcloud.com", [user, id])
            if slug(user)
                && simple(id)
                && !matches!(
                    *user,
                    "live" | "discover" | "settings" | "search" | "categories"
                )
                && !matches!(
                    *id,
                    "playlists" | "favorites" | "uploads" | "followers" | "following"
                ) =>
        {
            make(
                "Mixcloud",
                "Mixcloud",
                format!("https://www.mixcloud.com/{path}/"),
                &["mixcloud.com", "mixcloud.net"],
                None,
            )
        }
        _ => None,
    }
}
const BAD: &str = "No matching public file. Try a direct link or check the original page.";
fn parse(page: &Clip, s: &str) -> Res<(String, String)> {
    let mut lines = s.lines();
    let mut read = || -> Res<String> {
        serde_json::from_str::<String>(lines.next().ok_or(BAD)?).map_err(|_| BAD.into())
    };
    let extractor = read()?;
    let id = read()?;
    let title = read()?;
    let url = http::parse(&read()?)?;
    let ext = read()?;
    let protocol = read()?;
    let drm: Value = serde_json::from_str(lines.next().ok_or(BAD)?).map_err(|_| BAD)?;
    let playable = if page.audio() {
        matches!(ext.as_str(), "mp3" | "m4a" | "ogg" | "opus")
    } else {
        ext == "mp4"
    };
    if page.key == "PeerTube" && http::parse(&page.url)?.origin() != url.origin() {
        return Err(BAD.into());
    }
    if !extractor.eq_ignore_ascii_case(page.key)
        || id.is_empty()
        || id == "NA"
        || page
            .id
            .as_ref()
            .is_some_and(|v| !v.eq_ignore_ascii_case(&id))
        || title.trim().is_empty()
        || title == "NA"
        || !playable
        || protocol != "https"
        || (!drm.is_null() && drm != false && drm != "NA")
        || lines.next().is_some()
        || !plugins::safe(&url)
        || !page
            .cdns
            .iter()
            .any(|d| plugins::at(url.host_str().unwrap_or_default(), d))
    {
        return Err(BAD.into());
    }
    let name = crate::names::video_name(&title);
    let suffix = format!(".{ext}");
    let base = name.strip_suffix(&suffix).unwrap_or(&name);
    Ok((
        url.into(),
        http::clean(&format!(
            "{}{suffix}",
            base.chars().take(105).collect::<String>()
        )),
    ))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let page = route(u)?;
    Some((|| {
        let result = hosts::media_metadata(
            p,
            None,
            &[
                "--no-playlist",
                "--no-warnings",
                "-f",
                page.formats(),
                "--print",
                "%(extractor_key)j",
                "--print",
                "%(id)j",
                "--print",
                "%(title)j",
                "--print",
                "%(url)j",
                "--print",
                "%(ext)j",
                "--print",
                "%(protocol)j",
                "--print",
                "%(has_drm)j",
                "--",
                &page.url,
            ],
            32768,
        )
        .map_err(|e| {
            if e == "Paused" || e.contains("media-tools") || e.contains("verification failed") {
                e
            } else {
                format!("{} · {BAD}", page.name)
            }
        })?;
        let (file, name) = parse(&page, &result)?;
        hosts::only(j, &file, &name)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adapter_contracts() {
        for raw in [
            "redgifs.com/ifr/DemoClip",
            "streamable.com/e/abc123",
            "bitchute.com/video/demo123",
            "coub.com/view/abc",
            "imdb.com/video/vi123",
            "imdb.com/videoplayer/vi123",
            "imdb.com/video/screenplay/vi123",
            "m.imdb.com/list/ls123456789/videoplayer/vi123",
            "imdb.com/title/tt12345/video/vi123",
            "imdb.com/video/vi123/embed",
            "rumble.com/v123-example.html",
            "rumble.com/embed/demo/",
            "tiktok.com/@demo/video/321",
            "clips.twitch.tv/demo",
            "twitch.tv/demo/clip/example",
            "kick.com/demo/clips/demo",
            "ok.ru/video/321",
            "vkvideo.ru/video-1_2",
            "9gag.com/gag/demo",
            "newgrounds.com/portal/view/123",
            "flickr.com/photos/123@N01/222/",
            "x.com/demo/status/321",
            "xhamster.com/videos/test-abc",
            "xvideos.com/video123/example",
            "tnaflix.com/test/sample/video123",
            "eporner.com/video-abc/sample/",
            "xnxx.com/video-abc/fixture",
            "txxx.com/videos/123/fixture/",
        ] {
            let u = http::parse(&format!("https://{raw}?tracking=off")).unwrap();
            let page = route(&u).unwrap_or_else(|| panic!("{raw}"));
            assert!(!page.url.contains('?'));
            let url = format!("https://cdn.{}/file.mp4", page.cdns[0]);
            let mock = format!(
                "\"{}\"\n\"{}\"\n\"Sample\"\n\"{url}\"\n\"mp4\"\n\"https\"\nfalse",
                page.key,
                page.id.as_deref().unwrap_or("test")
            );
            assert_eq!(parse(&page, &mock).unwrap().1, "Sample.mp4");
            for bad in [
                mock.replace("false", "true"),
                mock.replace(&url, "https://127.0.0.1/mock"),
                mock.replace(&url, "https://unrelated.example/file.mp4"),
                mock.replace("https://", "http://"),
                mock.replace("\"https\"", "\"m3u8\""),
                mock.replace(&format!("\"{}\"", page.key), "\"Generic\""),
            ] {
                assert!(parse(&page, &bad).is_err());
            }
        }
        for u in [
            "https://streamable.com/abc/def",
            "https://redgifs.com.evil.example/watch/demo",
            "https://tiktok.com/@example/video/notid",
            "https://youtube.com/watch?v=abcdefghijk",
            "https://streamable.com:400/aBc",
        ] {
            assert!(route(&http::parse(u).unwrap()).is_none());
        }
    }
    #[test]
    fn audio_and_video_never_share_credentials_or_destinations() {
        for value in [
            "facebook.com/watch/?v=123456",
            "facebook.com/reel/12345",
            "instagram.com/reel/demo123/",
            "bilibili.com/video/BV123456",
            "ted.com/talks/demo",
            "fast.wistia.net/embed/iframe/abcdef",
            "play.vidyard.com/sample",
            "videopress.com/v/abc123",
            "video.blender.org/w/example",
            "videa.hu/videok/demo/demo-1",
            "pornhub.com/view_video.php?viewkey=Example123",
            "voca.ro/demo123",
            "soundcloud.com/sample/example",
            "demo.bandcamp.com/track/sample",
            "reverbnation.com/test/song/123-fixture",
            "audiomack.com/sample/song/upload",
            "mixcloud.com/fixture/sample/",
        ] {
            let mut u = http::parse(&format!("https://{value}")).unwrap();
            u.query_pairs_mut().append_pair("unused", "private");
            let page = route(&u).unwrap_or_else(|| panic!("{value}"));
            assert!(!page.url.contains("unused") && !page.url.contains("private"));
            let url = if page.key == "PeerTube" {
                "https://video.blender.org/files/test.mp4".into()
            } else {
                format!("https://media.{}/sample", page.cdns[0])
            };
            let ext = if page.audio() { "mp3" } else { "mp4" };
            let mock = format!(
                "\"{}\"\n\"{}\"\n\"Fixture\"\n\"{url}\"\n\"{ext}\"\n\"https\"\nfalse",
                page.key,
                page.id.as_deref().unwrap_or("test")
            );
            assert_eq!(parse(&page, &mock).unwrap().1, format!("Fixture.{ext}"));
            assert!(parse(&page, &mock.replace(&url, "https://other.invalid/file")).is_err());
            assert!(parse(&page, &mock.replace(&format!("\"{ext}\""), "\"exe\"")).is_err());
        }
        for raw in [
            "https://facebook.com/watch?v=123&v=124",
            "https://www.bandcamp.com/track/item",
            "https://soundcloud.com/user/sets",
            "https://soundcloud.com/user/name/secret",
            "https://unrelated.invalid/w/123456",
            "https://instagram.com/accounts/login/",
        ] {
            assert!(route(&http::parse(raw).unwrap()).is_none());
        }
    }
}
