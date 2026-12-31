#[path = "collection_queue.rs"]
mod collection_queue;
use crate::{
    archive, engine,
    library::{size, Res},
    transfer::{self, Job, Limit, Phase, Progress},
    types, vault,
};
use collection_queue::Batch;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{atomic::Ordering::Relaxed, mpsc, Arc},
    thread,
    time::Instant,
};
#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub folder: String,
    pub slots: usize,
    pub per_host: usize,
    pub chunks: usize,
    pub rate: u64,
    pub retries: usize,
    #[serde(default)]
    pub gofile: String,
    #[serde(default)]
    pub hours: String,
    #[serde(default)]
    pub group_types: bool,
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub auto_extract: bool,
    #[serde(default)]
    pub copy_off: bool,
    #[serde(default)]
    pub names_off: bool,
    #[serde(default)]
    pub yt_quality: u8,
}
impl Settings {
    pub fn from_jd(root: &Path) -> Self {
        let x = fs::read(root.join("cfg/org.jdownloader.settings.GeneralSettings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .unwrap_or_default();
        let int = |k: &str, otherwise: u64, max: usize| {
            (x[k].as_u64().unwrap_or(otherwise) as usize).clamp(1, max)
        };
        let folder = x["defaultdownloadfolder"]
            .as_str()
            .filter(|v| engine::directory(v))
            .map(|s| s.to_owned())
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                    .join("Downloads")
                    .to_string_lossy()
                    .to_string()
            });
        Self {
            folder,
            slots: int("maxsimultanedownloads", 3, 12),
            per_host: int("maxsimultanedownloadsperhost", 1, 12),
            chunks: int("maxchunksperfile", 1, 8),
            rate: if x["downloadspeedlimitenabled"] == true {
                x["downloadspeedlimit"].as_u64().unwrap_or(0) / 1024
            } else {
                0
            },
            retries: 2,
            gofile: String::new(),
            hours: String::new(),
            group_types: false,
            auto_extract: false,
            copy_off: false,
            names_off: false,
            yt_quality: 0,
            rules: String::new(),
        }
    }
    fn minutes(s: &str) -> Option<u32> {
        let (h, m) = s.split_once(':')?;
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then(|| h * 60 + m)
    }
    fn window(&self) -> Option<(u32, u32)> {
        let (a, b) = self.hours.split_once('-')?;
        let (a, b) = (Self::minutes(a.trim())?, Self::minutes(b.trim())?);
        (a != b).then_some((a, b))
    }
    fn permits(&self, n: u32) -> bool {
        self.window().map_or(self.hours.is_empty(), |(a, b)| {
            if a < b {
                n >= a && n < b
            } else {
                n >= a || n < b
            }
        })
    }
    pub fn valid(&self) -> bool {
        (1..=12).contains(&self.slots)
            && (1..=12).contains(&self.per_host)
            && (1..=8).contains(&self.chunks)
            && self.yt_quality <= 8
            && self.retries <= 6
            && self.rate <= 10_000_000
            && (self.hours.is_empty() || self.window().is_some())
    }
}
#[derive(Serialize, Deserialize)]
struct Saved {
    settings: Settings,
    jobs: Vec<Job>,
    // Persist the partition with the jobs so promoting a link requires just one atomic write.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    grabbed: HashSet<String>,
}
struct Active {
    p: Arc<Progress>,
    when: Instant,
    last: u64,
    speed: u64,
}
enum Event {
    Listed(String, Res<crate::expand::Found>),
    File(String, Res<transfer::Finished>),
    Collection(String, Vec<crate::hosts::Seed>),
    Zip(String, Res<String>),
    Plugin(Vec<String>, Res<String>),
}
/// Link dialog choices. A scan starts the crawler and adds its results paused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AddMode {
    Paused,
    Start,
    Scan,
    Grab,
}

pub struct Queue {
    path: PathBuf,
    _lock: Option<fs::File>,
    data: Saved,
    active: HashMap<String, Active>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    expansion: Option<Batch>,
    limit: Arc<Limit>,
    pub message: String,
    pub password: String,
    pub error: String,
    pub selected: HashSet<String>,
    pub handoff: bool,
    pub extracting: bool,
    pending_archives: std::collections::VecDeque<(String, String)>,
    pub hold: bool,
    pub lookups: crate::names::Lookups,
    last_render: Instant,
}
impl Queue {
    pub fn open(path: PathBuf, jd: &Path, simulate: bool) -> Self {
        let mut error = String::new();
        let lock = if simulate {
            None
        } else {
            match vault::lock(&path) {
                Ok(f) => Some(f),
                Err(e) => {
                    error = e;
                    None
                }
            }
        };

        let file = path.join("transfers.dat");
        let mut data = Saved {
            settings: Settings::from_jd(jd),
            grabbed: HashSet::new(),
            jobs: vec![],
        };
        if file.exists() && lock.is_some() {
            match vault::read::<Saved>(&file) {
                Ok(s)
                    if s.settings.valid()
                        && s.jobs.iter().all(|j| {
                            j.id.len() == 32
                                && j.id.bytes().all(|c| c.is_ascii_hexdigit())
                                && engine::directory(&j.folder)
                                && j.name == crate::transport::clean(&j.name)
                        }) =>
                {
                    data = s
                }
                _ => {
                    error = "Could not read the protected transfer list. Existing data kept.".into()
                }
            }
        }
        for j in &mut data.jobs {
            if j.status == Phase::Plugin
                && j.youtube_item()
                && j.note == "Plugin required · HTTP 403"
            {
                j.status = Phase::Problem;
                j.note = "Previous YouTube 403. Resume to retry with the media helper.".into();
            }

            if j.status == Phase::Checking {
                j.status = Phase::Complete;
                j.note = "Check the extraction folder.".into()
            }
            if j.status.busy() || j.status == Phase::Ready {
                j.status = Phase::Paused;
                j.note = "Resume when ready.".into()
            }
        }
        let pending = &data.jobs;
        if !data.grabbed.is_empty() {
            let ids: HashSet<_> = pending
                .iter()
                .filter(|j| j.status == Phase::Paused)
                .map(|j| j.id.as_str())
                .collect();
            data.grabbed.retain(|id| ids.contains(id.as_str()));
        }
        let (tx, rx) = mpsc::channel();
        let limit = Arc::new(Limit::new(data.settings.rate));
        Self {
            path: file,
            _lock: lock,
            data,
            active: HashMap::new(),
            tx,
            rx,
            expansion: None,
            limit,
            message: String::new(),
            password: String::new(),
            error,
            selected: HashSet::new(),
            handoff: false,
            extracting: false,
            pending_archives: Default::default(),
            hold: false,
            lookups: Default::default(),
            last_render: Instant::now(),
        }
    }
    pub fn account_dir(&self) -> Res<PathBuf> {
        if self._lock.is_none() || !self.error.is_empty() {
            return Err("Queue unavailable. Close other JD Lean windows.".into());
        }
        Ok(self.path.parent().unwrap().to_owned())
    }
    pub fn cfg(&self) -> &Settings {
        &self.data.settings
    }
    pub fn jobs(&self) -> &[Job] {
        &self.data.jobs
    }
    pub fn busy(&self) -> bool {
        !self.active.is_empty()
            || self.extracting
            || self.handoff
            || self.expansion.is_some()
            || self.lookups.len() > 0
    }
    pub fn save(&mut self) -> Res<()> {
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        if self._lock.is_some() {
            if let Err(e) = vault::save(&self.path, &self.data) {
                self.error = e.clone();
                return Err(e);
            }
        }
        Ok(())
    }
    // Additions can fail without damaging the existing queue. Reserve space
    // for progress notes, checksums and completion metadata after Start.
    fn save_addition(&mut self) -> Res<()> {
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        if self._lock.is_some() {
            let reserve = self.jobs().len().saturating_mul(160).min(8 * 1024 * 1024);
            vault::save_with_limit(&self.path, &self.data, 31 * 1024 * 1024 - reserve)?;
        }
        Ok(())
    }
    fn existing_links(&self) -> HashSet<&str> {
        self.jobs()
            .iter()
            .filter(|j| j.status != Phase::Sent)
            .map(|j| j.url.as_str())
            .collect()
    }
    pub fn toggle_copy(&mut self) -> Res<()> {
        self.account_dir()?;
        self.data.settings.copy_off = !self.data.settings.copy_off;
        if let Err(e) = self.save() {
            self.data.settings.copy_off = !self.data.settings.copy_off;
            return Err(e);
        }
        Ok(())
    }
    pub fn quality(&mut self, choice: i32) -> Res<usize> {
        if !(0..=8).contains(&choice) {
            return Err("Choose a supported quality.".into());
        }
        let mut edits = Vec::new();
        for (i, j) in self.data.jobs.iter_mut().enumerate() {
            if self.selected.contains(&j.id) && j.can_quality() {
                edits.push((i, j.yt_quality, j.done, j.size, j.note.clone()));
                if j.yt_quality != choice as u8 && j.status == Phase::Problem {
                    j.done = 0;
                    j.size = 0;
                    j.note = "Quality changed. Resume to fetch the selected format from the start."
                        .into();
                }
                j.yt_quality = choice as u8;
            }
        }
        if edits.is_empty() {
            return Err("Choose a YouTube or DASH link before starting it.".into());
        }
        if let Err(e) = self.save() {
            for (i, q, done, size, note) in edits {
                let j = &mut self.data.jobs[i];
                j.yt_quality = q;
                j.done = done;
                j.size = size;
                j.note = note;
            }
            return Err(e);
        }
        Ok(edits.len())
    }
    pub fn schedule_names(&mut self, start: usize, selected: bool) -> usize {
        if self.account_dir().is_err() || !selected && self.cfg().names_off {
            return 0;
        }
        let mut count = 0;
        for j in self.data.jobs.iter().skip(start) {
            if self.in_grabber(&j.id) && crate::expand::offer(j) {
                continue;
            }
            if (!selected || self.selected.contains(&j.id)) && self.lookups.push(j, selected) {
                count += 1
            }
        }
        count
    }
    pub fn in_grabber(&self, id: &str) -> bool {
        self.data.grabbed.contains(id)
    }
    pub fn grabbed_count(&self) -> usize {
        self.data.grabbed.len()
    }
    pub fn copied(&mut self, text: &str) -> Res<String> {
        if self.cfg().copy_off {
            return Err("Clipboard monitoring is off.".into());
        }
        self.paste(text)
    }
    pub fn paste(&mut self, text: &str) -> Res<String> {
        let urls = crate::clipboard::links(text);
        if urls.is_empty() {
            return Err("No eligible public HTTP or HTTPS links found.".into());
        }
        self.add(
            &urls.join("\n"),
            &self.cfg().folder.clone(),
            "",
            "",
            "",
            AddMode::Grab,
        )
    }

    pub fn promote(&mut self, ids: &HashSet<String>, start: bool) -> Res<String> {
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        if self.handoff || ids.is_empty() || !ids.is_subset(&self.data.grabbed) {
            return Err("Select collected links first.".into());
        }
        let rows: Vec<usize> = self
            .jobs()
            .iter()
            .enumerate()
            .filter_map(|(i, j)| ids.contains(&j.id).then_some(i))
            .collect();
        if rows.len() != ids.len() || rows.iter().any(|&i| self.jobs()[i].status != Phase::Paused) {
            return Err("The link list changed. Please select again.".into());
        }
        if self.checking(ids) {
            return Err("Wait for Expand to finish or cancel it.".into());
        }
        if rows
            .iter()
            .any(|&i| crate::expand::required(&self.jobs()[i]))
        {
            return Err(
                "Select the folder or playlist and choose Expand first. No links have moved."
                    .into(),
            );
        }
        if start {
            let folders = rows
                .iter()
                .map(|&i| self.jobs()[i].folder.as_str())
                .collect::<HashSet<_>>();
            if folders.iter().any(|s| !Path::new(s).is_dir()) {
                return Err(
                    "Destination unavailable. Choose Edit and set an existing folder.".into(),
                );
            }
        }
        for &idx in &rows {
            let job = &mut self.data.jobs[idx];
            self.data.grabbed.remove(&job.id);
            if start {
                job.status = Phase::Ready;
            }
        }
        if let Err(e) = self.save() {
            for &idx in &rows {
                let j = &mut self.data.jobs[idx];
                j.status = Phase::Paused;
                self.data.grabbed.insert(j.id.clone());
            }
            return Err(e);
        }
        let note = if start && self.hold {
            "waiting for Hold to be released"
        } else if start {
            "queued for download"
        } else {
            "moved to Downloads paused"
        };
        Ok(format!("{} {note}.", rows.len()))
    }
    pub fn overall_speed(&self) -> u64 {
        self.active
            .values()
            .map(|v| v.speed)
            .fold(0, u64::saturating_add)
    }
    pub fn configure(&mut self, s: Settings) -> Res<()> {
        crate::rules::parse(&s.rules)?;
        if !s.valid() || !engine::directory(&s.folder) || !Path::new(&s.folder).is_dir() {
            return Err("Check folder, limits and optional start window (HH:MM-HH:MM).".into());
        }
        if s.names_off && !self.cfg().names_off {
            self.lookups.cancel()
        }
        self.limit.change(s.rate);
        self.data.settings = s;
        self.save()
    }
    pub fn add(
        &mut self,
        links: &str,
        folder: &str,
        package: &str,
        name: &str,
        hash: &str,
        mode: AddMode,
    ) -> Res<String> {
        let start = matches!(mode, AddMode::Start | AddMode::Scan);
        let collecting = mode == AddMode::Grab;
        let scan = mode == AddMode::Scan;
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        let source: Vec<_> = links
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if source.is_empty() || source.len() > 500 || links.len() > 1_000_000 {
            return Err("Enter between 1 and 500 file links.".into());
        }
        if source.len() != 1 && (!hash.trim().is_empty() || !name.trim().is_empty()) {
            return Err("A custom name or SHA-256 needs a single link.".into());
        }
        if scan
            && (source.len() != 1
                || !name.trim().is_empty()
                || !hash.trim().is_empty()
                || crate::hosts::from_saved(source[0]).is_none())
        {
            return Err(
                "Scan one public HTML page at a time. Leave the file name and hash empty.".into(),
            );
        }
        let existing = self.existing_links();
        let mut seen = HashSet::with_capacity(source.len());
        let mut added = Vec::new();
        let total = source.len();
        let rules = crate::rules::parse(&self.cfg().rules)?;
        let mut excluded = 0;

        for s in source {
            let address = crate::hosts::canonical(s).ok_or("Use a supported HTTP(S) link.")?;
            let mut j = Job::new_job(&address, folder, package, name, hash, collecting)?;
            j.scan = scan;
            if collecting && crate::expand::required(&j) && (j.custom || !j.checksum.is_empty()) {
                return Err("Clear the single-file name and checksum before collecting a folder or playlist. Choose Expand first.".into());
            }
            if j.quality_item() {
                j.yt_quality = self.cfg().yt_quality
            }
            if !scan && self.cfg().group_types && package.trim().is_empty() {
                j.package = types::LABELS[j.category() as usize].to_owned();
            }
            if existing.contains(j.url.as_str()) || !seen.insert(j.url.clone()) {
                continue;
            }
            if !start {
                j.status = Phase::Paused
            }
            if scan || crate::rules::accept(&rules, &mut j) {
                added.push(j);
            } else {
                excluded += 1;
            }
        }
        let n = added.len();
        if n == 0 {
            return Err(format!(
                "Nothing added. {excluded} excluded by rules, {} duplicates.",
                total - excluded
            ));
        }
        let before = self.data.jobs.len();
        if collecting {
            self.data.grabbed.extend(added.iter().map(|j| j.id.clone()));
        }
        self.data.jobs.extend(added);
        if let Err(e) = self.save_addition() {
            if collecting {
                for j in &self.data.jobs[before..] {
                    self.data.grabbed.remove(&j.id);
                }
            }
            self.data.jobs.truncate(before);
            return Err(e);
        }
        Ok(format!(
            "{n} added   ·   {} duplicates skipped   ·   {excluded} excluded by rules",
            total - n - excluded
        ))
    }
    fn prepare_links(
        &self,
        links: Vec<crate::hosts::Seed>,
        into: Option<(String, String)>,
        collecting: bool,
    ) -> Res<(Vec<Job>, usize, usize)> {
        if links.len() > crate::plugins::MAX_FILES {
            return Err("Import up to 5,000 links at a time.".into());
        }
        self.prepare_selection(links, into, collecting)
    }
    fn prepare_selection(
        &self,
        links: Vec<crate::hosts::Seed>,
        into: Option<(String, String)>,
        collecting: bool,
    ) -> Res<(Vec<Job>, usize, usize)> {
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        if links.len() > crate::library::SAVED_BATCH {
            return Err("Select up to 25,000 saved files per copy.".into());
        }
        let existing = self.existing_links();
        let mut known = HashSet::with_capacity(links.len());
        let mut list = vec![];
        let rules = crate::rules::parse(&self.cfg().rules)?;
        let mut excluded = 0;
        let mut dup = 0;
        // Every entry shares this destination. Validate it on the first new download.
        // LinkGrabber intentionally accepts offline removable destinations.
        let mut skip_disk_check = collecting;
        for seed in links {
            let address = crate::transport::parse(&seed.url)?.to_string();
            if existing.contains(address.as_str()) || !known.insert(address.clone()) {
                dup += 1;
                continue;
            }
            let (folder, package) = if let Some((dir, pkg)) = &into {
                (
                    dir.as_str(),
                    if pkg.is_empty() {
                        seed.package.as_str()
                    } else {
                        pkg.as_str()
                    },
                )
            } else {
                (self.cfg().folder.as_str(), seed.package.as_str())
            };
            let mut job = Job::new_job(
                &address,
                folder,
                package,
                "",
                &seed.checksum,
                skip_disk_check,
            )?;
            skip_disk_check = true;
            if job.quality_item() {
                job.yt_quality = self.cfg().yt_quality
            }
            if !seed.name.is_empty()
                && seed.name != "(address hidden)"
                && seed.name != "Untitled file"
            {
                job.name = crate::transport::clean(&seed.name)
            }
            if job.host == "jdlean.invalid" {
                job.host = if job.url.contains(".invalid/mega/") {
                    "MEGA cloud"
                } else {
                    "TorBox cloud"
                }
                .into();
            }
            job.status = Phase::Paused;
            if crate::rules::accept(&rules, &mut job) {
                list.push(job)
            } else {
                excluded += 1;
            }
        }
        Ok((list, dup, excluded))
    }
    pub(crate) fn import_list(&mut self, doc: &str, kind: &str) -> Res<String> {
        let msg = self.collect_seeds(crate::list_input::parse(doc, kind, None)?)?;
        Ok(if kind == "crawljob" {
            format!("{msg}   ·   Jobs only import links, names and packages.")
        } else {
            msg
        })
    }
    pub fn bring(
        &mut self,
        links: Vec<crate::hosts::Seed>,
        skipped: usize,
        into: Option<(String, String)>,
    ) -> Res<String> {
        let (list, dup, excluded) = self.prepare_links(links, into, false)?;
        let count = list.len();
        self.append_paused(list, false)?;
        Ok(format!("{count} copied paused    ·    {dup} duplicates    ·    {excluded} filtered    ·    {skipped} unsupported. Review before resuming."))
    }
    fn append_paused(&mut self, list: Vec<Job>, grab: bool) -> Res<()> {
        if list.is_empty() {
            return Ok(());
        }
        let before = self.data.jobs.len();
        if grab {
            self.data.grabbed.extend(list.iter().map(|j| j.id.clone()));
        }
        self.data.jobs.extend(list);
        if let Err(e) = self.save_addition() {
            for j in self.data.jobs.drain(before..) {
                self.data.grabbed.remove(&j.id);
            }
            return Err(e);
        }
        Ok(())
    }
    pub fn regroup(&mut self, ids: &HashSet<String>, pkg: &str) -> Res<String> {
        if !self.error.is_empty() || pkg.trim().is_empty() || ids.is_empty() {
            return Err("Select files and enter a package name.".into());
        }
        for j in &mut self.data.jobs {
            if ids.contains(&j.id) {
                j.package = pkg.trim().to_owned()
            }
        }
        self.save()?;
        Ok("Updated package.".into())
    }
    pub fn waiting(&self) -> bool {
        !self.hold
            && !self.cfg().hours.is_empty()
            && self.error.is_empty()
            && self.jobs().iter().any(|j| j.status == Phase::Ready)
    }
    fn available(&self) -> Option<usize> {
        if self.hold {
            return None;
        }
        if !self.cfg().hours.is_empty() {
            use chrono::Timelike;
            let now = chrono::Local::now();
            if !self.cfg().permits(now.hour() * 60 + now.minute()) {
                return None;
            }
        }
        let mut byhost: HashMap<&str, usize> = HashMap::new();
        for j in self
            .jobs()
            .iter()
            .filter(|j| self.active.contains_key(&j.id))
        {
            *byhost.entry(&j.host).or_default() += 1
        }
        self.jobs()
            .iter()
            .enumerate()
            .filter(|(_, j)| {
                j.status == Phase::Ready
                    && !self.in_grabber(&j.id)
                    && byhost.get(j.host.as_str()).copied().unwrap_or_default()
                        < self.cfg().per_host
            })
            .max_by_key(|(i, j)| (j.priority, std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
    }
    pub fn tick(&mut self) -> bool {
        if self._lock.is_none() {
            return false;
        }
        let naming = self.lookups.len() != 0;
        let mut dirty = self
            .lookups
            .poll(&mut self.data.jobs, self.path.parent().unwrap());
        if naming
            && self.lookups.len() == 0
            && (self.message.starts_with("Copied link added. Looking")
                || self.message.starts_with("Looking up "))
        {
            self.message = "Name checks finished. Select a file to see details.".into();
            dirty = true;
        }
        while let Ok(event) = self.rx.try_recv() {
            dirty = true;
            match event {
                Event::Listed(id, result) => self.accept_listing(&id, result),
                Event::Collection(id, items) => {
                    self.active.remove(&id);
                    if let Some(idx) = self.jobs().iter().position(|j| j.id == id) {
                        let job = self.data.jobs.remove(idx);
                        if job.status == Phase::Stopping {
                            self.data.jobs.insert(
                                idx,
                                Job {
                                    status: Phase::Paused,
                                    ..job
                                },
                            );
                        } else if job.custom || !job.checksum.is_empty() {
                            self.data.jobs.insert(
                                idx,
                                Job {
                                    status: Phase::Problem,
                                    note: "Remove single-file options to import an album.".into(),
                                    ..job
                                },
                            );
                        } else {
                            self.data.jobs.insert(idx, job);
                            match self.replace_collection(idx, items, false) {
                                Ok(s) => {
                                    self.selected.remove(&id);
                                    self.message = s;
                                }
                                Err(e) => {
                                    self.data.jobs[idx].status = Phase::Problem;
                                    self.data.jobs[idx].note = e;
                                }
                            }
                        }
                    }
                }
                Event::File(id, r) => {
                    let actual = self
                        .active
                        .remove(&id)
                        .and_then(|a| a.p.video_format.lock().ok().map(|s| s.clone()))
                        .unwrap_or_default();
                    if let Some(j) = self.data.jobs.iter_mut().find(|j| j.id == id) {
                        match r {
                            Ok(f) => {
                                j.status = Phase::Complete;
                                j.done = f.size;
                                j.size = f.size;
                                j.name = f.file;
                                j.hash = f.hash;
                                j.note = "SHA-256 calculated".into();
                                if !j.checksum.is_empty() {
                                    j.note = "SHA-256 verified".into()
                                }
                                if !actual.is_empty() {
                                    j.note = format!("{actual}  ·  {}", j.note)
                                }
                                if self.data.settings.auto_extract
                                    && archive::supported(&j.name)
                                    && !j.name.to_ascii_lowercase().contains(".part")
                                {
                                    j.status = Phase::Checking;
                                    self.pending_archives.push_back((id, String::new()));
                                }
                            }
                            Err(e) => {
                                let e = if j.youtube_item() && e.starts_with("Plugin required") {
                                    "YouTube declined the stream. Try Quality or Firefox."
                                        .to_string()
                                } else {
                                    e
                                };
                                j.status = if j.status == Phase::Stopping || e == "Paused" {
                                    Phase::Paused
                                } else if e.starts_with("Plugin required") {
                                    Phase::Plugin
                                } else {
                                    Phase::Problem
                                };
                                j.note = e
                            }
                        }
                    }
                }
                Event::Zip(id, r) => {
                    self.extracting = false;
                    if let Some(j) = self.data.jobs.iter_mut().find(|j| j.id == id) {
                        j.status = Phase::Complete;
                        j.note = r.unwrap_or_else(|e| e);
                        self.message = j.note.clone()
                    }
                }
                Event::Plugin(ids, r) => {
                    self.handoff = false;
                    match r {
                        Ok(msg) => {
                            for j in self.data.jobs.iter_mut().filter(|j| ids.contains(&j.id)) {
                                j.status = Phase::Sent;
                                j.note = "Manage this transfer in JDownloader.".into()
                            }
                            self.message = msg
                        }
                        Err(e) => self.message = e,
                    }
                }
            }
        }
        self.extract_next();
        if !dirty && self.active.is_empty() && self.error.is_empty() && self.available().is_none() {
            return false;
        }
        if !dirty && !self.active.is_empty() && self.last_render.elapsed().as_millis() < 225 {
            return false;
        }
        self.last_render = Instant::now();
        for j in &mut self.data.jobs {
            if let Some(a) = self.active.get_mut(&j.id) {
                let p = &a.p;
                j.done = p.done.load(Relaxed);
                j.size = p.size.load(Relaxed);
                let elapsed = a.when.elapsed().as_secs_f64();
                if elapsed >= 0.48 {
                    a.speed = (j.done.saturating_sub(a.last) as f64 / elapsed) as u64;
                    a.last = j.done;
                    a.when = Instant::now()
                }
                if let Ok(name) = p.filename.try_lock() {
                    if !name.is_empty() {
                        j.name = name.clone()
                    }
                }
                let tries = p.attempt.load(Relaxed);
                let format = p
                    .video_format
                    .try_lock()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                j.note = if p.verify.load(Relaxed) {
                    "Checking SHA-256…".into()
                } else if tries > 0 {
                    format!("Retry {tries}")
                } else {
                    format
                };
            }
        }
        while self.error.is_empty() && self.active.len() < self.cfg().slots {
            let Some(i) = self.available() else { break };
            let cfg = self.cfg().clone();
            let account_dir = self.path.parent().unwrap().to_path_buf();
            let j = &mut self.data.jobs[i];
            j.status = Phase::Running;
            j.note.clear();
            let job = j.clone();
            dirty = true;
            let p = Arc::new(Progress::default());
            let limit = self.limit.clone();
            let tx = self.tx.clone();
            self.active.insert(
                j.id.clone(),
                Active {
                    p: p.clone(),
                    when: Instant::now(),
                    last: j.done,
                    speed: 0,
                },
            );
            thread::spawn(move || {
                let id = job.id.clone();
                let errid = id.clone();
                let result = std::panic::catch_unwind(|| {
                    let u = match crate::transport::parse(&job.url) {
                        Ok(v) => v,
                        Err(e) => return Event::File(id, Err(e)),
                    };
                    let host = u.host_str().unwrap_or_default();
                    if !job.scan && crate::hls::route(&u) && !crate::public::recognised(&u) {
                        use crate::transfer::hls_transfer::{run, ResultItem};
                        return match run(&job, &u, &p, &limit, cfg.retries) {
                            Ok(ResultItem::File(f)) => Event::File(id, Ok(f)),
                            Ok(ResultItem::Choices(items)) => Event::Collection(id, items),
                            Err(e) => Event::File(id, Err(e)),
                        };
                    }
                    let book = if (!job.scan || host == "jdlean.invalid")
                        && crate::accounts::route(&u).is_some()
                    {
                        match crate::accounts::Book::load(&account_dir) {
                            Ok(v) => v,
                            Err(e) => return Event::File(id, Err(e)),
                        }
                    } else {
                        crate::accounts::Book::default()
                    };
                    let profile = book.routes(&job.url);
                    let legacy = if book.profiles.iter().any(|a| a.access.provider() == 4) {
                        ""
                    } else {
                        cfg.gofile.as_str()
                    };
                    drop(book);
                    if crate::megacloud::is_share(host)
                        || (host == "jdlean.invalid" && u.path().starts_with("/mega/"))
                    {
                        return match crate::megacloud::run(&job, &p, &limit, profile.as_ref()) {
                            Ok(crate::megacloud::Output::File(f)) => Event::File(id, Ok(f)),
                            Ok(crate::megacloud::Output::Many(items)) => {
                                Event::Collection(id, items)
                            }
                            Err(e) => Event::File(id, Err(e)),
                        };
                    }
                    match crate::providers::resolve(&job, &p, profile.as_ref(), legacy) {
                        Ok(crate::hosts::Plan::One(resolved)) => Event::File(
                            id,
                            transfer::run(&resolved, p, limit, cfg.chunks, cfg.retries),
                        ),
                        Ok(crate::hosts::Plan::Tracks(resolved, audio)) => Event::File(
                            id,
                            transfer::tracks(&resolved, &audio, p, limit, cfg.retries),
                        ),
                        Ok(crate::hosts::Plan::Many(items)) => Event::Collection(id, items),
                        Err(e) => Event::File(id, Err(e)),
                    }
                })
                .unwrap_or_else(|_| Event::File(errid, Err("Transfer thread stopped.".into())));
                let _ = tx.send(result);
            });
        }
        if dirty {
            let _ = self.save();
        }
        dirty || self.busy()
    }
    fn extract_next(&mut self) {
        if self.extracting {
            return;
        }
        while let Some((id, password)) = self.pending_archives.pop_front() {
            let Some(j) = self
                .data
                .jobs
                .iter()
                .find(|j| j.id == id && j.status == Phase::Checking)
            else {
                continue;
            };
            self.extracting = true;
            let path = Path::new(&j.folder).join(&j.name);
            let tx = self.tx.clone();
            thread::spawn(move || {
                let r = std::panic::catch_unwind(|| archive::extract(&path, &password))
                    .unwrap_or_else(|_| Err("Extraction stopped".into()));
                let _ = tx.send(Event::Zip(id, r));
            });
            break;
        }
    }
    pub fn revise(
        &mut self,
        folder: &str,
        name: &str,
        hash: &str,
        package: &str,
        replacement: &str,
    ) -> Res<String> {
        let replacement = replacement.trim();
        if self.checking(&self.selected) {
            return Err("Wait for Expand to finish before editing.".into());
        }
        let mut relink = None;
        let address = if replacement.is_empty() {
            None
        } else {
            if self.selected.len() != 1 {
                return Err("Select one item to replace its address.".into());
            }
            let url = crate::clipboard::address(replacement)
                .and_then(|s| crate::hosts::from_saved(&s))
                .ok_or("Enter a public file address or share without sign-in parameters.")?;
            if self
                .jobs()
                .iter()
                .any(|j| j.status != Phase::Sent && j.url == url)
            {
                return Err("That link is already in your lists.".into());
            }
            Some(url)
        };
        if !self.error.is_empty() || self.handoff {
            return Err("Queue unavailable.".into());
        }
        let mut changes = vec![];
        if self.selected.is_empty()
            || self.selected.len() > 1 && (!name.trim().is_empty() || !hash.trim().is_empty())
        {
            return Err("Select one file for name or checksum edits.".into());
        }
        for (i, j) in self
            .jobs()
            .iter()
            .enumerate()
            .filter(|(_, job)| self.selected.contains(&job.id))
        {
            if j.scan
                || !matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
                || j.done != 0
                || j.scratch().try_exists().unwrap_or(true)
            {
                return Err("Edit only paused or failed files with no partial data.".into());
            }
            let dst = if folder.is_empty() {
                j.folder.as_str()
            } else {
                folder
            };
            let mut k = Job::make(
                address.as_deref().unwrap_or(&j.url),
                dst,
                if package.trim().is_empty() {
                    &j.package
                } else {
                    package
                },
                name,
                if self.selected.len() == 1 {
                    hash
                } else {
                    &j.checksum
                },
            )?;
            if address.is_some() {
                if self.lookups.contains(&j.id)
                    || j.host == "MEGA cloud"
                    || j.host == "TorBox cloud"
                    || j.host == "jdlean.invalid"
                {
                    return Err("Finish name checks or add a new public link separately.".into());
                }
                if k.quality_item() {
                    k.yt_quality = if j.quality_item() {
                        j.yt_quality
                    } else {
                        self.cfg().yt_quality
                    };
                }
                relink = Some((j.id.clone(), k.id.clone(), self.in_grabber(&j.id)));
            } else {
                k.host = j.host.clone();
                k.checked_single = j.checked_single;
                k.yt_quality = j.yt_quality;
                k.id = j.id.clone();
            }
            k.status = Phase::Paused;
            k.priority = j.priority;
            k.added = j.added;
            let needs_list =
                (address.is_some() || self.in_grabber(&j.id)) && crate::expand::required(&k);
            if needs_list && self.selected.len() == 1 && name.trim().is_empty() {
                k.custom = false;
            } else if (address.is_none() && name.trim().is_empty()) || k.name == j.name {
                k.name = j.name.clone();
                k.custom = j.custom;
            }
            if needs_list && (k.custom || !k.checksum.is_empty()) {
                return Err(
                    "Clear the file name and expected checksum before expanding a collection."
                        .into(),
                );
            }
            if address.is_some() {
                k.note =
                    "Address replaced. Review the destination and file name before Start.".into();
            }
            changes.push((i, k));
        }
        let count = changes.len();
        for (i, k) in &mut changes {
            std::mem::swap(&mut self.data.jobs[*i], k)
        }
        if let Some((old, new, _)) = &relink {
            self.data.grabbed.remove(old);
            self.data.grabbed.insert(new.clone());
        }
        if let Err(e) = self.save_addition() {
            if let Some((old, new, grabbed)) = &relink {
                self.data.grabbed.remove(new);
                if *grabbed {
                    self.data.grabbed.insert(old.clone());
                }
            }
            for (i, old) in changes {
                self.data.jobs[i] = old;
            }
            return Err(e);
        }
        if let Some((_, new, _)) = relink {
            self.selected = HashSet::from([new]);
            return Ok("Address replaced and moved to LinkGrabber paused.".into());
        }
        Ok(format!("{count} updated and paused."))
    }
    pub fn act(&mut self, action: &str, ids: &HashSet<String>, jd: &Path) -> Res<String> {
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        if ids.is_empty() {
            return Err("Choose one or more files first.".into());
        }
        if self.handoff {
            return Err("Wait for JDownloader to respond.".into());
        }
        let mut count = 0;
        if matches!(action, "resume" | "handoff" | "extract")
            && !ids.is_disjoint(&self.data.grabbed)
        {
            return Err("First move the collected links to Downloads.".into());
        }
        match action {
            "handoff" => {
                let mut links = vec![];
                let mut keys = vec![];
                for j in self.jobs().iter().filter(|j| ids.contains(&j.id)) {
                    if j.status.busy() || matches!(j.status, Phase::Complete | Phase::Sent) {
                        return Err("Choose only paused, pending or failed transfers.".into());
                    }
                    if j.url.starts_with("https://jdlean.invalid/") {
                        return Err("Cloud account items stay in JD Lean.".into());
                    }
                    links.push(j.url.clone());
                    keys.push(j.id.clone());
                }
                if links.is_empty() {
                    return Err("No links selected.".into());
                }
                for j in self.data.jobs.iter_mut().filter(|j| ids.contains(&j.id)) {
                    j.status = Phase::Paused
                }
                self.save()?;
                self.handoff = true;
                let tx = self.tx.clone();
                let path = jd.to_path_buf();
                thread::spawn(move || {
                    let _ = tx.send(Event::Plugin(keys, engine::add(&path, &links.join("\n"))));
                });
                return Ok("Sending to JDownloader. Check for a confirmation window.".into());
            }
            "extract" => {
                let batch: Vec<_> = self
                    .jobs()
                    .iter()
                    .filter(|j| {
                        ids.contains(&j.id)
                            && j.status == Phase::Complete
                            && archive::supported(&j.name)
                    })
                    .map(|j| j.id.clone())
                    .collect();
                if batch.len() != ids.len() {
                    return Err("Choose only finished ZIP, 7z or RAR files.".into());
                }
                let password = std::mem::take(&mut self.password);
                for j in self.data.jobs.iter_mut().filter(|j| ids.contains(&j.id)) {
                    j.status = Phase::Checking;
                }
                for id in batch {
                    self.pending_archives.push_back((id, password.clone()));
                }
                self.extract_next();
                return Ok(format!(
                    "Extracting {} archive(s) into separate folders…",
                    ids.len()
                ));
            }
            "first" | "last" | "up" | "down" => {
                let grab = ids.is_subset(&self.data.grabbed);
                if !grab && !ids.is_disjoint(&self.data.grabbed) {
                    return Err("Choose files from a single list.".into());
                }
                let rows = self
                    .jobs()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, j)| (self.in_grabber(&j.id) == grab).then_some(i))
                    .collect::<Vec<_>>();
                let jobs = &mut self.data.jobs;
                if action == "up" || action == "down" {
                    let step = |from: usize, to: usize, jobs: &mut Vec<Job>| {
                        if ids.contains(&jobs[from].id) && !ids.contains(&jobs[to].id) {
                            jobs.swap(from, to);
                        }
                    };
                    if action == "up" {
                        for p in rows.windows(2) {
                            step(p[1], p[0], jobs);
                        }
                    } else {
                        for p in rows.windows(2).rev() {
                            step(p[0], p[1], jobs);
                        }
                    }
                } else {
                    // Stable partition on this list only. Other-list slots stay put.
                    let mut order = rows.clone();
                    order.sort_by_key(|&i| ids.contains(&jobs[i].id) == (action == "last"));
                    let mut pos = (0..jobs.len()).collect::<Vec<_>>();
                    let mut at = pos.clone();
                    for (dst, id) in rows.into_iter().zip(order) {
                        let src = pos[id];
                        jobs.swap(dst, src);
                        at.swap(dst, src);
                        pos[at[src]] = src;
                        pos[id] = dst;
                    }
                }
                self.save()?;
                return Ok("Queue order changed. Higher priorities still start first.".into());
            }
            "remove" => {
                self.data.jobs.retain(|j| {
                    if ids.contains(&j.id) && !j.status.busy() {
                        self.data.grabbed.remove(&j.id);
                        count += 1;
                        false
                    } else {
                        true
                    }
                });
                self.selected.clear()
            }
            _ => {
                for j in self.data.jobs.iter_mut().filter(|j| ids.contains(&j.id)) {
                    match action {
                        "pause" if j.status == Phase::Running => {
                            if let Some(a) = self.active.get(&j.id) {
                                a.p.pause.store(true, Relaxed);
                                j.status = Phase::Stopping
                            }
                        }
                        "pause" if j.status == Phase::Ready => j.status = Phase::Paused,
                        "resume"
                            if matches!(
                                j.status,
                                Phase::Problem | Phase::Paused | Phase::Plugin
                            ) =>
                        {
                            j.status = Phase::Ready;
                            j.note.clear()
                        }
                        "high" => j.priority = 1,
                        "low" => j.priority = -1,
                        "normal" => j.priority = 0,
                        _ => continue,
                    }
                    count += 1
                }
            }
        }
        self.save()?;
        Ok(if count == 0 {
            "No matching actions for these files.".into()
        } else if action == "remove" {
            format!("{count} removed from the list. Files and partial data kept.")
        } else {
            format!("{count} updated")
        })
    }
    pub fn speed(&self, id: &str) -> u64 {
        self.active.get(id).map(|v| v.speed).unwrap_or_default()
    }
    pub fn info(&self) -> String {
        let speed = self.overall_speed();
        let cfg = self.cfg();
        format!("{} running   ·   {}/s   ·   {} simultaneous   ·   {} per host   ·   {} chunk{}   ·   {}",self.active.len(),size(speed as i64),cfg.slots,cfg.per_host,cfg.chunks,if cfg.chunks==1{""}else{"s"},if cfg.rate>0{format!("{} KiB/s limit",cfg.rate)}else{"Unlimited".into()})
    }
    pub fn pause_all(&mut self) {
        self.lookups.cancel();
        self.stop_expanding();
        for j in &mut self.data.jobs {
            if j.status == Phase::Ready {
                j.status = Phase::Paused
            }
            if let Some(a) = self.active.get(&j.id) {
                a.p.pause.store(true, Relaxed);
                j.status = Phase::Stopping
            }
        }
        let _ = self.save();
    }
    pub fn demo_rows(&mut self) {
        for (i, n) in [
            "Northern Coast 4K.mp4",
            "Field recordings.zip",
            "Fedora workstation.iso",
            "Studio textures.7z",
            "Session audio.flac",
            "Design reference.pdf",
            "Landscape pack.zip",
            "Workshop recording.mkv",
            "Northern Coast · trailer.webm",
            "Northern Coast · titles.srt",
            "Northern Coast · photographs.zip",
            "Northern Coast · soundtrack.flac",
            "Northern Coast · map.pdf",
            "Northern Coast · credits.txt",
            "Northern Coast · stills.jpg",
            "Sound effects.wav",
            "Travel notes.pdf",
            "Garden textures.zip",
            "Model reference.rar",
            "Assets 01.7z",
            "Street archive.mp4",
            "Aerial survey.jpg",
            "Brochure.pdf",
        ]
        .into_iter()
        .enumerate()
        {
            let status = if i >= 8 {
                if i == 8 {
                    Phase::Running
                } else if i == 10 || i == 11 {
                    Phase::Paused
                } else {
                    Phase::Complete
                }
            } else {
                [
                    Phase::Running,
                    Phase::Ready,
                    Phase::Running,
                    Phase::Paused,
                    Phase::Complete,
                    Phase::Plugin,
                    Phase::Complete,
                    Phase::Complete,
                ][i]
                    .clone()
            };
            let total = [
                2120, 642, 4720, 1380, 196, 12, 863, 1510, 88, 1, 145, 112, 4, 1, 9, 147, 2, 256,
                362, 193, 924, 68, 12,
            ][i] * 1048576u64;
            let done = if status == Phase::Complete {
                total
            } else {
                total * [64, 0, 38, 77, 0, 0, 0, 0, 43, 0, 66, 21][i.min(11)] / 100
            };
            self.data.jobs.push(Job {
                id: i.to_string(),
                url: String::new(),
                name: n.into(),
                host: [
                    "media.example",
                    "studio.example",
                    "mirror.example",
                    "art.example",
                ][i % 4]
                    .into(),
                package: [
                    "Northern Coast",
                    "Field recordings",
                    "Operating systems",
                    "Studio textures",
                    "Studio audio",
                    "Design reference",
                    "Landscape pack",
                    "Workshop recordings",
                    "Northern Coast",
                    "Northern Coast",
                    "Northern Coast",
                    "Northern Coast",
                    "Northern Coast",
                    "Northern Coast",
                    "Northern Coast",
                    "Studio audio",
                    "Project notes",
                    "Garden textures",
                    "3D reference",
                    "Design assets",
                    "Urban film",
                    "Aerial survey",
                    "Brochures",
                ][i]
                    .into(),
                status,
                priority: if i == 0 { 1 } else { 0 },
                added: 10 - i as i64,
                checksum: String::new(),
                hash: String::new(),
                size: total,
                done,
                note: String::new(),
                folder: "D:\\Downloads".into(),
                custom: false,
                scan: false,
                checked_single: false,
                yt_quality: 0,
                playback: None,
                archive_auth: None,
            })
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intake_and_bulk_actions() {
        let dir = std::env::temp_dir();
        let folder = dir.to_str().unwrap();
        let mut q = Queue::open(dir.clone(), &dir, true);
        let mut cfg = q.cfg().clone();
        cfg.folder = folder.into();
        cfg.rules="ext jpg => exclude\next zip => high\nhost example.org => pause\next zip => package Archives".into();
        q.configure(cfg).unwrap();
        let input =
            "https://a.example.org/1.zip\nhttps://a.example.org/2.jpg\nhttps://a.example.org/3.txt";
        let result = q
            .add(input, folder, "", "", "", crate::queue::AddMode::Start)
            .unwrap();
        assert!(result.contains("1 excluded"));
        assert_eq!(q.jobs().len(), 2);
        assert!(q.jobs().iter().all(|j| j.status == Phase::Paused));
        assert_eq!(q.jobs()[0].package, "Archives");
        assert_eq!(q.jobs()[0].priority, 1);
        let key = q.jobs()[0].id.clone();
        q.selected.insert(key.clone());
        q.revise("", "renamed.zip", &"a".repeat(64), "Set 1", "")
            .unwrap();
        assert!(q.jobs()[0].custom);
        assert_eq!(q.jobs()[0].checksum, "a".repeat(64));
        q.act("last", &q.selected.clone(), &dir).unwrap();
        assert_eq!(q.jobs()[1].id, key);
        q.selected.insert(q.jobs()[0].id.clone());
        q.data.jobs[1].done = 3;
        assert!(q.revise("", "", "", "Both", "").is_err());
        assert_ne!(q.jobs()[0].package, "Both");
        q.data.jobs[1].done = 0;
        q.revise("", "", "", "Both", "").unwrap();
        assert!(q.jobs().iter().all(|j| j.package == "Both"));
        q.hold = true;
        q.act("resume", &q.selected.clone(), &dir).unwrap();
        assert!(q.available().is_none());
        q.hold = false;
        assert_eq!(q.available(), Some(1));
        q.bring(
            vec![crate::hosts::Seed {
                url: "https://cdn.example.org/down".into(),
                name: "cover.jpg".into(),
                package: "Pictures".into(),
                checksum: String::new(),
            }],
            0,
            None,
        )
        .unwrap();
        assert_eq!(q.jobs().len(), 2);
        assert!(q
            .add(
                "https://a.example.org/album",
                folder,
                "",
                "",
                "",
                crate::queue::AddMode::Scan
            )
            .is_ok());
        assert!(q.jobs().last().unwrap().scan);
        assert!(q
            .add(
                "http://127.0.0.1/p",
                folder,
                "",
                "",
                "",
                crate::queue::AddMode::Scan
            )
            .is_err());
    }
    #[test]
    fn auto_extract_two_archives_serially() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!(
            "jdlean-auto-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        let mut q = Queue::open(dir.clone(), &dir, false);
        let mut cfg = q.cfg().clone();
        cfg.folder = dir.to_str().unwrap().into();
        cfg.auto_extract = true;
        cfg.rules = "ext zip => high".into();
        q.configure(cfg).unwrap();
        for (i, n) in ["one", "two"].iter().enumerate() {
            let file = format!("{n}.zip");
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join(&file)).unwrap());
            z.start_file("note.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(n.as_bytes()).unwrap();
            z.finish().unwrap();
            q.add(
                &format!("https://example.org/{file}"),
                dir.to_str().unwrap(),
                "",
                "",
                "",
                crate::queue::AddMode::Paused,
            )
            .unwrap();
            q.tx.send(Event::File(
                q.jobs()[i].id.clone(),
                Ok(transfer::Finished {
                    file,
                    size: 12,
                    hash: "test".into(),
                }),
            ))
            .unwrap();
        }
        q.tick();
        assert!(q.extracting && q.pending_archives.len() == 1);
        let start = Instant::now();
        while q.busy() && start.elapsed().as_secs() < 10 {
            thread::sleep(std::time::Duration::from_millis(10));
            q.tick();
        }
        assert!(!q.busy());
        assert!(q
            .jobs()
            .iter()
            .all(|j| j.status == Phase::Complete && j.note.contains("Extracted")));
        drop(q);
        let q = Queue::open(dir.clone(), &dir, false);
        assert!(q.cfg().auto_extract);
        assert_eq!(q.cfg().rules, "ext zip => high");
        drop(q);
        for n in ["one", "two"] {
            let p = dir.join(n).join("note.txt");
            assert_eq!(fs::read_to_string(&p).unwrap(), n);
            fs::remove_file(p).unwrap();
            fs::remove_dir(dir.join(n)).unwrap();
            fs::remove_file(dir.join(format!("{n}.zip"))).unwrap();
        }
        for f in ["transfers.dat", "active.lock"] {
            fs::remove_file(dir.join(f)).unwrap()
        }
        fs::remove_dir(&dir).unwrap();
    }
    #[test]
    fn scheduling_and_storage() {
        let base = std::env::temp_dir();
        let dir = base.join(format!(
            "jdlean-state-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        let mut q = Queue::open(dir.clone(), &dir, false);
        let mut cfg = q.cfg().clone();
        cfg.folder = dir.to_str().unwrap().into();
        cfg.per_host = 1;
        cfg.rate = 2560;
        q.configure(cfg).unwrap();
        assert!(!Queue::open(dir.clone(), &dir, false).error.is_empty());
        let batch="https://a.example/1.bin\nhttps://a.example/1.bin\nhttps://a.example/2.bin\nhttps://b.example/3.bin";
        let added = q
            .add(
                batch,
                dir.to_str().unwrap(),
                "one",
                "",
                "",
                crate::queue::AddMode::Paused,
            )
            .unwrap();
        assert!(added.contains("1 duplicates"));
        assert!(q.available().is_none());
        assert!(q
            .add(
                "https://a.example/4.zip\nfile:///a",
                dir.to_str().unwrap(),
                "",
                "",
                "",
                crate::queue::AddMode::Paused
            )
            .is_err());
        assert_eq!(q.jobs().len(), 3);
        let all = q
            .jobs()
            .iter()
            .map(|j| j.id.clone())
            .collect::<HashSet<_>>();
        q.act("resume", &all, &dir).unwrap();
        assert_eq!(q.available(), Some(0));
        let id = q.jobs()[1].id.clone();
        let group = HashSet::from([id.clone()]);
        q.act("high", &group, &dir).unwrap();
        assert_eq!(q.available(), Some(1));
        q.active.insert(
            id.clone(),
            Active {
                p: Arc::default(),
                when: Instant::now(),
                last: 0,
                speed: 0,
            },
        );
        q.data.jobs[1].status = Phase::Running;
        assert_eq!(q.available(), Some(2));
        q.act("pause", &group, &dir).unwrap();
        assert!(q.active[&id].p.pause.load(Relaxed));
        q.regroup(&group, "renamed").unwrap();
        assert!(!String::from_utf8_lossy(&fs::read(&q.path).unwrap()).contains("a.example"));
        drop(q);
        let mut q = Queue::open(dir.clone(), &dir, false);
        assert_eq!(q.cfg().rate, 2560);
        assert_eq!(q.jobs().len(), 3);
        assert!(q.jobs().iter().all(|j| j.status == Phase::Paused));
        assert_eq!(q.jobs()[1].package, "renamed");
        q.act("remove", &group, &dir).unwrap();
        assert_eq!(q.jobs().len(), 2);
        drop(q);
        fs::write(dir.join("transfers.dat"), b"damaged").unwrap();
        let mut q = Queue::open(dir.clone(), &dir, false);
        assert!(q.save().is_err());
        drop(q);
        assert_eq!(fs::read(dir.join("transfers.dat")).unwrap(), b"damaged");
        for n in ["transfers.dat", "active.lock"] {
            fs::remove_file(dir.join(n)).unwrap()
        }
        fs::remove_dir(dir).unwrap();
    }
}
#[cfg(test)]
mod simultaneous {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::Duration,
    };
    #[test]
    fn parallel_shared_limit_and_restart() {
        let base = std::env::temp_dir();
        let dir = base.join(format!(
            "jdlean-two-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        let mut q = Queue::open(dir.clone(), &dir, false);
        let mut cfg = q.cfg().clone();
        cfg.folder = dir.to_str().unwrap().into();
        cfg.per_host = 2;
        cfg.slots = 2;
        cfg.rate = 2048;
        cfg.chunks = 1;
        cfg.retries = 0;
        q.configure(cfg).unwrap();
        let s = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = s.local_addr().unwrap();
        let files = 3;
        let bytes = 2 * 1024 * 1024;
        let t = thread::spawn(move || {
            let mut handles = vec![];
            for _ in 0..files {
                let (mut client, _) = s.accept().unwrap();
                handles.push(thread::spawn(move||{
     let mut request=[0;4096];let mut len=0;
     while !request[..len].ends_with(b"\r\n\r\n"){let n=client.read(&mut request[len..]).unwrap();assert!(n>0);len+=n}
     let idx=request[5];assert!(idx.is_ascii_digit());
     write!(client,"HTTP/1.1 200 OK\r\nContent-Length: {bytes}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n\r\n").unwrap();
     client.write_all(&vec![idx;bytes]).unwrap();
    }));
            }
            for h in handles {
                h.join().unwrap()
            }
        });
        let urls = (1..=files)
            .map(|i| format!("http://{addr}/{i}.bin"))
            .collect::<Vec<_>>()
            .join("\n");
        q.add(
            &urls,
            dir.to_str().unwrap(),
            "tester",
            "",
            "",
            crate::queue::AddMode::Paused,
        )
        .unwrap();
        let all = q
            .jobs()
            .iter()
            .map(|j| j.id.clone())
            .collect::<HashSet<_>>();
        q.act("resume", &all, &dir).unwrap();
        let start = Instant::now();
        q.tick();
        assert_eq!(q.active.len(), 2);
        assert_eq!(q.jobs()[2].status, Phase::Ready);
        while q.busy() && start.elapsed().as_secs() < 20 {
            thread::sleep(Duration::from_millis(32));
            q.tick();
            assert!(q.active.len() <= 2)
        }
        let elapsed = start.elapsed().as_secs_f64();
        assert!(elapsed >= 2.95);
        assert!(q.jobs().iter().all(|j| j.status == Phase::Complete));
        t.join().unwrap();
        drop(q);
        let q = Queue::open(dir.clone(), &dir, false);
        assert_eq!(q.jobs().len(), 3);
        assert!(q
            .jobs()
            .iter()
            .all(|j| j.status == Phase::Complete && j.hash.len() == 64));
        drop(q);
        for i in 1..=files {
            let dst = dir.join(format!("{i}.bin"));
            assert_eq!(fs::read(&dst).unwrap(), vec![b'0' + i as u8; bytes]);
            assert!(
                fs::read_to_string(dir.join(format!("{i}.bin:Zone.Identifier")))
                    .unwrap()
                    .contains("ZoneId=3")
            );
            fs::remove_file(dst).unwrap()
        }
        for n in ["transfers.dat", "active.lock"] {
            fs::remove_file(dir.join(n)).unwrap()
        }
        fs::remove_dir(dir).unwrap();
        println!("Two concurrent files, one waiting, shared cap 2 MiB/s, 6 MiB in {elapsed:.3}s");
    }
}
#[test]
fn hours() {
    let mut s = Settings::from_jd(Path::new("absent"));
    s.hours = "22:00-03:15".into();
    assert!(s.permits(23 * 60));
    assert!(s.permits(60));
    assert!(!s.permits(195));
    s.hours = "25:10-02:30".into();
    assert!(!s.valid())
}
#[test]
fn new_and_existing_clipboard_preferences_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let mut defaults = Settings::from_jd(dir.path());
    assert!(!defaults.copy_off && !defaults.names_off);
    defaults.copy_off = true;
    defaults.names_off = true;
    let stored = serde_json::to_value(&defaults).unwrap();
    let saved: Settings = serde_json::from_value(stored.clone()).unwrap();
    assert!(saved.copy_off && saved.names_off);
    let mut legacy = stored;
    legacy.as_object_mut().unwrap().remove("names_off");
    let restored: Settings = serde_json::from_value(legacy).unwrap();
    assert!(restored.copy_off && !restored.names_off);
}

#[test]
fn copy_link_is_paused_protected_and_persistent() {
    let dir = std::env::temp_dir().join(format!(
        "jd6-copy-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    ));
    fs::create_dir(&dir).unwrap();
    let mut q = Queue::open(dir.clone(), &dir, false);
    let mut cfg = q.cfg().clone();
    cfg.folder = dir.to_string_lossy().to_string();
    cfg.rules = "ext jpg => exclude\next zip => high".into();
    q.configure(cfg).unwrap();
    assert!(q.copied("https://example.test/a.jpg").is_err());
    let link = "https://example.test/synthetic.zip";
    q.copied(link).unwrap();
    assert!(q.copied(link).is_err());
    assert_eq!(q.jobs().len(), 1);
    assert_eq!(q.jobs()[0].status, Phase::Paused);
    assert_eq!(q.jobs()[0].package, "example.test");
    assert_eq!(q.grabbed_count(), 1);
    assert_eq!(q.jobs()[0].priority, 1);
    q.toggle_copy().unwrap();
    drop(q);
    let mut q = Queue::open(dir.clone(), &dir, false);
    assert_eq!(q.jobs().len(), 1);
    assert!(q.cfg().copy_off);
    assert!(q.copied("https://example.test/other.zip").is_err());
    drop(q);
    assert!(!String::from_utf8_lossy(&fs::read(dir.join("transfers.dat")).unwrap()).contains(link));
    fs::remove_dir_all(&dir).unwrap()
}

#[test]
fn copied_names_settings_and_no_background_rescan() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut q = Queue::open(dir.to_owned(), dir, false);
    let mut settings = q.cfg().clone();
    settings.folder = dir.to_str().unwrap().to_string();
    q.configure(settings.clone()).unwrap();
    q.copied("https://example.test/get?filename=Item+1.zip")
        .unwrap();
    assert_eq!(q.jobs()[0].name, "Item 1.zip");
    assert_eq!(q.schedule_names(0, false), 0);
    q.copied("https://youtu.be/YE7VzlLtp-4").unwrap();
    assert_eq!(q.schedule_names(1, false), 1);
    settings.names_off = true;
    q.configure(settings).unwrap();
    assert_eq!(q.lookups.len(), 0);
    assert_eq!(q.schedule_names(1, false), 0);
    q.selected.insert(q.jobs()[1].id.clone());
    assert_eq!(q.schedule_names(0, true), 1);
    drop(q);
    let q = Queue::open(dir.to_owned(), dir, false);
    assert!(q.cfg().names_off && !q.busy());
    assert!(q.jobs().iter().all(|j| j.status == Phase::Paused));
}
#[test]
fn quality_applies_only_to_selected_idle_videos() {
    let dir = tempfile::tempdir().unwrap();
    let mut q = Queue::open(dir.path().into(), dir.path(), false);
    let mut cfg = q.cfg().clone();
    cfg.folder = dir.path().to_str().unwrap().into();
    cfg.yt_quality = 4;
    q.configure(cfg).unwrap();
    q.copied("https://youtu.be/YE7VzlLtp-4").unwrap();
    q.copied("https://example.test/other.zip").unwrap();
    q.copied("https://www.youtube.com/shorts/abcdefghijk")
        .unwrap();
    q.selected = q.jobs().iter().map(|j| j.id.clone()).collect();
    q.data.jobs[2].done = 3;
    assert_eq!(q.jobs()[0].yt_quality, 4);
    assert!(q.quality(9).is_err());
    assert_eq!(q.quality(8).unwrap(), 1);
    drop(q);
    let q = Queue::open(dir.path().into(), dir.path(), false);
    assert_eq!(
        q.jobs().iter().map(|j| j.yt_quality).collect::<Vec<_>>(),
        [8, 0, 4]
    );
    assert_eq!(q.jobs()[0].category(), 3);
    assert_eq!(q.cfg().yt_quality, 4);
}
#[test]
fn failed_youtube_job_can_reselect_quality_after_partial_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut q = Queue::open(dir.path().into(), dir.path(), false);
    let mut cfg = q.cfg().clone();
    cfg.folder = dir.path().to_str().unwrap().into();
    q.configure(cfg).unwrap();
    q.copied("https://youtu.be/YE7VzlLtp-4").unwrap();
    q.selected = q.jobs().iter().map(|j| j.id.clone()).collect();
    let j = &mut q.data.jobs[0];
    j.status = Phase::Problem;
    j.note = "Network response ended early".into();
    j.size = 225443840;
    j.done = 8096;
    assert!(j.can_quality());
    assert_eq!(q.quality(5).unwrap(), 1);
    let j = &q.jobs()[0];
    assert_eq!((j.done, j.size, j.yt_quality), (0, 0, 5));
    assert_eq!(j.status, Phase::Problem);
}
#[test]
fn previous_video_403_is_retryable_and_delete_keeps_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut q = Queue::open(dir.to_owned(), dir, false);
    let mut cfg = q.cfg().clone();
    cfg.folder = dir.to_str().unwrap().into();
    q.configure(cfg).unwrap();
    q.copied("https://youtu.be/YE7VzlLtp-4").unwrap();
    q.copied("https://example.test/keep.zip").unwrap();
    for j in &mut q.data.jobs {
        j.status = Phase::Plugin;
        j.note = "Plugin required · HTTP 403".into();
    }
    q.save().unwrap();
    drop(q);
    let mut q = Queue::open(dir.to_owned(), dir, false);
    assert_eq!(q.jobs()[0].status, Phase::Problem);
    assert!(q.jobs()[0].note.contains("Resume"));
    assert_eq!(q.jobs()[1].status, Phase::Plugin);
    q.data.jobs[0].status = Phase::Running;
    let keep = dir.join("keep.zip");
    fs::write(&keep, b"do not touch").unwrap();
    let ids = q.jobs().iter().map(|j| j.id.clone()).collect();
    q.act("remove", &ids, dir).unwrap();
    assert_eq!(q.jobs().len(), 1);
    assert_eq!(q.jobs()[0].status, Phase::Running);
    assert_eq!(fs::read(keep).unwrap(), b"do not touch");
}

#[test]
fn grabber_survives_reload_and_promotes_only_requested_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut q = Queue::open(dir.into(), dir, false);
    let mut cfg = q.cfg().clone();
    cfg.folder = dir.to_string_lossy().into();
    q.configure(cfg).unwrap();
    q.add(
        "https://media.test/saved.mp4",
        &dir.to_string_lossy(),
        "existing",
        "",
        "",
        AddMode::Paused,
    )
    .unwrap();
    q.copied("https://media.test/saved.mp4 https://media.test/a.zip\nhttps://media.test/b.zip")
        .unwrap();
    assert_eq!(q.grabbed_count(), 2);
    assert_eq!(q.jobs().len(), 3);
    assert!(q.available().is_none());
    drop(q);
    let mut q = Queue::open(dir.into(), dir, false);
    assert_eq!(q.grabbed_count(), 2);
    let first = HashSet::from([q.jobs()[1].id.clone()]);
    let second = HashSet::from([q.jobs()[2].id.clone()]);
    q.promote(&first, false).unwrap();
    assert_eq!(q.grabbed_count(), 1);
    assert!(q.available().is_none());
    assert!(q.promote(&first, true).is_err());
    q.promote(&second, true).unwrap();
    assert_eq!(q.available(), Some(2));
    assert_eq!(q.grabbed_count(), 0);
    assert!(q.jobs().iter().take(2).all(|j| j.status == Phase::Paused));
    drop(q);
    let mut q = Queue::open(dir.into(), dir, false);
    assert_eq!(q.grabbed_count(), 0);
    q.toggle_copy().unwrap();
    assert!(q.copied("https://media.test/new.bin").is_err());
    q.paste("https://media.test/new.bin").unwrap();
    let ids = HashSet::from([q.jobs()[3].id.clone()]);
    q.act("remove", &ids, dir).unwrap();
    assert_eq!(q.grabbed_count(), 0);
    assert_eq!(q.jobs().len(), 3);
}
#[test]
fn offline_drive_keeps_collected_links() {
    let tmp = tempfile::tempdir().unwrap();
    let mut q = Queue::open(tmp.path().into(), tmp.path(), false);
    q.data.settings.folder = tmp.path().join("not-mounted").to_string_lossy().into();
    q.copied("https://media.test/a.zip").unwrap();
    let ids = HashSet::from([q.jobs()[0].id.clone()]);
    assert!(q.promote(&ids, true).is_err());
    assert_eq!(q.grabbed_count(), 1);
    assert!(q.available().is_none());
}
#[test]
fn drag_order_is_stable_across_separate_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let mut q = Queue::open(tmp.path().into(), tmp.path(), false);
    let dst = tmp.path().to_str().unwrap();
    for x in ["a", "b", "c", "d", "e", "f", "g"] {
        q.add(
            &format!("https://test.example/{x}.zip"),
            dst,
            "",
            "",
            "",
            if matches!(x, "b" | "e") {
                AddMode::Paused
            } else {
                AddMode::Grab
            },
        )
        .unwrap();
    }
    let ids = HashSet::from([q.jobs()[2].id.clone(), q.jobs()[3].id.clone()]);
    let names = |q: &Queue| {
        q.jobs()
            .iter()
            .map(|j| j.name.chars().next().unwrap())
            .collect::<String>()
    };
    for (action, want) in [
        ("up", "cbdaefg"),
        ("down", "abcdefg"),
        ("last", "abfgecd"),
        ("first", "cbdaefg"),
    ] {
        q.act(action, &ids, tmp.path()).unwrap();
        assert_eq!(names(&q), want);
    }
}

#[test]
fn replacing_a_link_is_local_paused_and_preserves_partial_files() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().to_str().unwrap();
    let mut q = Queue::open(tmp.path().to_owned(), tmp.path(), false);
    q.add(
        "https://example.org/a.pdf\nhttps://example.org/b.pdf",
        folder,
        "Books",
        "",
        "",
        AddMode::Paused,
    )
    .unwrap();
    let old = q.jobs()[0].id.clone();
    q.selected = HashSet::from([old.clone()]);
    for bad in [
        "https://example.org/b.pdf",
        "https://127.0.0.1/admin",
        "file:///file",
        "https://user:pass@example.org",
        "https://example.org/file?token=test",
    ] {
        assert!(q.revise("", "", "", "", bad).is_err());
        assert_eq!(q.jobs()[0].id, old);
    }
    let dir = q.jobs()[0].scratch();
    std::fs::create_dir(&dir).unwrap();
    assert!(q
        .revise("", "", "", "", "https://example.org/fresh.pdf")
        .is_err());
    assert!(dir.is_dir());
    std::fs::remove_dir(dir).unwrap();
    q.revise(
        "",
        "new.pdf",
        &"a".repeat(64),
        "",
        "https://pixeldrain.com/u/ABCD1234",
    )
    .unwrap();
    let j = &q.jobs()[0];
    assert_ne!(j.id, old);
    assert!(q.in_grabber(&j.id) && q.selected.contains(&j.id));
    assert_eq!(j.host, "pixeldrain.com");
    assert_eq!(j.name, "new.pdf");
    assert_eq!(j.package, "Books");
    assert_eq!(j.status, Phase::Paused);
    drop(q);
    let q = Queue::open(tmp.path().to_owned(), tmp.path(), false);
    assert_eq!(q.grabbed_count(), 1);
    assert!(q.available().is_none());
    assert_eq!(q.jobs()[0].checksum, "a".repeat(64));
}
