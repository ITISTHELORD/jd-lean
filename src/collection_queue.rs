//! Serial metadata lookups for LinkGrabber. The UI owns all queue mutations.
//! Never persist an intermediate state with the parent removed but no children.
use super::{Arc, Event, HashSet, Phase, Progress, Queue, Relaxed, Res};
use crate::{
    expand::{self, Found},
    hosts::Seed,
    transport,
};
use std::collections::VecDeque;
pub(super) struct Batch {
    pending: VecDeque<String>,
    active: String,
    progress: Arc<Progress>,
    total: usize,
    listed: usize,
    skipped: usize,
    accepted: usize,
    failures: usize,
    last: String,
}
impl Queue {
    pub(super) fn collect_seeds(&mut self, links: Vec<Seed>) -> Res<String> {
        if self.handoff || self.expanding() {
            return Err("Finish the current link operation first.".into());
        }
        if links.is_empty() || links.len() > crate::plugins::MAX_FILES {
            return Err("Choose a list with 1 to 5,000 files.".into());
        }
        self.add_paused(links, None)
    }
    fn add_paused(&mut self, links: Vec<Seed>, source: Option<usize>) -> Res<String> {
        if links.is_empty() || links.len() > crate::plugins::MAX_FILES {
            return Err("No links or page limit reached.".into());
        }
        let parent = source.and_then(|i| self.jobs().get(i));
        let into = parent.map(|j| {
            (
                j.folder.clone(),
                if j.package == j.host || j.package == "Copied links" {
                    String::new()
                } else {
                    j.package.clone()
                },
            )
        });
        let (mut list, dup, filtered) = self.prepare_links(links, into, true)?;
        if let Some(parent) = parent {
            for j in &mut list {
                j.priority = parent.priority;
            }
        }
        let n = list.len();
        self.append_paused(list, true)?;
        Ok(format!(
            "{n} imported to LinkGrabber paused   ·   {dup} duplicates   ·   {filtered} filtered"
        ))
    }
    pub fn import_library(&mut self, links: Vec<Seed>, skip: usize, grab: bool) -> Res<String> {
        if self.handoff || self.expanding() {
            return Err("Finish the current link operation first.".into());
        }
        if links.is_empty() {
            return Err(format!(
                "No reusable addresses in this selection. {skip} skipped."
            ));
        }
        let (list, dup, filtered) = self.prepare_selection(links, None, grab)?;
        let n = list.len();
        self.append_paused(list, grab)?;
        let panel = if grab { "LinkGrabber" } else { "Downloads" };
        Ok(format!("{n} imported to {panel} paused   ·   {dup} duplicates   ·   {filtered} filtered   ·   {skip} without addresses"))
    }
    /// Reclassify the stored jobs in place. A fresh request never runs while they are being moved.
    pub fn back_to_links(&mut self) -> Res<String> {
        self.account_dir()?;
        let ids = self.selected.clone();
        let indices: Vec<_> = self
            .jobs()
            .iter()
            .enumerate()
            .filter(|(_, job)| ids.contains(&job.id))
            .map(|(i, j)| (i, j.status.clone()))
            .collect();
        if self.handoff
            || self.expanding()
            || ids.is_empty()
            || indices.len() != ids.len()
            || indices.iter().any(|(i, _)| {
                let j = &self.jobs()[*i];
                self.in_grabber(&j.id)
                    || self.active.contains_key(&j.id)
                    || self.lookups.contains(&j.id)
                    || j.done != 0
                    || j.scan
                    || !matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
            })
        {
            return Err("Select paused or failed downloads without partial data and wait for checks to finish.".into());
        }
        for (i, _) in &indices {
            self.data.jobs[*i].status = Phase::Paused;
        }
        self.data.grabbed.extend(ids.iter().cloned());
        if let Err(e) = self.save() {
            for (i, status) in indices {
                self.data.jobs[i].status = status;
            }
            for id in &ids {
                self.data.grabbed.remove(id);
            }
            return Err(e);
        }
        Ok(format!(
            "{} moved to LinkGrabber paused. No files changed.",
            ids.len()
        ))
    }
    pub fn expanding(&self) -> bool {
        self.expansion.is_some()
    }
    pub(super) fn checking(&self, ids: &HashSet<String>) -> bool {
        self.expansion
            .as_ref()
            .is_some_and(|b| ids.contains(&b.active) || b.pending.iter().any(|id| ids.contains(id)))
    }
    pub fn expand_selected(&mut self) -> Res<()> {
        self.account_dir()?;
        if self.expanding() {
            return Err("Another Expand check is still running.".into());
        }
        let mut pending = VecDeque::new();
        for j in self.jobs().iter().filter(|j| {
            self.selected.contains(&j.id) && self.in_grabber(&j.id) && j.status == Phase::Paused
        }) {
            if expand::offer(j) && !j.custom && j.checksum.is_empty() && j.done == 0 {
                pending.push_back(j.id.clone());
            }
        }
        let total = pending.len();
        if total == 0 {
            return Err(
                "Select a folder, album, release or playlist without single-file options.".into(),
            );
        }
        if total > 50 {
            return Err("Choose up to 50 collections at once.".into());
        }
        self.expansion = Some(Batch {
            pending,
            active: String::new(),
            progress: Arc::default(),
            total,
            skipped: self.selected.len() - total,
            listed: 0,
            accepted: 0,
            failures: 0,
            last: String::new(),
        });
        self.next_listing();
        Ok(())
    }
    pub fn stop_expanding(&mut self) {
        if let Some(b) = self.expansion.as_mut() {
            b.progress.pause.store(true, Relaxed);
            b.pending.clear();
            self.message = "Stopping the folder check…".into();
        }
    }
    fn next_listing(&mut self) {
        let Some(mut b) = self.expansion.take() else {
            return;
        };
        if !self.error.is_empty() {
            return;
        }
        while !b.progress.pause.load(Relaxed) {
            let Some(id) = b.pending.pop_front() else {
                break;
            };
            let Some(j) = self
                .jobs()
                .iter()
                .find(|j| {
                    j.id == id
                        && self.in_grabber(&id)
                        && j.status == Phase::Paused
                        && !j.custom
                        && j.checksum.is_empty()
                        && expand::offer(j)
                })
                .cloned()
            else {
                b.skipped += 1;
                continue;
            };
            let dir = self.path.parent().unwrap().to_path_buf();
            let tx = self.tx.clone();
            let p = b.progress.clone();
            let legacy = if j.host == "gofile.io" || j.host == "www.gofile.io" {
                self.cfg().gofile.clone()
            } else {
                String::new()
            };
            self.message = format!(
                "Expanding {} of {}   ·   No downloads will start",
                b.total - b.pending.len(),
                b.total
            );
            b.active = id.clone();
            self.expansion = Some(b);
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(|| expand::inspect(&j, &p, &dir, &legacy))
                    .unwrap_or_else(|_| {
                        Err("The listing stopped unexpectedly. Your link is still paused.".into())
                    });
                let _ = tx.send(Event::Listed(id, result));
            });
            return;
        }
        self.message = if b.progress.pause.load(Relaxed) {
            "Expand stopped. Completed listings and all remaining links stay paused.".into()
        } else if b.total == 1 && !b.last.is_empty() {
            b.last
        } else {
            format!(
                "{} expanded   ·   {} need review   ·   {} skipped   ·   All links paused",
                b.accepted, b.failures, b.skipped
            )
        };
    }
    pub(super) fn accept_listing(&mut self, id: &str, result: Res<Found>) {
        let Some(b) = self.expansion.as_ref() else {
            return;
        };
        if b.active != id {
            return;
        }
        if b.progress.pause.load(Relaxed) {
            self.next_listing();
            return;
        }
        let idx = self.jobs().iter().position(|j| {
            j.id == id
                && self.in_grabber(id)
                && j.status == Phase::Paused
                && !j.custom
                && j.checksum.is_empty()
                && expand::offer(j)
        });
        if let Some(i) = idx {
            let count = match &result {
                Ok(Found::Single(_)) => 1,
                Ok(Found::Many(seeds) | Found::Extras(seeds)) => seeds.len(),
                Err(_) => 0,
            };
            let result = if b.listed.saturating_add(count) > crate::plugins::MAX_FILES {
                let b = self.expansion.as_mut().unwrap();
                b.skipped += b.pending.len();
                b.pending.clear();
                Err("Batch reached 5,000 entries. Expand this collection separately. Original link kept.".into())
            } else {
                self.expansion.as_mut().unwrap().listed += count;
                result
            };
            let outcome = match result {
                Ok(Found::Single(name)) => {
                    // Some providers use the same URL shape for files and directories.
                    // Never retain the short-lived metadata resolver's URL here.
                    let old = self.data.jobs[i].clone();
                    let j = &mut self.data.jobs[i];
                    if !name.trim().is_empty() {
                        j.name = transport::clean(&name);
                    }
                    j.checked_single = true;
                    j.note =
                        if transport::parse(&j.url).is_ok_and(|u| crate::shares::folder_zip(&u)) {
                            "Folder ZIP requested on Start. Dropbox size and sharing limits apply."
                        } else {
                            "Single file confirmed. Choose Start to download."
                        }
                        .into();
                    if let Err(e) = self.save() {
                        self.data.jobs[i] = old;
                        Err(e)
                    } else {
                        Ok("One file confirmed. It remains paused in LinkGrabber.".into())
                    }
                }
                Ok(Found::Extras(seeds)) => self
                    .add_paused(seeds, Some(i))
                    .map(|s| format!("{s}   ·   Original page kept")),
                Ok(Found::Many(seeds)) => self.replace_collection(i, seeds, true),
                Err(e) => Err(e),
            };
            let b = self.expansion.as_mut().unwrap();
            match outcome {
                Ok(msg) => {
                    b.last = msg;
                    b.accepted += 1;
                }
                Err(e) => {
                    b.failures += 1;
                    b.last = e.clone();
                    self.data.jobs[i].note = e;
                }
            }
        } else if let Some(b) = self.expansion.as_mut() {
            b.skipped += 1;
        }
        self.next_listing();
    }
    pub(super) fn replace_collection(
        &mut self,
        index: usize,
        seeds: Vec<Seed>,
        grab: bool,
    ) -> Res<String> {
        let job = self.data.jobs.get(index).ok_or("Collection was removed.")?;
        if job.custom || !job.checksum.is_empty() || job.done != 0 {
            return Err("Keep single-file options off for a collection.".into());
        }
        if seeds.is_empty() || seeds.len() > crate::plugins::MAX_FILES {
            return Err("No files listed or collection too large. Original link kept.".into());
        }
        let package = if job.package == job.host || job.package == "Copied links" {
            String::new()
        } else {
            job.package.clone()
        };
        let (mut list, dup, filtered) =
            self.prepare_links(seeds, Some((job.folder.clone(), package)), grab)?;
        let n = list.len();
        if n == 0 {
            return Err(format!(
                "Link kept. {dup} duplicates and {filtered} filtered. No new files."
            ));
        }
        let confirmed = job.host == "gofile.io" || job.host == "www.gofile.io";
        let media = transport::parse(&job.url).is_ok_and(|u| crate::hls::route(&u));
        for child in &mut list {
            if media && transport::parse(&child.url).is_ok_and(|u| crate::hls::route(&u)) {
                child.checked_single = true;
            }
            if job.youtube_item() && child.youtube_item() {
                child.yt_quality = job.yt_quality;
            }
            if confirmed
                && transport::parse(&child.url).is_ok_and(|u| crate::gofile::share(&u).is_some())
            {
                child.checked_single = true;
            }
            child.priority = job.priority;
        }
        let old = self.data.jobs.remove(index);
        let before = self.data.jobs.len();
        let was_collected = self.data.grabbed.remove(&old.id);
        if grab {
            self.data.grabbed.extend(list.iter().map(|j| j.id.clone()));
        }
        self.data.jobs.extend(list);
        if let Err(e) = self.save_addition() {
            for j in self.data.jobs.drain(before..) {
                self.data.grabbed.remove(&j.id);
            }
            if was_collected {
                self.data.grabbed.insert(old.id.clone());
            }
            self.data.jobs.insert(index, old);
            return Err(e);
        }
        self.selected.remove(&old.id);
        Ok(format!(
            "{n} files added to {} paused   ·   {dup} duplicates   ·   {filtered} filtered",
            if grab { "LinkGrabber" } else { "Downloads" }
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn queue() -> (tempfile::TempDir, Queue) {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::open(dir.path().into(), dir.path(), false);
        q.data.settings.folder = dir.path().to_string_lossy().into();
        q.data.settings.names_off = false;
        (dir, q)
    }
    #[test]
    fn jobs_never_schedule_transfers_or_apply_external_settings() {
        let (d, mut q) = queue();
        let job="autoStart=TRUE\nforcedStart=true\ndownloadFolder=C:\\Other\\Folder\npackageName=Workshop\ntext=https://example.org/a.m3u";
        let ack = q.import_list(job, "crawljob").unwrap();
        assert!(ack.contains("1 imported") && ack.contains("only import"));
        assert!(q.available().is_none() && !q.expanding() && !q.busy());
        assert_eq!(q.jobs()[0].folder, q.cfg().folder);
        assert_eq!(q.jobs()[0].package, "Workshop");
        assert_eq!(q.schedule_names(0, false), 0);
        let id = q.jobs()[0].id.clone();
        q.selected.insert(id.clone());
        assert!(q.promote(&q.selected.clone(), true).is_err());
        assert!(q.in_grabber(&id));
        assert!(q
            .import_list("https://example.org/b.mp3\nfile:///C:/test", "txt")
            .is_err());
        assert_eq!(q.grabbed_count(), 1);
        drop(q);
        let q = Queue::open(d.path().into(), d.path(), false);
        assert_eq!(q.grabbed_count(), 1);
        assert!(q.in_grabber(&id) && q.available().is_none() && !q.busy());
        assert_eq!(q.jobs()[0].status, Phase::Paused);
    }
    #[test]
    fn remove_file_only_options_before_inspecting_a_collection() {
        let (_d, mut q) = queue();
        let link = "https://pixeldrain.com/l/Test1234";
        let folder = q.cfg().folder.clone();
        let hash = "00".repeat(32);
        assert!(q
            .add(
                link,
                &folder,
                "",
                "test.file",
                "",
                super::super::AddMode::Grab
            )
            .is_err());
        assert!(q
            .add(link, &folder, "", "", &hash, super::super::AddMode::Grab)
            .is_err());
        assert!(q.jobs().is_empty());
        q.paste(link).unwrap();
        q.data.jobs[0].custom = true;
        q.data.jobs[0].checksum = hash;
        q.selected.insert(q.jobs()[0].id.clone());
        assert!(q.revise("", "another.file", "", "", "").is_err());
        q.revise("", "", "", "", "").unwrap();
        let j = &q.jobs()[0];
        assert!(expand::offer(j) && !j.custom && j.checksum.is_empty() && q.in_grabber(&j.id));
        assert!(q.available().is_none());
    }
    #[test]
    fn local_manifest_is_paused_and_verified() {
        let (d, mut q) = queue();
        let digest = "fa".repeat(32);
        let doc = format!(
            r#"<metalink><file name="book.zip"><hash type="sha-256">{digest}</hash><url>https://files.example.org/book.zip</url></file></metalink>"#
        );
        q.collect_seeds(crate::manifests::parse(&doc, None, None).unwrap())
            .unwrap();
        assert_eq!(q.grabbed_count(), 1);
        assert_eq!(q.available(), None);
        assert!(q
            .collect_seeds(crate::manifests::parse(&doc, None, None).unwrap())
            .unwrap()
            .contains("1 duplicates"));
        drop(q);
        let q = Queue::open(d.path().into(), d.path(), false);
        assert_eq!(q.grabbed_count(), 1);
        assert_eq!(q.jobs()[0].status, Phase::Paused);
        assert_eq!(q.jobs()[0].checksum, digest);
        assert_eq!(q.jobs()[0].name, "book.zip");
    }
    #[test]
    fn saved_links_can_be_copied_to_either_queue_and_retried_without_recopying() {
        let (dir, mut q) = queue();
        let link = "https://pixeldrain.com/l/testing1";
        let parent = || Seed::new(link, "Bundle", "Saved");
        assert!(q
            .import_library(vec![parent()], 3, true)
            .unwrap()
            .contains("3 without"));
        assert_eq!(q.grabbed_count(), 1);
        assert!(q.available().is_none());
        assert_eq!(q.schedule_names(0, false), 0);
        let seed = Seed::new("https://gofile.io/d/demo12", "Collection", "Saved");
        q.import_library(vec![seed], 0, false).unwrap();
        let id = q.jobs()[1].id.clone();
        q.data.jobs[1].status = Phase::Problem;
        q.selected.insert(id.clone());
        q.data.jobs[1].done = 3;
        assert!(q.back_to_links().is_err());
        assert!(!q.in_grabber(&id));
        q.data.jobs[1].done = 0;
        q.back_to_links().unwrap();
        assert_eq!(q.grabbed_count(), 2);
        assert!(q.in_grabber(&id));
        assert!(q.available().is_none());
        drop(q);
        let q = Queue::open(dir.path().into(), dir.path(), false);
        assert!(q.in_grabber(&id));
        assert_eq!(q.grabbed_count(), 2);
        assert!(q.jobs().iter().all(|j| j.status == Phase::Paused));
    }
    #[test]
    fn collection_does_not_run_on_copy_or_start() {
        let (_d, mut q) = queue();
        q.copied("https://gofile.io/d/ABC123 https://www.youtube.com/playlist?list=PLabcdefghij https://pixeldrain.com/l/Test1234").unwrap();
        assert_eq!(q.schedule_names(0, false), 0);
        let ids = q.jobs().iter().map(|j| j.id.clone()).collect();
        assert!(q.promote(&ids, true).err().unwrap().contains("Expand"));
        assert!(q.promote(&ids, false).err().unwrap().contains("Expand"));
        assert!(!q.busy() && q.available().is_none());
        assert_eq!(q.grabbed_count(), 3);
    }
    #[test]
    fn listing_is_atomic_deduplicated_and_paused_on_reopen() {
        let (d, mut q) = queue();
        q.copied("https://gofile.io/d/ABC123").unwrap();
        let id = q.jobs()[0].id.clone();
        q.selected.insert(id.clone());
        assert!(q
            .replace_collection(
                0,
                vec![Seed::new("https://gofile.io/d/ABC123", "Same", "root")],
                true
            )
            .is_err());
        assert!(q
            .replace_collection(0, vec![Seed::new("file:///bad", "bad", "bad")], true)
            .is_err());
        assert_eq!(q.jobs()[0].id, id);
        assert!(q.in_grabber(&id));
        let links = vec![
            Seed::new("https://gofile.io/d/DEF123", "A.pdf", "Docs"),
            Seed::new("https://gofile.io/d/DEF123", "Copy.pdf", "Docs"),
            Seed::new("https://gofile.io/d/GHI123", "B.zip", "Docs"),
        ];
        q.replace_collection(0, links, true).unwrap();
        assert!(!q.in_grabber(&id));
        assert_eq!(q.grabbed_count(), 2);
        assert!(q.available().is_none());
        drop(q);
        let mut q = Queue::open(d.path().into(), d.path(), false);
        assert_eq!(q.grabbed_count(), 2);
        assert!(q
            .jobs()
            .iter()
            .all(|j| j.status == Phase::Paused && !expand::required(j)));
        assert_eq!(q.jobs()[0].name, "A.pdf");
        let ids = HashSet::from([q.jobs()[0].id.clone()]);
        q.promote(&ids, true).unwrap();
        assert_eq!(q.grabbed_count(), 1);
        assert_eq!(q.available(), Some(0));
    }
    fn fake(q: &mut Queue) -> String {
        let id = q.jobs()[0].id.clone();
        q.expansion = Some(Batch {
            pending: Default::default(),
            active: id.clone(),
            total: 1,
            skipped: 0,
            listed: 0,
            accepted: 0,
            failures: 0,
            last: String::new(),
            progress: Arc::default(),
        });
        id
    }
    #[test]
    fn optional_pages_preserve_the_source_and_children_need_a_fresh_click() {
        let (_d, mut q) = queue();
        q.copied("https://example.org/files/release.html").unwrap();
        assert_eq!(q.schedule_names(0, false), 0);
        let id = fake(&mut q);
        q.data.jobs[0].priority = 2;
        for round in 0..2 {
            if round == 1 {
                fake(&mut q);
            }
            let page = transport::parse(&q.jobs()[0].url).unwrap();
            let matches=crate::web_listing::parse(&page,"<a href='https://pixeldrain.com/l/Test1234'>Bundle</a><a href='demo.mp3'>Audio</a>").unwrap();
            q.accept_listing(&id, Ok(Found::Extras(matches)));
            assert!(q.in_grabber(&id) && !q.busy() && q.available().is_none());
            assert_eq!(q.grabbed_count(), 3);
            assert!(q
                .jobs()
                .iter()
                .all(|j| j.status == Phase::Paused && j.priority == 2));
            assert!(expand::required(&q.jobs()[1]));
        }
    }
    #[test]
    fn late_listing_results_never_resurrect_a_removed_parent() {
        let (d, mut q) = queue();
        q.copied("https://gofile.io/d/ABC123").unwrap();
        let id = fake(&mut q);
        q.act("remove", &HashSet::from([id.clone()]), d.path())
            .unwrap();
        q.accept_listing(
            &id,
            Ok(Found::Many(vec![Seed::new(
                "https://example.test/a.zip",
                "a.zip",
                "Demo",
            )])),
        );
        assert_eq!(q.grabbed_count(), 0);
        assert!(!q.busy());
        q.copied("https://gofile.io/d/ABC123").unwrap();
        let id = fake(&mut q);
        q.stop_expanding();
        q.accept_listing(&id, Ok(Found::Single("a.zip".into())));
        assert!(expand::required(&q.jobs()[0]));
        assert!(!q.busy());
        let id = fake(&mut q);
        q.accept_listing(&id, Ok(Found::Single("ok.zip".into())));
        assert!(!expand::required(&q.jobs()[0]));
        assert_eq!(q.jobs()[0].url, "https://gofile.io/d/ABC123");
    }
    #[test]
    fn batch_bounds_preserve_queue_and_allow_further_imports() {
        let (temp, mut q) = queue();
        q.copied("https://gofile.io/d/Sample").unwrap();
        let id = fake(&mut q);
        q.expansion.as_mut().unwrap().listed = crate::plugins::MAX_FILES - 1;
        let seeds = || {
            vec![
                Seed::new("https://example.org/a.zip", "a.zip", "Test"),
                Seed::new("https://example.org/b.zip", "b.zip", "Test"),
            ]
        };
        q.accept_listing(&id, Ok(Found::Many(seeds())));
        assert_eq!(q.jobs().len(), 1);
        assert!(q.jobs()[0].note.contains("5,000"));
        let before = std::fs::read(&q.path).unwrap();
        assert!(super::super::vault::save_with_limit(&q.path, &q.data, 4).is_err());
        assert_eq!(std::fs::read(&q.path).unwrap(), before);
        q.collect_seeds(seeds()).unwrap();
        assert_eq!(q.grabbed_count(), 3);
        drop(q);
        let q = Queue::open(temp.path().into(), temp.path(), false);
        assert!(q.error.is_empty() && q.jobs().len() == 3);
    }
    #[test]
    fn canonical_links_deduplicate_after_normalization() {
        let (_d, mut q) = queue();
        let seed = |url| Seed::new(url, "resource.zip", "Test");
        q.collect_seeds(vec![
            seed("https://example.org/resource.zip"),
            seed("https://EXAMPLE.org:443/resource.zip"),
        ])
        .unwrap();
        assert_eq!(q.grabbed_count(), 1);
        assert!(q
            .collect_seeds(vec![seed("https://example.org/./resource.zip")])
            .unwrap()
            .contains("1 duplicates"));
    }
    fn saved_seeds(start: usize, count: usize) -> Vec<Seed> {
        (start..start + count)
            .map(|i| {
                Seed::new(
                    &format!("https://example.org/file-{i}.zip"),
                    &format!("File {i}.zip"),
                    &format!("Group {}", i / 60),
                )
            })
            .collect()
    }
    #[test]
    fn import_caps_and_invalid_selections_leave_the_queue_intact() {
        let (tmp_dir, mut q) = queue();
        q.import_library(saved_seeds(0, 1), 0, true).unwrap();
        assert!(q
            .collect_seeds(saved_seeds(0, crate::plugins::MAX_FILES + 1))
            .is_err());
        assert!(q
            .bring(saved_seeds(0, crate::plugins::MAX_FILES + 1), 0, None)
            .is_err());
        assert!(q
            .import_library(saved_seeds(0, crate::library::SAVED_BATCH + 1), 0, true)
            .is_err());
        let mut malformed = saved_seeds(1, 35);
        malformed.push(Seed::new("not a url", "", ""));
        assert!(q.import_library(malformed, 0, false).is_err());
        assert_eq!((q.jobs().len(), q.grabbed_count()), (1, 1));
        q.data.settings.folder = tmp_dir.path().join("not-created").to_string_lossy().into();
        assert!(q.import_library(saved_seeds(10, 8), 0, false).is_err());
        q.import_library(saved_seeds(10, 8), 0, true).unwrap();
        assert_eq!((q.jobs().len(), q.grabbed_count()), (9, 9));
    }
    #[test]
    #[ignore = "synthetic full-size saved lists, includes Windows data protection"]
    fn saved_lists_workload() {
        use std::time::Instant;
        let (temp, mut q) = queue();
        let downloads = saved_seeds(0, 15370);
        let links = saved_seeds(15370, 3680);
        let t = Instant::now();
        q.import_library(downloads, 0, false).unwrap();
        let add = t.elapsed().as_micros();
        let t = Instant::now();
        q.import_library(links, 0, true).unwrap();
        let grab = t.elapsed().as_micros();
        assert!(q
            .import_library(saved_seeds(0, 1), 0, true)
            .unwrap()
            .contains("1 duplicates"));
        assert!(
            !q.busy() && q.available().is_none() && q.active.is_empty() && q.lookups.len() == 0
        );
        drop(q);
        let t = Instant::now();
        let q = Queue::open(temp.path().into(), temp.path(), false);
        let reload = t.elapsed().as_micros();
        assert!(
            q.error.is_empty() && q.jobs().len() == 19050 && q.grabbed_count() == 3680 && !q.busy()
        );
        assert!(q
            .jobs()
            .iter()
            .enumerate()
            .all(|(i, j)| q.in_grabber(&j.id) == (i >= 15370) && j.status == Phase::Paused));
        assert!(q.available().is_none() && q.active.is_empty() && q.lookups.len() == 0);
        println!("JDLEAN_IMPORT,{add},{grab},{reload}");
    }
    /// Uses generated metadata only. Every run creates a fresh protected queue.
    #[test]
    #[ignore = "offline resolver and large collection benchmark"]
    fn plugin_workload() {
        use std::{hint::black_box, time::Instant};
        let all: Vec<String> = (0..19050)
            .map(|i| match i % 10 {
                0 | 1 => format!("https://bunkr.cr/f/Fixture{i}"),
                2 | 3 => format!("https://filester.me/d/Sample{i}"),
                4 => format!("https://pixeldrain.com/u/Ex{i:06}"),
                5 => format!("https://gofile.io/d/Ex{i:05}"),
                6 => format!("https://www.youtube.com/watch?v=Demo{i:07}"),
                7 => format!("https://example.org/files/{i}.zip"),
                8 => format!("https://example.org/article/{i}.html"),
                _ => format!("https://github.com/test/repo/releases/tag/v{i}"),
            })
            .collect();
        let mut html = "<h1>Archive</h1>".to_owned();
        for i in 0..5000 {
            html.push_str(&format!("<a download href='/sample-{i}.zip'>File</a>"));
        }
        let link = transport::parse("https://downloads.example.org/files/index.html").unwrap();
        for n in 0..=7 {
            let begin = Instant::now();
            let mut audit = crate::support::Audit::default();
            for (i, u) in all.iter().enumerate() {
                audit.add(i % 5 == 1, "", Some(black_box(u)));
            }
            let routetime = begin.elapsed().as_micros();
            assert_eq!(audit.rows.values().flatten().sum::<usize>(), 19050);
            assert!(audit.rows.len() >= 8);
            let begin = Instant::now();
            let seeds = crate::web_listing::parse(&link, black_box(&html)).unwrap();
            let parsed = begin.elapsed().as_micros();
            assert_eq!(seeds.len(), 5000);
            let (temp, mut q) = queue();
            let begin = Instant::now();
            q.collect_seeds(seeds).unwrap();
            let ingest = begin.elapsed().as_micros();
            assert_eq!(q.grabbed_count(), 5000);
            assert!(!q.busy() && q.available().is_none());
            drop(q);
            let begin = Instant::now();
            let q = Queue::open(temp.path().into(), temp.path(), false);
            let reopen = begin.elapsed().as_micros();
            assert!(
                q.error.is_empty()
                    && q.jobs().len() == 5000
                    && q.grabbed_count() == 5000
                    && !q.busy()
            );
            if n > 0 {
                println!("JDLEAN_TIMES,{n},{routetime},{parsed},{ingest},{reopen}");
            }
        }
    }
}
