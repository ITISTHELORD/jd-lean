//! Manual, metadata-only LinkGrabber operation. This module has no transfer
//! entry point. Every result returns to the queue as paused data.
use crate::{
    accounts::Book,
    hosts::{self, Plan, Seed},
    library::Res,
    plugins,
    transfer::{Job, Progress},
    transport as http,
};
use std::path::Path;
use url::Url;
pub(crate) enum Found {
    Single(String),
    Many(Vec<Seed>),
    Extras(Vec<Seed>),
}
pub(crate) fn list_url(u: &Url) -> Option<Url> {
    if hosts::playlist_id(u).is_some() {
        return Some(u.clone());
    }
    hosts::video(u)?;
    let id = u.query_pairs().find(|(k, _)| k == "list")?.1;
    if !(8..=96).contains(&id.len()) || !plugins::slug(&id) {
        return None;
    }
    http::parse(&format!("https://www.youtube.com/playlist?list={id}")).ok()
}
pub(crate) fn potential(u: &Url) -> bool {
    if !plugins::safe(u) {
        return false;
    }
    let path = u.path().trim_end_matches('/');
    (hosts::bunkr_page(u) && path.starts_with("/a/"))
        || matches!(
            crate::filester::route(u),
            Some(crate::filester::Share::Folder(_))
        )
        || matches!(
            crate::pixeldrain::route(u),
            Some(crate::pixeldrain::Share::List(_, None) | crate::pixeldrain::Share::Tree(_))
        )
        || crate::storage::service(u).is_some_and(|(_, folder)| folder)
        || crate::pcloud::share(u).is_some_and(|s| s.file.is_none())
        || crate::gofile::share(u).is_some()
        || crate::youtube_list::collection(u).is_some()
        || crate::megacloud::is_folder(u)
        || crate::web_listing::folder(u).is_some()
        || crate::public_pages::route(u).is_some_and(|p| p.folder)
        || matches!(crate::album::page(u), Some(crate::album::Page::Album(_)))
        || crate::galleries::route(u).is_some()
        || crate::families::route(u).is_some_and(|p| p.folder)
        || crate::repositories::tree(u).is_some()
        || crate::shares::folder_zip(u)
        || crate::shortlinks::route(u).is_some()
        || (!crate::public::recognised(u)
            && (crate::dash::route(u)
                || crate::hls::route(u)
                || crate::list_input::playlist(u)
                || crate::manifests::route(u).is_some()))
        || crate::public::is_release(u)
        || (matches!(u.host_str(), Some("archive.org" | "www.archive.org"))
            && path
                .strip_prefix("/details/")
                .or_else(|| path.strip_prefix("/download/"))
                .is_some_and(crate::providers::ia_id))
}
pub(crate) fn required(j: &Job) -> bool {
    !j.checked_single && !j.scan && http::parse(&j.url).is_ok_and(|u| potential(&u))
}
pub(crate) fn offer(j: &Job) -> bool {
    !j.checked_single
        && !j.scan
        && http::parse(&j.url).is_ok_and(|u| {
            potential(&u)
                || crate::text_links::page(&u).is_some()
                || list_url(&u).is_some()
                || crate::directory::candidate(&u)
                || crate::web_listing::candidate(&u)
        })
}
pub(crate) fn inspect(j: &Job, p: &Progress, dir: &Path, legacy: &str) -> Res<Found> {
    plugins::check(p)?;
    let mut job = j.clone();
    if let Some(playlist) = list_url(&http::parse(&j.url)?) {
        job.url = playlist.into();
    }
    let u = http::parse(&job.url)?;
    if !j.scan && !j.checked_single && crate::storage::service(&u).is_some_and(|(_, folder)| folder)
    {
        return crate::storage::inspect(&u, p);
    }
    if !j.scan && !j.checked_single && crate::pcloud::share(&u).is_some_and(|s| s.file.is_none()) {
        return crate::pcloud::inspect(&u, p);
    }
    if !j.scan && !j.checked_single && crate::shares::folder_zip(&u) {
        return Ok(Found::Single("Dropbox shared folder.zip".into()));
    }
    if !j.scan && !j.checked_single && crate::dash::route(&u) && !crate::public::recognised(&u) {
        return crate::dash::inspect(&u, p, job.yt_quality);
    }
    if !j.scan && !j.checked_single && crate::hls::route(&u) && !crate::public::recognised(&u) {
        return crate::hls::inspect(&u, p);
    }
    if !j.scan && !j.checked_single && crate::text_links::page(&u).is_some() {
        return crate::text_links::inspect(&u, p);
    }
    if !j.scan
        && !j.checked_single
        && (crate::directory::candidate(&u)
            || crate::web_listing::folder(&u).is_some()
            || crate::web_listing::candidate(&u))
    {
        return crate::web_listing::inspect(&u, p);
    }
    if !potential(&u) || j.scan || j.checked_single {
        return Err("Use Expand on an unchecked folder, release, album or playlist.".into());
    }
    let book = if matches!(crate::accounts::route(&u), Some(0 | 3 | 4)) {
        Book::load(dir)?
    } else {
        Book::default()
    };
    let profile = book.routes(&job.url);
    let go_key = if crate::gofile::share(&u).is_some()
        && !book.profiles.iter().any(|a| a.access.provider() == 4)
    {
        legacy
    } else {
        ""
    };
    if crate::megacloud::is_folder(&u) {
        return crate::megacloud::list_only(&u, p, profile.as_ref()).map(Found::Many);
    }
    let result = crate::providers::resolve(&job, p, profile.as_ref(), go_key)?;
    plugins::check(p)?;
    match result {
        Plan::Many(items) if !items.is_empty() && items.len() <= plugins::MAX_FILES => {
            Ok(Found::Many(items))
        }
        Plan::One(k) if k.url != job.url && k.playback.is_none() => Ok(Found::Single(k.name)),
        _ => Err("No accessible files were listed. The original link was kept.".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detection_is_local_and_single_files_stay_single() {
        for raw in [
            "https://pixeldrain.com/l/Test1234",
            "https://pixeldrain.com/d/Test1234",
            "https://bunkr.cr/a/abc",
            "https://filester.me/f/1234567890abcdef",
            "https://gofile.io/d/ABC123",
            "https://archive.org/details/test_fixture",
            "https://www.youtube.com/playlist?list=PLabcdefghij",
            "https://github.com/proj/repo/releases/latest",
            "https://mega.nz/folder/Abcd1234#1234567890123456789012",
        ] {
            assert!(potential(&http::parse(raw).unwrap()), "{raw}");
        }
        for raw in [
            "https://bunkr.cr/f/abc",
            "https://pixeldrain.com/u/Test1234",
            "https://pixeldrain.com/l/Test1234#item=1",
            "https://gofile.io/download/web/item",
            "https://example.test/a.zip",
            "https://archive.org/download/item/file.pdf",
            "https://github.com/proj/repo/releases/download/v1/test.bin",
            "https://mega.nz/folder/Abcd1234#1234567890123456789012/file/12345678",
        ] {
            assert!(!potential(&http::parse(raw).unwrap()), "{raw}");
        }
        let watch =
            http::parse("https://www.youtube.com/watch?v=abcd1234XYZ&list=PLabcdefghij&index=3")
                .unwrap();
        assert!(!potential(&watch));
        assert_eq!(
            list_url(&watch).unwrap().as_str(),
            "https://www.youtube.com/playlist?list=PLabcdefghij"
        );
    }
}
