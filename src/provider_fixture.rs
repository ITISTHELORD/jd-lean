//! Test-only provider exchanges. Use the actual dispatcher, validation, URL
//! construction and response parsers. No networking, profiles or tool launches.
use crate::{
    expand::{self, Found},
    hosts::Plan,
    providers,
    transfer::{Job, Progress},
    transport,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use url::Url;
struct Reply {
    url: String,
    data: String,
    kind: &'static str,
    post: Option<Value>,
    go: bool,
}
impl Reply {
    fn json(link: &str, value: Value) -> Self {
        Self {
            url: link.into(),
            data: value.to_string(),
            kind: "application/json",
            post: None,
            go: false,
        }
    }
    fn html(link: &str, html: &str) -> Self {
        Self {
            url: link.into(),
            data: html.into(),
            kind: "text/html",
            post: None,
            go: false,
        }
    }
    fn text(link: &str, text: &str) -> Self {
        Self {
            kind: "text/plain",
            ..Self::html(link, text)
        }
    }
    fn post(mut self, v: Value) -> Self {
        self.post = Some(v);
        self
    }
    fn go(mut self) -> Self {
        self.go = true;
        self
    }
}
thread_local! {static REPLIES:RefCell<Option<VecDeque<Reply>>>=const{RefCell::new(None)};}
struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        REPLIES.with(|q| {
            q.borrow_mut().take();
        });
    }
}
fn play<T>(rows: Vec<Reply>, call: impl FnOnce() -> T) -> T {
    REPLIES.with(|q| assert!(q.borrow_mut().replace(rows.into()).is_none()));
    let _reset = Guard;
    let result = call();
    REPLIES.with(|q| {
        assert!(
            q.borrow().as_ref().unwrap().is_empty(),
            "provider did not request every expected response"
        )
    });
    result
}
pub(crate) fn take(u: &Url, post: Option<&Value>, go: bool) -> Option<(String, &'static str)> {
    REPLIES.with(|q| {
        let mut rows = q.borrow_mut();
        let reply = rows
            .as_mut()?
            .pop_front()
            .expect("unexpected request during offline provider test");
        assert_eq!(u.as_str(), reply.url);
        assert_eq!(reply.go, go);
        assert_eq!(post, reply.post.as_ref());
        Some((reply.data, reply.kind))
    })
}

#[test]
fn imdb_list_uses_only_videos_scoped_to_the_chosen_list() {
    let home = "https://www.imdb.com/list/ls123456789/";
    let temp = tempfile::tempdir().unwrap();
    let j = job(home, temp.path());
    assert!(expand::required(&j));
    let markup = r#"
    <a href="/list/ls123456789/videoplayer/vi123?ref_=sample">Example</a>
    <a href="/list/ls123456789/video/vi123">Duplicate</a>
    <a href="/list/ls000000000/video/vi901">Other list</a>
    <a href="https://www.imdb.com.evil.example/list/ls123456789/video/vi567">Offsite</a>
    <a href="/video/vi999">Other suggestion</a>"#;
    let found = play(vec![Reply::html(home, markup)], || {
        expand::inspect(&j, &Progress::default(), temp.path(), "")
    })
    .unwrap();
    let Found::Extras(items) = found else {
        panic!("Original should be retained")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://www.imdb.com/video/vi123/");
    assert!(crate::clips::route(&transport::parse(&items[0].url).unwrap()).is_some());
}
fn family_addr(f: crate::families::Family, tail: &str) -> String {
    let h = crate::families::table()
        .iter()
        .find(|(_, k)| *k == f)
        .unwrap()
        .0;
    format!("https://{h}/{tail}")
}

#[test]
fn bunkr_numbered_pages_are_scoped_and_counted() {
    let home = "https://bunkr.cr/a/photos";
    let next = "https://bunkr.cr/a/photos?page=2";
    let template =
        r#"<div class="pagination"><a href="?page=1">1</a><a href="?page=2">2</a></div>"#;
    let first = format!(r#"<h1>Test</h1><a href="/f/q">1</a>{template}"#);
    let last = format!(r#"<a href="/f/q" /><a href="/f/b" />{template}"#);
    let tmp = tempfile::tempdir().unwrap();
    let j = job(home, tmp.path());
    let p = Progress::default();
    let inspect = || expand::inspect(&j, &p, tmp.path(), "");
    let list = play(
        vec![Reply::html(home, &first), Reply::html(next, &last)],
        inspect,
    )
    .unwrap();
    assert!(matches!(list,Found::Many(v) if v.len()==2));
    assert!(play(
        vec![Reply::html(home, &first), Reply::html(next, &first)],
        inspect
    )
    .is_err());
    for bad in [
        "?page=3",
        "/a/other?page=2",
        "?page=2&amp;jump=3",
        "//other.example/a/photos?page=2",
    ] {
        assert!(play(
            vec![Reply::html(home, &first.replace("?page=2", bad))],
            inspect
        )
        .is_err());
    }
    assert!(play(vec![Reply::text(home, &first)], inspect).is_err());
}
#[test]
fn shared_folders_check_each_page_once_and_deduplicate() {
    use crate::families::Family::*;
    for (f, tail, item, second, resolved, file) in [
        (
            Yeti,
            "shared/Example_Group",
            "A9z/one.zip",
            "K11/two.zip",
            "download/one.zip",
            r#"<a class="downloadButton" href="/download/one.zip" download="one.zip">File</a>"#,
        ),
        (
            Xfs,
            "folder/Example_Group",
            "abc123xyz987",
            "abc123xyz988",
            "dl/one.zip",
            r#"<a id="direct_link" href="/dl/one.zip">File</a>"#,
        ),
    ] {
        let home = family_addr(f, tail);
        let page = format!("{home}?page=2");
        let row = if f == Yeti {
            format!(r#"<div dtfullurl="/{item}" dtfilename="one.zip"></div>"#)
        } else {
            format!(r#"<a class="file-link" href="/{item}">one.zip</a>"#)
        };
        let first = format!(
            r#"<h1>Archive</h1><div data-total-items="2">{row}</div><a rel="next" href="?page=2">Next</a>"#
        );
        let last = format!(
            r#"{row}<a data-filename="two.zip" href="/{second}"></a><div class="pagination"><a href="?page=1">1</a></div>"#
        );
        roundtrip(
            &home,
            vec![Reply::html(&home, &first), Reply::html(&page, &last)],
            2,
            vec![Reply::html(&family_addr(f, item), file)],
            &family_addr(f, resolved),
        );
    }
}
#[test]
fn child_folder_requires_its_own_expand() {
    use crate::families::Family::Yeti;
    let home = family_addr(Yeti, "folder/20/photos");
    let temp = tempfile::tempdir().unwrap();
    let j = job(&home, temp.path());
    let first = r#"<a class="folder-link" href="/folder/30/Past">Past</a><a class="folder-link" href="/folder/20/photos">Here</a>"#;
    let got = play(vec![Reply::html(&home, first)], || {
        expand::inspect(&j, &Progress::default(), temp.path(), "")
    })
    .unwrap();
    let Found::Many(rows) = got else {
        panic!("Folder expected")
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "Past");
    assert_eq!(rows[0].url, family_addr(Yeti, "folder/30/Past"));
    assert!(expand::required(&job(&rows[0].url, temp.path())));
}
#[test]
fn shared_folders_reject_partial_or_external_pages() {
    use crate::families::Family::Yeti;
    let home = family_addr(Yeti, "shared/Example-3");
    let temp = tempfile::tempdir().unwrap();
    let j = job(&home, temp.path());
    let row = r#"<div data-file-url="/A12/backup.zip" data-filename="backup.zip"></div>"#;
    for more in [
        r#"<a href="https://other.invalid/?page=2" rel="next">Next</a>"#,
        r#"<a href="//other.invalid/shared/Example-3?page=2" class="next"></a>"#,
        r#"<a href="https://user:pass@example.org/shared/Example-3?page=2" class="next"></a>"#,
        r#"<a href="?page=2&amp;redirect=1" class="next"></a>"#,
        r#"<a href="?page=3" class="next"></a>"#,
        r#"<a href="?page=1" rel="next"></a>"#,
        r#"<a href="?page=2&amp;page=3" rel="next"></a>"#,
        r#"<a class="file-link" href="http://localhost/blah">bad.zip</a>"#,
        r#"<a href="/shared/Other?page=2" class="next"></a>"#,
        r#"<input type="password">"#,
        r#"<div data-total-items="2"></div>"#,
        r#"<button class="load-more">Show more</button>"#,
        r#"<a onclick="loadImages()"><span>Next</span></a>"#,
    ] {
        assert!(
            play(vec![Reply::html(&home, &format!("{row}{more}"))], || {
                expand::inspect(&j, &Progress::default(), temp.path(), "")
            })
            .is_err(),
            "{more}"
        );
    }
    let page = format!("{home}?page=2");
    for last in [row, "<h1>Verify you are human</h1>", "<h1>No records</h1>"] {
        assert!(play(
            vec![
                Reply::html(
                    &home,
                    &format!("{row}<a class='next' href='?page=2'>Next</a>")
                ),
                Reply::html(&page, last)
            ],
            || expand::inspect(&j, &Progress::default(), temp.path(), "")
        )
        .is_err());
    }
    assert!(std::fs::read_dir(temp.path()).unwrap().next().is_none());
}

fn job(addr: &str, path: &std::path::Path) -> Job {
    Job::make(addr, &path.to_string_lossy(), "", "", "").unwrap()
}
fn roundtrip(url: &str, start: Vec<Reply>, files: usize, child: Vec<Reply>, expected: &str) {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let j = job(url, folder);
    assert!(expand::offer(&j) && expand::required(&j), "{url}");
    let progress = Progress::default();
    let mock = "testvaluewithoutaccount";
    let result = play(start, || expand::inspect(&j, &progress, folder, mock)).unwrap();
    let Found::Many(children) = result else {
        panic!("expected a collection")
    };
    assert_eq!(children.len(), files);
    let first = &children[0];
    let mut selected = job(&first.url, folder);
    selected.name = first.name.clone();
    if crate::gofile::share(&transport::parse(url).unwrap()).is_some() {
        selected.checked_single = true;
    }
    assert!(
        !expand::required(&selected),
        "child was misclassified as a new folder"
    );
    let result = play(child, || {
        providers::resolve(&selected, &progress, None, mock)
    })
    .unwrap();
    let Plan::One(item) = result else {
        panic!("expected one file")
    };
    assert!(item.url.starts_with(expected), "unexpected provider result");
    assert_eq!(j.url, url);
    assert_eq!(selected.url, first.url);
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
}
#[test]
fn album_to_file_two_bunkr_pages_and_an_intermediate_page() {
    let root = "https://bunkr.cr/a/fixture";
    roundtrip(
        root,
        vec![
            Reply::html(
                root,
                r#"<h1>Files</h1><script>window.albumFiles = [{"name":"Sample A.mp4","slug":"FixtureA"}]</script><a rel="next" href="?page=2">More</a>"#,
            ),
            Reply::html(
                "https://bunkr.cr/a/fixture?page=2",
                r#"<a href="/f/FixtureA">Dup</a><a href="/i/FixtureB">File</a>"#,
            ),
        ],
        2,
        vec![
            Reply::html(
                "https://bunkr.cr/f/FixtureA",
                r#"<a id="download-btn" href="/d/foo">Save</a>"#,
            ),
            Reply::html(
                "https://bunkr.cr/d/foo",
                r#"<video><source src="https://cdn.bunkr.cr/final.mp4"></video>"#,
            ),
        ],
        "https://cdn.bunkr.cr/final.mp4",
    );
}
#[test]
fn filester_public_listing_does_not_fetch_media_on_expand() {
    let root = "https://filester.me/f/1111222233334444";
    roundtrip(root,vec![Reply::html(root,r#"<h1>Project</h1><a href="/d/Example1" data-name="One.zip">One</a>"#)],1,
        vec![Reply::json("https://filester.me/v2/api/public/download",json!({"success":true,"file":"store/obj","name":"One.zip","server":"https://dl1.filester.me","token":"fictional"}))
            .post(json!({"file_slug":"Example1"}))],
        "https://dl1.filester.me/v2/store/obj?");
}
#[test]
fn gofile_uses_configured_api_and_refreshes_child() {
    let root = "https://gofile.io/d/ABC123";
    let page = |id: &str| {
        format!("https://api.gofile.io/contents/{id}?page=1&pageSize=100&maxdepth=1&sortField=name&sortDirection=1")
    };
    let child = json!({"name":"One.zip","id":"DEF456","type":"file","link":"https://store1.gofile.io/download/web/old"});
    roundtrip(root,vec![Reply::json(&page("ABC123"),json!({"status":"ok","data":{"type":"folder","childrenCount":1,"children":{"one":child}}})).go()],
        1,vec![Reply::json(&page("DEF456"),json!({"status":"ok","data":{"name":"One.zip","id":"DEF456","type":"file","link":"https://store2.gofile.io/download/web/new"}})).go()],
        "https://store2.gofile.io/download/web/new");
}
#[test]
fn pixeldrain_and_public_cloud_renewable_addresses() {
    roundtrip(
        "https://pixeldrain.com/l/Sample01",
        vec![Reply::json(
            "https://pixeldrain.com/api/list/Sample01",
            json!({"id":"Sample01","files":[{"id":"File001","name":"Notes.pdf"}]}),
        )],
        1,
        vec![],
        "https://pixeldrain.com/api/file/File001?download",
    );
    roundtrip(
        "https://e.pcloud.link/publink/show?code=fakeExample",
        vec![Reply::json(
            "https://eapi.pcloud.com/showpublink?code=fakeExample",
            json!({"result":0,"metadata":{"name":"Folder","isfolder":true,"folderid":1,"contents":[{"name":"Sample.zip","isfolder":false,"fileid":56}]}}),
        )],
        1,
        vec![Reply::json(
            "https://eapi.pcloud.com/getpublinkdownload?code=fakeExample&fileid=56&forcedownload=1",
            json!({"result":0,"hosts":["cdn.pcloud.com"],"path":"/temp/one.zip"}),
        )],
        "https://cdn.pcloud.com/temp/one.zip",
    );
}
#[test]
fn hosted_lists_expand_only_into_individual_files() {
    let root = "https://demo.example.org/music/tracklist.m3u";
    roundtrip(
        root,
        vec![Reply::text(root, "#EXTM3U\nsong.ogg\nsong2.ogg")],
        2,
        vec![],
        "https://demo.example.org/music/song.ogg",
    );
    roundtrip(
        "https://filebin.net/example01",
        vec![Reply::text(
            "https://filebin.net/sha256/example01",
            &format!("{}  sample.zip\n", "de".repeat(32)),
        )],
        1,
        vec![],
        "https://filebin.net/example01/sample.zip",
    );
    roundtrip("https://yadi.sk/d/example01",vec![
        Reply::json("https://cloud-api.yandex.net/v1/disk/public/resources?public_key=https%3A%2F%2Fyadi.sk%2Fd%2Fexample01&limit=100&offset=0&sort=name",
            json!({"name":"Shared","type":"dir","_embedded":{"path":"/","total":1,"offset":0,"items":[{"name":"Notes.pdf","type":"file","path":"/Notes.pdf"}]}}))],
        1,vec![Reply::json("https://cloud-api.yandex.net/v1/disk/public/resources/download?public_key=https%3A%2F%2Fyadi.sk%2Fd%2Fexample01&path=%2FNotes.pdf",
            json!({"method":"GET","templated":false,"href":"https://downloader.disk.yandex.com/disk/example"}))],
        "https://downloader.disk.yandex.com/disk/example");
}
#[test]
fn invalid_or_challenged_responses_abort_and_pause_avoids_any_call() {
    let d = tempfile::tempdir().unwrap();
    let root = "https://filester.me/f/1111222233334444";
    let j = job(root, d.path());
    let p = Progress::default();
    assert!(play(
        vec![Reply::html(root, "<form><input type=password></form>")],
        || expand::inspect(&j, &p, d.path(), "")
    )
    .is_err());
    p.pause.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(play(Vec::new(), || expand::inspect(&j, &p, d.path(), "")).is_err());
}
#[test]
fn reference_domain_is_only_a_manual_inspection() {
    let d = tempfile::tempdir().unwrap();
    let root = "https://www.moddb.com/mods/Fixture123";
    let j = job(root, d.path());
    let p = Progress::default();
    assert!(expand::offer(&j) && !expand::required(&j));
    let body = r#"<meta itemprop="contentUrl" content="/data/file.mp4"><a download href="/data/a.zip">A</a><a href="/signin">Sign in</a><a href="/otherpage">More</a>"#;
    let list = play(vec![Reply::html(root, body)], || {
        expand::inspect(&j, &p, d.path(), "")
    })
    .unwrap();
    let Found::Extras(rows) = list else {
        panic!("Original must be kept")
    };
    assert_eq!(rows.len(), 2);
    for input in [
        "https://moddb.com/login/",
        "https://moddb.com/other?access_token=123",
        "https://moddb.com.invalid/mods/Fixture123",
        "https://www.moddb.com/public.zip",
    ] {
        assert!(!crate::web_listing::candidate(&Url::parse(input).unwrap()));
        assert!(!crate::directory::candidate(&Url::parse(input).unwrap()));
    }
}
#[test]
fn reddit_public_video_is_inspected_only_on_request_and_keeps_sound() {
    let dir = tempfile::tempdir().unwrap();
    let progress = Progress::default();
    let src = "https://www.reddit.com/r/demo/comments/post1/quiet/";
    let page = r#"<shreddit-post id="t3_post1" content-href="https://v.redd.it/abcd1234">
            <shreddit-player dash-url="https://v.redd.it/abcd1234/DASHPlaylist.mpd"></shreddit-player>
            <a href="https://v.redd.it/comment123">link in comment</a></shreddit-post>"#;
    let original = job(src, dir.path());
    let Found::Many(items) = play(vec![Reply::html(src, page)], || {
        expand::inspect(&original, &progress, dir.path(), "")
    })
    .unwrap() else {
        panic!()
    };
    assert_eq!(items.len(), 1);
    let link = "https://v.redd.it/abcd1234/DASHPlaylist.mpd";
    assert_eq!(items[0].url, link);
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011"><Period start="PT0.000S">
    <AdaptationSet contentType="video" mimeType="video/mp4">
        <Representation height="720"><BaseURL>DASH_720.mp4</BaseURL><SegmentBase indexRange="1-3"/></Representation>
        <Representation height="1080"><BaseURL>DASH_1080.mp4</BaseURL></Representation>
    </AdaptationSet><AdaptationSet mimeType="audio/mp4">
        <Representation codecs="mp4a.40.2"><BaseURL>DASH_AUDIO_128.mp4</BaseURL></Representation>
    </AdaptationSet></Period></MPD>"#;
    for addr in [link, "https://v.redd.it/abcd1234/"] {
        let mut video = job(addr, dir.path());
        video.status = crate::transfer::Phase::Paused;
        assert!(expand::required(&video) && video.can_quality());
        video.yt_quality = 5;
        let Found::Single(name) = play(vec![Reply::text(link, xml)], || {
            expand::inspect(&video, &progress, dir.path(), "")
        })
        .unwrap() else {
            panic!()
        };
        assert_eq!(name, "Reddit abcd1234.mp4");
        video.checked_single = true;
        let Plan::Tracks(first, second) = play(vec![Reply::text(link, xml)], || {
            providers::resolve(&video, &progress, None, "")
        })
        .unwrap() else {
            panic!()
        };
        assert!(first.url.ends_with("/DASH_720.mp4"));
        assert!(second.ends_with("/DASH_AUDIO_128.mp4"));
        video.yt_quality = 8;
        let Plan::One(a) = play(vec![Reply::text(link, xml)], || {
            providers::resolve(&video, &progress, None, "")
        })
        .unwrap() else {
            panic!()
        };
        assert_eq!(a.url, second);
        assert!(a.name.ends_with(".m4a"));
    }
    for raw in [
        "https://v.redd.it.example/abc123",
        "https://v.redd.it/abc123/tracker",
        "https://v.redd.it/abc123?key=example",
        "https://v.redd.it/abc123/preview.mp4",
    ] {
        assert!(crate::dash::reddit_manifest(&transport::parse(raw).unwrap()).is_none());
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
#[test]
fn album_expansion_never_follows_individual_links_or_credentials() {
    let url = "https://cyberdrop.me/a/demo1";
    let child = "https://cyberdrop.me/f/file2";
    let address = "https://fs-01.cyberdrop.me/document.pdf";
    let album = r#"<h1>Album</h1><div id="files" data-total-files="2"><a href="/f/file2"></a><a href="https://fs-02.cyberdrop.me/second.png"></a></div>"#;
    let item = format!(r#"<a download href="{address}">Download</a>"#);
    roundtrip(
        url,
        vec![Reply::html(url, album)],
        2,
        vec![Reply::html(child, &item)],
        address,
    );
    let dir = tempfile::tempdir().unwrap();
    let row = job(url, dir.path());
    for bad in [
        album.replace("second.png", "second.html"),
        format!("{album}<input type=password>"),
        format!("{album}<a rel=next href='/something'>Next</a>"),
    ] {
        assert!(play(vec![Reply::html(url, &bad)], || expand::inspect(
            &row,
            &Progress::default(),
            dir.path(),
            ""
        ))
        .is_err());
    }
}
#[test]
fn public_download_max_one_intermediate_page_and_no_forms() {
    let source = "https://saint.to/embed/demo123";
    let next = "https://saint.to/d/demo123%3D%3D";
    let entry = "<a href='/d/demo123%3D%3D'>Download Video</a>";
    let final_page = "<a href='https://cdn.saint.to/media/ok.mp4'>Download Original</a>";
    let dir = tempfile::tempdir().unwrap();
    let row = job(source, dir.path());
    let p = Progress::default();
    let check = || providers::resolve(&row, &p, None, "");
    let Plan::One(item) = play(
        vec![Reply::html(source, entry), Reply::html(next, final_page)],
        check,
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(item.url, "https://cdn.saint.to/media/ok.mp4");
    for invalid in [
        entry.replace("demo123", "other456"),
        format!("{final_page}<div id=countdown>1</div>"),
        final_page.replace("cdn.saint.to", "cdn.saint.to.example.org"),
    ] {
        assert!(play(
            vec![Reply::html(source, entry), Reply::html(next, &invalid)],
            check
        )
        .is_err());
    }
    for bad in [
        "/d/abcd%0A",
        "/d/abc?params",
        "/d/abcd%252Ftoken",
        "/d/aaaa%2eexe",
        "/d/bad!",
    ] {
        assert!(crate::public_pages::route(
            &transport::parse(&format!("https://saint.to{bad}")).unwrap()
        )
        .is_none());
    }
}
#[test]
fn explicit_bunkr_filenames_no_automatic_album_requests_and_no_partial_listing() {
    let dir = tempfile::tempdir().unwrap();
    let progress = Progress::default();
    let root = "https://bunkr.cr/a/item";
    let url = "https://bunkr.cr/f/abc";
    let base = transport::parse(root).unwrap();
    let u = transport::parse(url).unwrap();
    let item =
        r#"<title>Actual title.mp4 | Bunkr</title><a aria-label="Download" href="/d/code"></a>"#;
    let gate = format!("{item}<input type=password>");
    assert!(play(vec![], || crate::hosts::bunkr_name(&base, &progress)).is_none());
    assert_eq!(
        play(vec![Reply::html(url, item)], || crate::hosts::bunkr_name(
            &u, &progress
        ))
        .unwrap()
        .unwrap(),
        "Actual title.mp4"
    );
    assert!(
        play(vec![Reply::html(url, &gate)], || crate::hosts::bunkr_name(
            &u, &progress
        ))
        .unwrap()
        .is_err()
    );
    let row = job(url, dir.path());
    let Plan::One(resolved) = play(
        vec![
            Reply::html(url, item),
            Reply::html(
                "https://bunkr.cr/d/code",
                "<a data-original-url='https://cdn.bunkr.cr/blob01.mp4'></a>",
            ),
        ],
        || providers::resolve(&row, &progress, None, ""),
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(resolved.name, "Actual title.mp4");
    assert_eq!(resolved.url, "https://cdn.bunkr.cr/blob01.mp4");
    let album = job(root, dir.path());
    let a = r#"<div data-total-files="2"><a href="/f/q">1</a></div>"#;
    for invalid in [
        a.to_owned(),
        format!("{a}<a rel=next href='?page=3'></a>"),
        format!("{a}<link rel=next href='/a/other?page=2'>"),
        format!("{a}<link rel=next href='?page=2&token=x'>"),
        format!("{a}<a rel=next href='?page=2&page=3'></a>"),
    ] {
        assert!(play(vec![Reply::html(root, &invalid)], || expand::inspect(
            &album,
            &progress,
            dir.path(),
            ""
        ))
        .is_err());
    }
    let paged = format!("{a}<div class='pagination'><button data-next-page='2'></button></div>");
    let out = play(
        vec![
            Reply::html(root, &paged),
            Reply::html(
                "https://bunkr.cr/a/item?page=2",
                "<a href='/f/q'>DUP</a><a href='/f/two'>2</a>",
            ),
        ],
        || expand::inspect(&album, &progress, dir.path(), ""),
    )
    .unwrap();
    assert!(matches!(out,Found::Many(rows) if rows.len()==2));
}
#[test]
fn short_shares_stop_after_one_lookup_and_do_not_list_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let progress = Progress::default();
    let addr = "https://pc.cd/EXAMPLE";
    let dest = "https://e.pcloud.link/publink/show?code=Abcdef";
    let original = job(addr, dir.path());
    assert!(expand::required(&original));
    let check = || expand::inspect(&original, &progress, dir.path(), "");
    let Found::Many(list) = play(vec![Reply::text(addr, dest)], check).unwrap() else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].url, dest);
    assert!(expand::required(&job(&list[0].url, dir.path())));
    assert!(play(
        vec![Reply::text(addr, "https://accounts.example.org/login")],
        check
    )
    .is_err());
    progress
        .pause
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(play(vec![], check).is_err());
}
