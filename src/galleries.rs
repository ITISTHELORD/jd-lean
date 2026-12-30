//! Public page galleries. Strictly scoped to explicit original media or image
//! detail links. No thumbnail guessing, login scripts or authenticated APIs.
use crate::{
    filehosts,
    hosts::{Plan, Seed},
    library::Res,
    plugins::{self, slug},
    transfer::Progress,
    transport as http,
};
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;
use url::Url;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Site {
    Reddit,
    Imgur,
    Imgbox,
    Postimages,
    Imagebam,
    Ibb,
}
use Site::*;
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Gallery {
    site: Site,
    id: String,
}
impl Gallery {
    pub(crate) fn label(&self) -> &'static str {
        match self.site {
            Reddit => "Reddit",
            Imgur => "Imgur albums",
            Imgbox => "imgbox albums",
            Postimages => "Postimages albums",
            Imagebam => "ImageBam albums",
            Ibb => "ImgBB albums",
        }
    }
}
fn domain(u: &Url) -> &str {
    let h = u.host_str().unwrap_or("");
    h.strip_prefix("www.").unwrap_or(h)
}
pub(crate) fn route(u: &Url) -> Option<Gallery> {
    if !plugins::safe(u) {
        return None;
    }
    let path = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let (site, id) = match (domain(u), path.as_slice()) {
        ("imgur.com", ["a" | "gallery", id]) => (Imgur, *id),
        ("postimg.cc", ["gallery", id]) => (Postimages, *id),
        ("imgbox.com", ["g", id]) => (Imgbox, *id),
        ("imagebam.com", ["gallery", id]) => (Imagebam, *id),
        ("ibb.co", ["album", id]) => (Ibb, *id),
        (
            "reddit.com" | "old.reddit.com" | "new.reddit.com",
            ["gallery", id] | ["comments", id, ..] | ["r", _, "comments", id, ..],
        ) => (Reddit, *id),
        ("redd.it", [id]) => (Reddit, *id),
        _ => return None,
    };
    if !slug(id)
        || id.len() < 3
        || site == Reddit && (id.len() > 12 || !id.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    Some(Gallery {
        site,
        id: id.to_owned(),
    })
}
fn full_image(u: &Url, host: &str) -> bool {
    plugins::safe(u)
        && u.host_str() == Some(host)
        && u.query().is_none()
        && u.fragment().is_none()
        && !u.path().trim_matches('/').contains('/')
        && matches!(
            crate::types::ext(u.path()).to_ascii_lowercase().as_str(),
            "webp" | "gif" | "jpeg" | "jpg" | "png" | "avif" | "mp4" | "webm"
        )
}
pub(crate) fn reddit_media(u: &Url) -> Option<Url> {
    if !plugins::safe(u) || domain(u) != "reddit.com" || u.path().trim_end_matches('/') != "/media"
    {
        return None;
    }
    let mut urls = u
        .query_pairs()
        .filter_map(|(k, v)| (k == "url").then_some(v));
    let address = http::parse(&urls.next()?).ok()?;
    (urls.next().is_none() && full_image(&address, "i.redd.it")).then_some(address)
}
fn matches_site(site: Site, link: &Url) -> Option<Url> {
    if !plugins::safe(link) || link.fragment().is_some() {
        return None;
    }
    if site == Reddit {
        if full_image(link, "i.redd.it") {
            return Some(link.clone());
        }
        return reddit_media(link).or_else(|| crate::dash::reddit_manifest(link));
    }
    if site == Imgur {
        return full_image(link, "i.imgur.com").then(|| link.clone());
    }
    let kind = filehosts::route(link)?;
    let correct = matches!(
        (site, kind),
        (Imgbox, filehosts::Page::Imgbox)
            | (Imagebam, filehosts::Page::Imagebam)
            | (Ibb, filehosts::Page::Ibb)
            | (Postimages, filehosts::Page::Postimg)
    );
    if !correct || link.query().is_some() || link.path().trim_matches('/').len() < 5 {
        return None;
    }
    Some(link.clone())
}
fn root_post<'a>(doc: &'a Html, id: &str) -> Option<ElementRef<'a>> {
    let key = format!("t3_{id}");
    doc.select(&Selector::parse("shreddit-post, article, .thing.link").unwrap())
        .find(|el| {
            ["id", "post-id", "data-fullname"]
                .iter()
                .filter_map(|attr| el.attr(attr))
                .any(|v| v == key || v == id)
        })
}
fn parse(g: &Gallery, u: &Url, body: &str) -> Res<Vec<Seed>> {
    if route(u).as_ref() != Some(g) {
        return Err("Gallery changed during lookup.".into());
    }
    let doc = Html::parse_document(body);
    if doc.select(&Selector::parse("input[type=password],.g-recaptcha,.cf-turnstile,#challenge-form,shreddit-content-gate, .over18").unwrap()).next().is_some(){
        return Err("The gallery needs a browser check. No files imported.".into());
    }
    let unsupported =
        "No complete list of public originals. Use direct links or check the gallery page.";
    let mut candidates = Vec::new();
    let mut expected = None;
    let group = doc
        .select(&Selector::parse("title").unwrap())
        .next()
        .map(|n| n.text().collect::<String>().trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() < 200)
        .map(|s| http::clean(&s))
        .unwrap_or_else(|| g.label().into());
    if g.site == Reddit {
        let post = root_post(&doc, &g.id).ok_or(unsupported)?;
        if post.attr("nsfw").is_some() || post.attr("is-nsfw") == Some("true") {
            return Err("This post needs a browser check.".into());
        }
        if let Some(v) = post.attr("content-href").or_else(|| post.attr("data-url")) {
            candidates.push(v)
        }
        for e in post.select(&Selector::parse("gallery-carousel a[href],.gallery a[href],[slot=post-media-container] a[href],.media-preview a[href],a[data-click-id=media],img[data-original],.title a.title").unwrap()){
            if let Some(v)=e.attr("href").or_else(||e.attr("data-original")){candidates.push(v)}
        }
        for player in post.select(&Selector::parse("shreddit-player[dash-url],shreddit-player-2[dash-url],[slot=post-media-container] video source[src]").unwrap()) {
            if let Some(raw)=player.attr("dash-url").or_else(||player.attr("src")) {
                if u.join(raw).ok().and_then(|v|crate::dash::reddit_manifest(&v)).is_some() {candidates.push(raw)}
            }
        }
        let count = post
            .select(&Selector::parse("gallery-carousel li,.gallery .gallery-item").unwrap())
            .count();
        if count > 0 {
            expected = Some(count);
        }
    } else {
        if doc
            .select(
                &Selector::parse("a[rel~=next],a.next,.pagination a[href], [data-pagination-next]")
                    .unwrap(),
            )
            .next()
            .is_some()
        {
            return Err("Gallery spans multiple pages. Original link kept.".into());
        }
        let sel=match g.site{
            Imgur=>"a[download],.post-image a[href],.post-image [data-original],.Gallery-Content a[href]",
            Imgbox=>"#gallery-view-content a[href],.gallery a[href],#gallery a[href],.gallery-image a[href]",
            Postimages=>".thumb a[href],.images a[href],#gallery a[href]",
            Imagebam=>".gallery a[href],.image-container a[href],.gallery-thumbnails a[href]",
            Ibb=>".list-item-image a[href],a.image-container[href], .album-images a[href]",
            Reddit=>unreachable!(),
        };
        for a in doc.select(&Selector::parse(sel).unwrap()) {
            if let Some(v) = a.attr("href").or_else(|| a.attr("data-original")) {
                candidates.push(v)
            }
        }
    }
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    for raw in candidates {
        let Some(link) = u.join(raw).ok().and_then(|v| matches_site(g.site, &v)) else {
            continue;
        };
        if !seen.insert(link.clone()) {
            continue;
        }
        let Some(address) = crate::clipboard::address(link.as_str()) else {
            return Err(unsupported.into());
        };
        let name = if crate::dash::reddit_manifest(&link).is_some() {
            String::new()
        } else {
            crate::names::meaningful(&link).unwrap_or_default()
        };
        list.push(Seed::new(&address, &name, &group));
        if list.len() > plugins::MAX_FILES {
            return Err("Gallery exceeds 5,000 items.".into());
        }
    }
    if list.is_empty() || expected.is_some_and(|n| n != list.len()) {
        return Err(unsupported.into());
    }
    Ok(list)
}
pub(crate) fn resolve(u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let g = route(u)?;
    Some((|| {
        let mut start = u.clone();
        start.set_query(None);
        let (base, body) = plugins::body(
            g.label(),
            &start,
            p,
            |v| route(v).as_ref() == Some(&g),
            None,
        )?;
        parse(&g, &base, &body).map(Plan::Many)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn posts_must_match_and_only_use_originals() {
        let u = http::parse("https://www.reddit.com/r/demo/comments/xyz123/title/").unwrap();
        let g = route(&u).unwrap();
        let html = r#"<shreddit-post id="t3_wrong" content-href="https://i.redd.it/wrong.png"></shreddit-post>
        <shreddit-post id="t3_xyz123"><gallery-carousel>
        <li><a href="/media?url=https%3A%2F%2Fi.redd.it%2Fone.jpg"><img src="https://preview.redd.it/thumbnail.jpg"></a></li>
        <li><a href="https://i.redd.it/two.png"></a></li></gallery-carousel>
        <a href="https://i.redd.it/unrelated.jpg">Comment</a></shreddit-post>"#;
        let list = parse(&g, &u, html).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].url, "https://i.redd.it/one.jpg");
        for bad in [
            html.replace("t3_xyz123", "t3_xyz999"),
            html.replace("i.redd.it/two", "unrelated.example/two"),
            html.replace("t3_xyz123\"", "t3_xyz123\" nsfw"),
            html.replace("i.redd.it/two", "preview.redd.it/two"),
        ] {
            assert!(parse(&g, &u, &bad).is_err());
        }
        for s in [
            "https://www.reddit.com/media?url=https://user:pass@i.redd.it/1.jpg",
            "https://www.reddit.com/media?url=https://i.redd.it.example/1.jpg",
            "https://www.reddit.com/media?url=https://i.redd.it/1.exe",
        ] {
            assert!(reddit_media(&http::parse(s).unwrap()).is_none());
        }
    }
    #[test]
    fn album_members_only() {
        for (page, area, target) in [
            (
                "imgur.com/a/demo1",
                "post-image",
                "https://i.imgur.com/demo.png",
            ),
            ("imgbox.com/g/demo1", "gallery", "https://imgbox.com/image1"),
            (
                "postimg.cc/gallery/demo1",
                "thumb",
                "https://postimg.cc/image1",
            ),
            (
                "www.imagebam.com/gallery/demo1",
                "gallery",
                "https://www.imagebam.com/view/imag1",
            ),
            (
                "ibb.co/album/demo1",
                "list-item-image",
                "https://ibb.co/image12",
            ),
        ] {
            let u = http::parse(&format!("https://{page}")).unwrap();
            let g = route(&u).unwrap();
            let html = format!(
                r#"<div class="{area}"><a href="{target}">A</a><a href="{target}">B</a><a href="https://other.invalid/image1">ad</a></div>"#
            );
            let one = parse(&g, &u, &html).unwrap();
            assert_eq!(one.len(), 1);
            assert_eq!(one[0].url, target);
            assert!(parse(&g, &u, &format!("{html}<a rel='next'></a>")).is_err());
        }
    }
}
