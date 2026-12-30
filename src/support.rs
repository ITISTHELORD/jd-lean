//! Offline routing audit. The only report keys are built-in strings. No folder,
//! host supplied by a user, file name, account, URL, or credentials leave this module.
use crate::{
    hosts,
    library::{self, count, Res},
    plugins, transport as http,
};
use std::collections::BTreeMap;
use std::path::Path;
use url::Url;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Mode {
    Native,
    Profile,
    Helper,
    Direct,
    Review,
    Missing,
}
use Mode::*;
impl Mode {
    pub(crate) fn token(self) -> &'static str {
        match self {
            Native => "rust",
            Profile => "account",
            Helper => "helper",
            Direct => "direct",
            Review => "review",
            Missing => "missing",
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Native => "Rust",
            Profile => "Account",
            Helper => "Media helper",
            Direct => "Direct HTTP",
            Review => "Check manually",
            Missing => "No address",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Route {
    pub service: &'static str,
    pub mode: Mode,
}
pub(crate) fn classify(saved: &str, value: Option<&String>) -> Route {
    value
        .and_then(|s| hosts::saved_url(s))
        .map(|u| route(&u, saved))
        .unwrap_or(Route {
            service: "Metadata only",
            mode: Missing,
        })
}
impl Route {
    pub(crate) fn filter(self) -> String {
        let service = self
            .service
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>();
        format!("plugin:{} service:{service}", self.mode.token())
    }
    pub(crate) fn matches(self, word: &str) -> bool {
        if let Some(q) = word.strip_prefix("plugin:") {
            return q.split(',').any(|v| v == self.mode.token());
        }
        if let Some(q) = word.strip_prefix("service:") {
            return !q.is_empty()
                && self
                    .service
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .eq(q
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .map(|c| c.to_ascii_lowercase()));
        }
        false
    }
    pub(crate) fn detail(self) -> &'static str {
        match (self.service,self.mode){
            (_,Missing)=>"The saved entry has no reusable link. Add a fresh share to LinkGrabber.",
            ("YetiShare folders"|"XFileSharing folders",Review)=>"Choose Expand to list public files across up to 25 pages, with 5,000 items total. Each subfolder stays paused until you expand it.",
            ("XFileSharing"|"YetiShare"|"KVS video",Review)=>"Shared page layout. Public file links only. Wait timers, sign-in or verification need the website.",
            ("IMDb video lists",Review)=>"Expand visible videos for this list or title. One page at a time. The original stays paused. Individual videos use the verified media helper.",
            ("Google Drive folders"|"MediaFire folders"|"SourceForge folders",Review)=>"Expand visible public links on this page. The source stays in LinkGrabber. Some sites need a browser.",
            ("Reference sites",Review)=>"Domain name only. Expand inspects public HTTPS pages for visible file links. Sign-in and interactive pages require a browser.",
            ("Web page",Review)=>"Choose Expand to inspect public file links on a single page. Results stay paused and the original stays in place.",
            ("Short links",Review)=>"Expand to resolve a public pCloud, OneDrive, Dropbox or X post short link. Check the paused result. Folders need a second Expand.",
            ("Cyberdrop",Review)=>"Public album listings, direct originals and file pages with one visible original. Expand before starting. Browser-only listings need review.",
            ("Reddit",Review)=>"Expand a public post for original images or a recorded video. Expand its DASH link to check quality and sound.",
            ("Imgur albums"|"imgbox albums"|"Postimages albums"|"ImageBam albums"|"ImgBB albums",Review)=>"Expand a single public album page. Original images or file pages only. Interactive galleries may need review.",
            ("1fichier"|"FileBoom"|"Keep2Share"|"TezFiles"|"Rapidgator"|"HitFile"|"Turbobit"|"Saint",Review)=>"Looks for a public download button. Verification, wait timers or sign-in still need the website.",
            (_,Review)=>"No dedicated match. Try a direct file link or check the original page.",
            ("HTTP / HTTPS",_)=>"General transfer engine. A server may return a login page or an expired link.",
            ("Yandex Disk",_)=>"Public shares. Expand one level at a time. Temporary links are fetched on Start.",
            ("Filebin",_)=>"Expand a public bin to import files with the provider’s SHA-256 checksums.",
            ("pCloud",_)=>"Public files and folders via pCloud. Expand reads metadata. Start requests the current file address.",
            ("Pixeldrain",_)=>"File, list, selected list item or shared directory. Transfer limits still apply.",
            ("Bunkr",_)=>"Public albums and file pages with an exposed download. Interactive pages may need review.",
            ("Filester",_)=>"Public shares, nested folders and paged listings. Locked folders need a browser.",
            ("GoFile",Profile)=>"Folder and file lookups use the Premium API profile selected in Accounts.",
            ("GoFile",Direct)=>"Direct GoFile address. Short-lived links can expire.",
            ("TorBox",_)=>"Use Accounts to browse ready cloud items or submit a web link explicitly.",
            ("MEGA",_)=>"Public files and folders need a complete share link and key. Cloud Drive uses Accounts.",
            ("YouTube",_)=>"Videos, Shorts, playlists and channel pages. Expand lists in batches of 500. Some formats need FFmpeg.",
            ("Internet Archive",_)=>"Public items and files. Restricted files require an authorised account.",
            ("Google Drive",_)=>"Public file links only. Folders and browser confirmation pages need review.",
            ("Google Docs",_)=>"Public documents, spreadsheets, slides and drawings export to DOCX, XLSX, PPTX or PNG.",
            ("GitHub",_)=>"Public files, folders and release assets. Expand a directory to see its immediate children.",
            ("GitHub Gist",_)=>"The default raw file of a public gist. Use individual raw addresses for other files.",
            ("GitLab"|"Hugging Face",_)=>"Expand one public folder at a time. Single file pages also work. Sign-in is unsupported.",
            ("Bitbucket",_)=>"Public individual file pages. Private repositories and logins need review.",
            ("OneDrive",_)=>"Public long links with a resource ID. Short and business links need review.",
            ("Dropbox",_)=>"Shared file links and shared folders when a ZIP is available.",
            ("Reddit media",_)=>"Direct image files. No account is sent to the media server.",
            ("Reddit",_)=>"Public posts with original images or supported video links. Private posts need review.",
            ("SourceForge",_)=>"Individual release files and latest download links. No installer is run.",
            ("Pastebin",_)=>"Start saves a raw public paste. Expand checks the text for HTTPS links and keeps the original.",
            ("Paste2"|"Paste.ee"|"JustPaste.it"|"Text list",_)=>"Expand to collect up to 500 public HTTPS links. The original stays in LinkGrabber.",
            ("Wikimedia Commons",_)=>"Original files reached from File pages.",
            ("GIPHY",_)=>"Individual public GIF pages.",
            ("DASH video",_)=>"Clear, static MPD with one MP4 file per track. Choose Quality before Start. Combined output needs FFmpeg.",
            ("HLS video",_)=>"Expand a public .m3u8 link to pick a quality. Complete same-site, clear MPEG-TS or fMP4.",
            ("Web directory",_)=>"Choose Expand on a public HTTPS index ending in /. A subfolder needs its own click.",
            ("Playlists",_)=>"Expand public M3U, PLS and XSPF playlists. File → Import link list also accepts .crawljob and text.",
            ("Metalink"|"RSS / Atom",_)=>"Expand a list to collect public HTTPS files. Metalink SHA-256 checks run before saving.",
            ("Audiomack"|"Bandcamp"|"Vocaroo"|"SoundCloud"|"Mixcloud"|"ReverbNation",Helper)=>"Public single audio file if the helper finds an eligible HTTPS stream. No login, playlists or DRM.",
            (_,Helper)=>"Public single-file MP4 if the helper finds a matching HTTPS stream. No login or DRM.",
            (_,Direct)=>"Direct HTTP transfer. No site account is used.",
            _=>"Public links explicitly exposed on the page. No browser challenges or sign-in.",
        }
    }
}
pub(crate) fn route(u: &Url, saved: &str) -> Route {
    let h = u.host_str().unwrap_or_default();
    let path = u.path();
    let key = |service, mode| Route { service, mode };
    if h == "jdlean.invalid" && path.starts_with("/tor/") {
        return key("TorBox", Profile);
    }
    if h == "jdlean.invalid" && path.starts_with("/mega/") {
        return key("MEGA", Profile);
    }
    if hosts::video(u).is_some() || crate::youtube_list::collection(u).is_some() {
        return key("YouTube", Helper);
    }
    if crate::megacloud::recognised(u) {
        return key("MEGA", Native);
    }
    if crate::gofile::share(u).is_some() {
        return key("GoFile", Profile);
    }
    if plugins::at(h, "gofile.io") && path.starts_with("/download/") {
        return key("GoFile", Direct);
    }
    if hosts::bunkr_page(u) {
        return key("Bunkr", Native);
    }
    if crate::filester::route(u).is_some() {
        return key("Filester", Native);
    }
    if let Some((name, _)) = crate::storage::service(u) {
        return key(name, Native);
    }
    if crate::pcloud::share(u).is_some() {
        return key("pCloud", Native);
    }
    if crate::pixeldrain::route(u).is_some() {
        return key("Pixeldrain", Native);
    }
    if crate::pixeldrain::host(h)
        && (path.starts_with("/api/file/") || path.starts_with("/api/filesystem/"))
    {
        return key("Pixeldrain", Direct);
    }
    if let Some((name, _)) = crate::shares::simple(u) {
        return key(
            name,
            if name == "Reddit media" {
                Direct
            } else {
                Native
            },
        );
    }
    if let Some(sheet) = crate::text_links::page(u) {
        return key(
            sheet.name,
            if sheet.name == "Text list" {
                Direct
            } else {
                Review
            },
        );
    }
    if let Some(label) = crate::web_listing::folder(u) {
        return key(label, Review);
    }
    if crate::shortlinks::route(u).is_some() {
        return key("Short links", Review);
    }
    if crate::album::page(u).is_some() {
        return key("Cyberdrop", Review);
    }
    if crate::album::original(u) {
        return key("Cyberdrop files", Direct);
    }
    if let Some(g) = crate::galleries::route(u) {
        return key(g.label(), Review);
    }
    if let Some(page) = crate::filehosts::route(u) {
        return key(page.label(), Native);
    }
    if let Some(clip) = crate::clips::route(u) {
        return key(clip.name, Helper);
    }
    if hosts::public_video_page(u) {
        return key(
            if h.ends_with("vimeo.com") {
                "Vimeo"
            } else {
                "Dailymotion"
            },
            Helper,
        );
    }
    if let Some(page) = crate::public_pages::route(u) {
        return key(page.service, Review);
    }
    if let Some(page) = crate::families::route(u) {
        return key(page.label(), Review);
    }
    if let Some(t) = crate::repositories::tree(u) {
        return key(t.service(), Native);
    }
    if matches!(
        u.host_str(),
        Some("github.com" | "gitlab.com" | "huggingface.co")
    ) && crate::public::recognised(u)
    {
        return key(
            match h {
                "github.com" => "GitHub",
                "gitlab.com" => "GitLab",
                _ => "Hugging Face",
            },
            Native,
        );
    }
    if crate::list_input::playlist(u) {
        return key("Playlists", Native);
    }
    if crate::dash::route(u) {
        return key("DASH video", Native);
    }
    if crate::hls::route(u) {
        return key("HLS video", Native);
    }
    if let Some(kind) = crate::manifests::route(u) {
        return key(kind.label(), Native);
    }
    if crate::public::recognised(u) {
        return key(
            match h {
                "drive.google.com" => "Google Drive",
                "gitlab.com" => "GitLab",
                "github.com" => "GitHub",
                "bitbucket.org" => "Bitbucket",
                _ => "Hugging Face",
            },
            Native,
        );
    }
    if matches!(h, "dropbox.com" | "www.dropbox.com")
        && u.scheme() == "https"
        && (path.starts_with("/s/") || path.starts_with("/scl/fi/"))
    {
        return key("Dropbox", Native);
    }
    if matches!(h, "archive.org" | "www.archive.org" | "s3.us.archive.org")
        && (path.starts_with("/download/")
            || path
                .trim_end_matches('/')
                .strip_prefix("/details/")
                .is_some_and(crate::providers::ia_id)
            || h == "s3.us.archive.org")
    {
        return key("Internet Archive", Native);
    }
    if saved.eq_ignore_ascii_case("DirectHTTP") || saved.eq_ignore_ascii_case("directhttp.com") {
        return key("HTTP / HTTPS", Direct);
    }
    for (domain, label) in [
        ("mega.nz", "MEGA"),
        ("filester.me", "Filester"),
        ("gofile.io", "GoFile"),
        ("drive.google.com", "Google Drive"),
        ("mediafire.com", "MediaFire"),
        ("youtube.com", "YouTube"),
        ("reddit.com", "Reddit"),
        ("redd.it", "Reddit"),
        ("1fichier.com", "1fichier"),
        ("rapidgator.net", "Rapidgator"),
        ("fileboom.me", "FileBoom"),
        ("filejoker.net", "FileJoker"),
        ("hitfile.net", "HitFile"),
        ("onedrive.live.com", "OneDrive"),
        ("1drv.ms", "OneDrive"),
        ("we.tl", "WeTransfer"),
        ("wetransfer.com", "WeTransfer"),
        ("pixeldrain.com", "Pixeldrain"),
        ("krakenfiles.com", "KrakenFiles"),
        ("imgur.com", "Imgur"),
        ("vk.com", "VK Video"),
        ("github.com", "GitHub"),
    ] {
        if plugins::at(h, domain) {
            return key(label, Review);
        }
    }
    if hosts::bunkr(h) {
        return key("Bunkr", Review);
    }
    // This is a conservative label, not a claim that the file is live.
    if crate::types::category(path) != 9
        && !matches!(
            crate::types::ext(path).to_ascii_lowercase().as_str(),
            "html" | "htm" | "m3u8" | "php" | "aspx" | "mpd"
        )
    {
        return key("HTTP / HTTPS", Direct);
    }
    if crate::site_index::label(h).is_some() {
        return key("Reference sites", Review);
    }
    key("Other web links", Review)
}
pub(crate) fn hint(j: &crate::transfer::Job) -> String {
    if j.scan {
        return "Page scan".into();
    }
    if let Ok(u) = http::parse(&j.url) {
        let r = route(&u, "");
        if r.mode == Direct {
            return r.mode.label().to_owned();
        }
        if matches!(r.service, "Other web links" | "Reference sites") {
            return if crate::directory::candidate(&u) {
                "Web folder? · Expand to check"
            } else if crate::web_listing::candidate(&u) {
                "Web page · Expand to inspect"
            } else {
                "HTTP fallback"
            }
            .into();
        }
        return format!("{} · {}", r.service, r.mode.label());
    }
    "Check address".into()
}
#[derive(Default, Clone)]
pub(crate) struct Audit {
    pub rows: BTreeMap<Route, [usize; 2]>,
    pub read: [bool; 2],
}
impl Audit {
    pub(crate) fn add(&mut self, grab: bool, saved: &str, value: Option<&String>) {
        let r = classify(saved, value);
        self.rows.entry(r).or_default()[usize::from(grab)] += 1;
    }
    pub fn summary(&self) -> String {
        let mut totals = [0usize; 6];
        for (r, n) in &self.rows {
            totals[r.mode as usize] += n[0] + n[1];
        }
        format!("{} entries    ·    {} Rust    ·    {} account    ·    {} helper    ·    {} direct    ·    {} to review    ·    {} missing",
            count(totals.iter().sum()),count(totals[0]),count(totals[1]),count(totals[2]),count(totals[3]),count(totals[4]),count(totals[5]))
    }
    pub fn csv(&self) -> String {
        let mut text = "Service,Route,Downloads,LinkGrabber\n".to_string();
        for (r, n) in &self.rows {
            text.push_str(&format!(
                "{},{},{},{}\n",
                r.service,
                r.mode.label(),
                n[0],
                n[1]
            ));
        }
        text
    }
    pub fn example() -> Self {
        let mut a = Audit {
            read: [true, true],
            ..Default::default()
        };
        for (service, mode, x, y) in [
            ("Pixeldrain", Native, 124, 23),
            ("YouTube", Helper, 94, 12),
            ("GoFile", Profile, 24, 17),
            ("Bunkr", Native, 13, 16),
            ("Filester", Native, 11, 8),
            ("HTTP / HTTPS", Direct, 80, 2),
            ("Other web links", Review, 6, 3),
            ("Metadata only", Missing, 2, 1),
            ("GitHub", Native, 8, 2),
        ] {
            a.rows.insert(Route { service, mode }, [x, y]);
        }
        a
    }
}
pub(crate) fn audit(dir: &Path) -> Res<Audit> {
    let mut result = Audit::default();
    for grab in [false, true] {
        result.read[usize::from(grab)] = library::count_routes(dir, grab, &mut result).is_ok();
    }
    if !result.read.iter().any(|b| *b) {
        return Err(
            "Neither saved copy could be read. Use Keep lists to create local copies.".into(),
        );
    }
    Ok(result)
}
pub(crate) fn catalog() -> Audit {
    let mut a = Audit::default();
    for (mode,names) in [
        (Native,"Bitbucket|Bunkr|DASH video|Dropbox|Filebin|Filester|FuckingFast|GIPHY|GitHub|GitHub Gist|GitLab|Google Docs|Google Drive|Hugging Face|HLS video|ImageBam|ImgBB|imgbox|Imgur|Internet Archive|KrakenFiles|MediaFire|MEGA|Metalink|RSS / Atom|OneDrive|Pastebin|Playlists|pCloud|Pixeldrain|Postimages|Sendspace|SourceForge|Web directory|Wikimedia Commons|Yandex Disk"),
        (Profile,"GoFile|TorBox|MEGA"),
        (Review,"Short links|Cyberdrop|Reference sites|Paste2|Paste.ee|JustPaste.it|Web page|IMDb video lists|Google Drive folders|MediaFire folders|SourceForge folders|1fichier|FileBoom|Keep2Share|TezFiles|Rapidgator|HitFile|Turbobit|Saint|Reddit|Imgur albums|imgbox albums|Postimages albums|ImageBam albums|ImgBB albums|XFileSharing|YetiShare|KVS video|YetiShare folders|XFileSharing folders"),
        (Direct,"Cyberdrop files|Text list|GoFile|HTTP / HTTPS|Reddit media"),
        (Helper,"Audiomack|Bandcamp|Vocaroo|SoundCloud|Mixcloud|ReverbNation|Facebook|Instagram|Bilibili|Videa|TED|Wistia|Vidyard|VideoPress|PeerTube|PornHub|9GAG|BitChute|Coub|Dailymotion|Eporner|Flickr|IMDb|Kick clips|Newgrounds|OK.ru|RedGIFs|Rumble|Streamable|TikTok|TNAFlix|Twitch clips|Txxx|Vimeo|VK Video|X / Twitter|xHamster|XNXX|XVideos|YouTube"),
    ]{
        for service in names.split('|'){a.rows.insert(Route{service,mode},[0,0]);}
    }
    a
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn different_services_and_route_types_filter_separately() {
        let catalog = catalog();
        for row in catalog.rows.keys() {
            let filter = row.filter();
            let matches = catalog
                .rows
                .keys()
                .filter(|r| filter.split_whitespace().all(|word| r.matches(word)))
                .count();
            assert_eq!(matches, 1, "{filter}");
        }
        assert!(classify("DirectHTTP", None).matches("plugin:review,missing"));
        assert!(!classify("DirectHTTP", None).matches("plugin:direct"));
    }
    #[test]
    fn no_personal_strings() {
        let mut a = Audit::default();
        for (s, service, mode) in [
            ("https://gofile.io/d/ABC123", "GoFile", Profile),
            ("https://gofile.io/download/web/test", "GoFile", Direct),
            ("https://filester.me/d/Sample", "Filester", Native),
            ("https://pixeldrain.com/u/Example", "Pixeldrain", Native),
            ("https://bunkr.si/f/test", "Bunkr", Native),
            ("https://youtu.be/abcd1234XYZ", "YouTube", Helper),
            (
                "https://drive.google.com/drive/folders/demo",
                "Google Drive folders",
                Review,
            ),
            (
                "https://downloads.example.org/SAMPLE_PRIVATE.zip",
                "HTTP / HTTPS",
                Direct,
            ),
            (
                "https://private.example.org/PRIVATE_ID",
                "Other web links",
                Review,
            ),
        ] {
            let u = http::parse(s).unwrap();
            assert_eq!(route(&u, ""), Route { service, mode });
            a.add(true, "PRIVATE", Some(&s.to_string()));
        }
        a.add(false, "SECRET", None);
        let csv = a.csv();
        assert!(!csv.to_lowercase().contains("private"));
        assert!(!csv.contains("SECRET"));
        assert!(!csv.contains("://"));
        assert!(a.summary().contains("10 entries"));
    }
}
