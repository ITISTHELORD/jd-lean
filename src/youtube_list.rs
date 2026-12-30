//! Manual paging for YouTube lists and explicit channel tabs.
//! Keep the page marker local. The helper receives a newly built canonical URL.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    plugins,
    transfer::Progress,
    transport as http,
};
use url::Url;
const PAGE: usize = 500;
const LAST: usize = 200;
const MARKER: &str = "jdlean_page";

#[derive(Clone, Debug)]
pub(crate) struct Collection {
    base: String,
    number: usize,
    channel: bool,
}
fn safe_handle(input: &str) -> bool {
    let count = input.chars().count();
    (1..=100).contains(&count)
        && input.chars().any(|c| c.is_alphanumeric())
        && input
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !input.contains("..")
}
fn series(u: &Url) -> Option<String> {
    if !matches!(
        u.host_str()?,
        "www.youtube.com" | "youtube.com" | "m.youtube.com" | "music.youtube.com"
    ) {
        return None;
    }
    let path = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let (a, t) = match path.as_slice() {
        [handle, rest @ ..] if handle.starts_with('@') => {
            let name = percent_encoding::percent_decode_str(&handle[1..])
                .decode_utf8()
                .ok()?;
            if !safe_handle(&name) {
                return None;
            }
            (format!("@{name}"), rest)
        }
        [prefix @ ("channel" | "user" | "c"), name, rest @ ..] if safe_handle(name) => {
            if *prefix == "channel"
                && !(name.starts_with("UC") && name.len() == 24 && plugins::slug(name))
            {
                return None;
            }
            (format!("{prefix}/{name}"), rest)
        }
        _ => return None,
    };
    let section = match t {
        [] => "videos",
        [tag @ ("videos" | "shorts" | "streams")] => tag,
        _ => return None,
    };
    http::parse(&format!("https://www.youtube.com/{a}/{section}"))
        .ok()
        .map(String::from)
}
pub(crate) fn collection(u: &Url) -> Option<Collection> {
    if !plugins::safe(u)
        || (!plugins::at(u.host_str()?, "youtube.com") && hosts::playlist_id(u).is_none())
    {
        return None;
    }
    let (base, channel) = if let Some(id) = hosts::playlist_id(u) {
        (format!("https://www.youtube.com/playlist?list={id}"), false)
    } else {
        (series(u)?, true)
    };
    let mut keys = u
        .query_pairs()
        .filter_map(|(k, v)| (k == MARKER).then_some(v));
    let number = match keys.next() {
        None => 1,
        Some(p) if p.len() <= 3 && p.bytes().all(|n| n.is_ascii_digit()) => {
            p.parse::<usize>().ok()?
        }
        _ => return None,
    };
    if keys.next().is_some() || !(1..=LAST).contains(&number) {
        return None;
    }
    Some(Collection {
        base,
        number,
        channel,
    })
}
impl Collection {
    fn first(&self) -> usize {
        1 + PAGE * (self.number - 1)
    }
    pub(crate) fn initial_name(&self) -> String {
        let kind = if self.channel { "channel" } else { "playlist" };
        format!(
            "YouTube {kind} · {}–{} · Expand",
            self.first(),
            self.first() + PAGE - 1
        )
    }
    fn parse(&self, raw: &str) -> Res<Vec<Seed>> {
        let lines: Vec<_> = raw.lines().take(3 * (PAGE + 1) + 1).collect();
        if lines.len() > 3 * (PAGE + 1) || !lines.len().is_multiple_of(3) {
            return Err("YouTube returned a partial page. The source link was kept.".into());
        }
        let more = lines.len() > 3 * PAGE;
        let batch = lines[..lines.len().min(3 * PAGE)].join("\n");
        let mut rows = hosts::playlist(&batch, more)?;
        if more {
            if self.number == LAST {
                return Err(
                    "The channel exceeds the supported page limit. Use a smaller playlist.".into(),
                );
            }
            let mut u = http::parse(&self.base)?;
            u.query_pairs_mut()
                .append_pair(MARKER, &(self.number + 1).to_string());
            let next = collection(&u).ok_or("YouTube page could not be prepared.")?;
            let group = rows.first().map_or("YouTube", |r| r.package.as_str());
            rows.push(Seed::new(u.as_str(), &next.initial_name(), group));
        }
        Ok(rows)
    }
    pub(crate) fn inspect(&self, p: &Progress, jar: Option<&str>) -> Res<Plan> {
        plugins::check(p)?;
        let range = format!("{}:{}", self.first(), self.first() + PAGE);
        let load = |file| {
            hosts::media_metadata(
                p,
                file,
                &[
                    "--flat-playlist",
                    "--lazy-playlist",
                    "--playlist-items",
                    &range,
                    "--print",
                    "%(id)j",
                    "--print",
                    "%(title)j",
                    "--print",
                    "%(playlist_title)j",
                    "--",
                    &self.base,
                ],
                2_000_000,
            )
        };
        // Keep a configured profile for private playlists. Channel checks are public only.
        let raw = load(if self.channel { None } else { jar })?;
        plugins::check(p)?;
        self.parse(&raw).map(Plan::Many)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn get(s: &str) -> Option<Collection> {
        http::parse(s).ok().and_then(|u| collection(&u))
    }
    #[test]
    fn channels_are_scoped_and_strip_nonessential_data() {
        for raw in [
            "https://www.youtube.com/@Demo",
            "https://youtube.com/@Demo/videos?view=1",
            "https://m.youtube.com/@Demo/videos/?ref=share",
        ] {
            let u = get(raw).unwrap();
            assert!(u.channel);
            assert_eq!(u.base, "https://www.youtube.com/@Demo/videos");
            assert!(crate::expand::potential(&http::parse(raw).unwrap()));
        }
        assert_eq!(
            get("https://www.youtube.com/user/Name/streams")
                .unwrap()
                .base,
            "https://www.youtube.com/user/Name/streams"
        );
        assert_eq!(
            get("https://www.youtube.com/@Name/shorts").unwrap().base,
            "https://www.youtube.com/@Name/shorts"
        );
        assert!(get("https://www.youtube.com/@%E6%96%87%E5%AD%97").is_some());
        assert!(get("https://youtube.com/channel/UCabcdefghijklmnopqrstuv").is_some());
        for v in [
            "https://youtube.com.evil.test/@Test",
            "https://youtube.com/@..",
            "https://youtube.com/@foo%2Fvideos",
            "https://youtube.com/@abc/posts",
            "https://youtube.com/@abc/shorts/other",
            "https://youtube.com/account",
            "https://youtube.com/@abc?jdlean_page=-1",
            "https://youtube.com/@abc?jdlean_page=2&jdlean_page=3",
            "https://youtube.com/playlist?list=PLabcdefghij&jdlean_page=201",
            "https://youtube.com/watch?v=abcdefghijk&list=PLabcdefghij",
        ] {
            assert!(get(v).is_none(), "{v}")
        }
    }
    #[test]
    fn unavailable_page_can_advance_and_malformed_records_are_kept_for_review() {
        let c = get("https://www.youtube.com/@Demo/videos").unwrap();
        let hidden = "\"abcdefghijk\"\n\"[Private video]\"\n\"Demo\"\n";
        let shown = "\"abcdefghijk\"\n\"Restored\"\n\"Demo\"\n";
        let list = c.parse(&format!("{}{shown}", hidden.repeat(500))).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(get(&list[0].url).unwrap().first(), 501);
        assert!(c.parse(hidden).is_err());
        assert_eq!(
            c.parse(&format!("{hidden}{shown}")).unwrap()[0].name,
            "Restored"
        );
        assert!(c.parse(&format!("{shown}bad\n\"title\"\nnull\n")).is_err());
    }
    #[test]
    fn lookahead_yields_a_paused_continuation_instead_of_truncating() {
        for u in [
            "https://www.youtube.com/@Demo",
            "https://www.youtube.com/playlist?list=PLabcdefghij&ref=example",
        ] {
            let page = get(u).unwrap();
            let raw = (0..501)
                .map(|id| format!("\"{id:011}\"\n\"Title {id}\"\n\"Collection\"\n"))
                .collect::<String>();
            let result = page.parse(&raw).unwrap();
            assert_eq!(result.len(), 501);
            assert_eq!(result[499].name, "Title 499");
            let next = get(&result[500].url).unwrap();
            assert_eq!(page.base, next.base);
            assert_eq!(next.first(), 501);
            assert!(!next.base.contains("jdlean"));
            assert!(!next.base.contains("ref="));
            let tail = next
                .parse("\"00000000500\"\n\"Title 500\"\n\"Collection\"")
                .unwrap();
            assert_eq!(tail.len(), 1);
            assert_eq!(tail[0].name, "Title 500");
            assert!(page.parse(&format!("{raw}x")).is_err());
        }
    }
}
