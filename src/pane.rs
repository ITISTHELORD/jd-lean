use crate::{
    library::{count, size},
    Desk, Pack,
};
use slint::{Model, VecModel};
use std::collections::{HashMap, HashSet};
#[derive(Default)]
pub struct Pane {
    pub groups: Vec<Vec<usize>>,
    pub selection: HashSet<usize>,
    pub opened: Option<usize>,
    pub total: usize,
}
impl Pane {
    pub fn reset(&mut self, w: &Desk) {
        *self = Self::default();
        w.set_panel(-1);
        w.set_members(Default::default());
        w.set_packs(Default::default());
        w.set_pack_marks(Default::default());
        w.set_file_marks(Default::default());
        w.set_select_count(0);
    }
    // Render only the visible subset of each package. Members point into the virtual file list.
    pub fn rebuild<'a, K: std::hash::Hash + Eq>(
        &mut self,
        w: &Desk,
        items: impl Iterator<Item = (K, &'a str, &'a str, i64, usize)>,
        rebuild: bool,
    ) {
        let mut map = HashMap::new();
        let mut rows = Vec::new();
        let mut groups: Vec<Vec<usize>> = vec![];
        let jobs = w.get_jobs();
        let live = w.get_transfers();
        let mut summary: Vec<(u64, usize, usize, usize, usize)> = vec![];
        self.total = 0;
        for (i, (key, name, host, bytes, code)) in items.enumerate() {
            let n = *map.entry(key).or_insert_with(|| {
                let index = rows.len();
                rows.push(Pack {
                    title: name.into(),
                    host: host.into(),
                    ..Default::default()
                });
                groups.push(vec![]);
                summary.push((0, 0, 0, 0, 0));
                index
            });
            let row = &mut rows[n];
            if live {
                if let Some(j) = jobs.row_data(i) {
                    row.progress += j.progress;
                }
            }
            if row.host != host {
                row.host = "Multiple hosts".into()
            }
            groups[n].push(i);
            self.total += 1;
            let a = &mut summary[n];
            a.0 = a.0.saturating_add(bytes.max(0) as u64);
            match code {
                1 => a.1 += 1,
                2 => a.2 += 1,
                3 => a.3 += 1,
                _ => a.4 += 1,
            }
        }
        for (n, item) in rows.iter_mut().enumerate() {
            let (b, complete, active, review, paused) = summary[n];
            let len = groups[n].len();
            item.progress = if live {
                item.progress / len.max(1) as f32
            } else if w.get_grab() {
                0.
            } else {
                complete as f32 / len.max(1) as f32
            };
            item.amount = if b == 0 {
                "—".into()
            } else {
                size(b.min(i64::MAX as u64) as i64).into()
            };
            item.files =
                format!("{} {}", count(len), if len == 1 { "file" } else { "files" }).into();
            item.code = if review > 0 {
                3
            } else if active > 0 {
                2
            } else if paused > 0 {
                4
            } else {
                1
            };
            item.state = if review > 0 {
                format!("{review} review")
            } else if active > 0 {
                format!("{complete} / {len}")
            } else if paused > 0 {
                if w.get_collecting() {
                    "Collected"
                } else if w.get_transfers() {
                    "Paused"
                } else {
                    "Disabled"
                }
                .into()
            } else if w.get_grab() && !w.get_transfers() {
                "Collected".into()
            } else {
                "Finished".into()
            }
            .into();
        }
        let sort = w.get_sort_by();
        if matches!(sort, 1 | 2 | 3 | 5 | 6 | 8 | 9 | 11) {
            let mut order: Vec<_> = (0..groups.len()).collect();
            match sort {
                1 => order.sort_by_cached_key(|&i| rows[i].title.to_lowercase()),
                2 => order.sort_by_key(|&i| std::cmp::Reverse(summary[i].0)),
                3 => order.sort_by_key(|&i| std::cmp::Reverse(groups[i].len())),
                5 => order.sort_by_cached_key(|&i| std::cmp::Reverse(rows[i].title.to_lowercase())),
                6 => order.sort_by_key(|&i| (summary[i].0 == 0, summary[i].0)),
                8 => order.sort_by_cached_key(|&i| rows[i].host.to_lowercase()),
                9 => order.sort_by_key(|&i| rows[i].code),
                _ => order.sort_by_key(|&i| groups[i].len()),
            }
            groups = order
                .iter()
                .map(|&i| std::mem::take(&mut groups[i]))
                .collect();
            rows = order
                .iter()
                .map(|&i| std::mem::take(&mut rows[i]))
                .collect();
        }
        let old = w.get_packs();
        let changed = rebuild
            || self.groups != groups
            || old.row_count() != rows.len()
            || rows
                .iter()
                .enumerate()
                .any(|(i, r)| old.row_data(i).is_none_or(|o| o.title != r.title));
        if changed {
            w.invoke_dismiss_actions();
            let keep = if !rebuild {
                self.opened
                    .and_then(|i| old.row_data(i))
                    .and_then(|o| rows.iter().position(|v| v.title == o.title))
            } else {
                None
            };
            self.groups = groups;
            w.set_packs(std::rc::Rc::new(VecModel::from(rows)).into());
            self.open(w, keep)
        } else {
            for (i, r) in rows.into_iter().enumerate() {
                if old.row_data(i).as_ref() != Some(&r) {
                    old.set_row_data(i, r)
                }
            }
        }
        self.paint(w)
    }
    pub fn open(&mut self, w: &Desk, n: Option<usize>) {
        self.opened = n.filter(|&i| i < self.groups.len());
        let ids = self
            .opened
            .map(|k| self.groups[k].iter().map(|&i| i as i32).collect::<Vec<_>>())
            .unwrap_or_default();
        w.set_members(std::rc::Rc::new(VecModel::from(ids)).into());
        w.set_panel(self.opened.map_or(-1, |i| i as i32));
        w.invoke_file_top();
    }
    pub fn paint(&self, w: &Desk) {
        let group = self.opened.and_then(|i| self.groups.get(i));
        let f = group
            .map(|v| {
                v.iter()
                    .map(|i| self.selection.contains(i))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let ticked = f.iter().filter(|v| **v).count();
        w.set_child_label(format!("{} / {} selected", count(ticked), count(f.len())).into());
        w.set_select_count(self.selection.len() as i32);
        w.set_pack_marks(
            std::rc::Rc::new(VecModel::from(
                self.groups
                    .iter()
                    .map(|g| {
                        let n = g.iter().filter(|i| self.selection.contains(i)).count();
                        if n == 0 {
                            0
                        } else if n == g.len() {
                            2
                        } else {
                            1
                        }
                    })
                    .collect::<Vec<i32>>(),
            ))
            .into(),
        );
        w.set_file_marks(std::rc::Rc::new(VecModel::from(f)).into())
    }
    pub fn gesture(&mut self, w: &Desk, side: i32, start: i32, last: i32, mode: i32) {
        if mode == 2 {
            self.open(
                w,
                if self.opened == Some(start as usize) {
                    None
                } else {
                    Some(start as usize)
                },
            );
            self.paint(w);
            return;
        }
        if mode == 4 {
            self.open(w, None);
            self.paint(w);
            return;
        }
        // Toolbar toggles all. Ctrl+A and Escape are explicit and idempotent.
        if matches!(mode, 5 | 8 | 9) {
            if mode == 9 || (mode == 5 && self.selection.len() == self.total) {
                self.selection.clear()
            } else {
                self.selection = (0..self.total).collect()
            }
            self.paint(w);
            return;
        }
        let idx = self.opened.and_then(|i| self.groups.get(i));
        let len = if side == 0 {
            self.groups.len()
        } else {
            idx.map_or(0, Vec::len)
        };
        if len == 0 {
            return;
        }
        // A package drag crosses extra visual rows when its children are
        // expanded in the table. Don't select packages below the pointer.
        let last = match self.opened {
            Some(open) if side == 0 && mode == 0 && !w.get_split_mode() => {
                package_target(start, last, open as i32, w.get_members().row_count() as i32)
            }
            _ => last,
        };
        let range = span(len, start, last);
        let picked: Vec<usize> = if side == 0 {
            self.groups[range].iter().flatten().copied().collect()
        } else if mode == 3 {
            idx.unwrap().clone()
        } else {
            idx.unwrap()[range].to_vec()
        };
        // A context click preserves the user's entire selection when the
        // target is already selected. A partially selected package is new.
        if mode == 6 {
            context_selection(&mut self.selection, &picked);
            self.paint(w);
            return;
        }
        if mode == 0 {
            self.selection.clear()
        }
        if mode != 0 && picked.iter().all(|i| self.selection.contains(i)) {
            for i in picked {
                self.selection.remove(&i);
            }
        } else {
            self.selection.extend(picked)
        }
        self.paint(w)
    }
}
fn context_selection(selected: &mut HashSet<usize>, target: &[usize]) {
    if !target.is_empty() && !target.iter().all(|i| selected.contains(i)) {
        selected.clear();
        selected.extend(target.iter().copied());
    }
}
#[test]
fn right_click_selection_rules() {
    let mut s = HashSet::from([1, 3, 5]);
    context_selection(&mut s, &[3]);
    assert_eq!(s, HashSet::from([1, 3, 5]));
    context_selection(&mut s, &[1, 3]);
    assert_eq!(s, HashSet::from([1, 3, 5]));
    context_selection(&mut s, &[1, 2]);
    assert_eq!(s, HashSet::from([1, 2]));
    context_selection(&mut s, &[5]);
    assert_eq!(s, HashSet::from([5]));
}
fn package_target(start: i32, last: i32, open: i32, files: i32) -> i32 {
    let visual = if start > open { last + files } else { last };
    if visual <= open {
        visual
    } else {
        (visual - files).max(open)
    }
}
#[test]
fn inline_package_drag_stays_under_pointer() {
    assert_eq!(package_target(0, 4, 1, 7), 1);
    assert_eq!(package_target(0, 9, 1, 7), 2);
    assert_eq!(package_target(2, 0, 1, 7), 1);
    assert_eq!(package_target(2, -7, 1, 7), 0);
    assert_eq!(package_target(1, 1, 1, 7), 1);
}
fn span(len: usize, a: i32, b: i32) -> std::ops::RangeInclusive<usize> {
    let clamp = |v: i32| v.clamp(0, len as i32 - 1) as usize;
    clamp(a.min(b))..=clamp(a.max(b))
}
#[test]
fn ranges() {
    assert_eq!(span(4, 2, -5), 0..=2);
    assert_eq!(span(4, 1, 7), 1..=3);
    assert_eq!(span(4, 3, 1), 1..=3);
}
