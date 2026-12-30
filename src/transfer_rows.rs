//! Transfer rows store only the strings that originate in the queue. Slint asks
//! for formatted labels as they scroll into view. Do not retain a Queue borrow
//! in the model. The binding may ask for a row from inside a notification.
use super::{bucket, size, Job, Phase, Queue, TransferRow};
use slint::{Model, ModelNotify, SharedString};
use std::cell::RefCell;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Facts {
    done: u64,
    size: u64,
    speed: u64,
    priority: i32,
    code: i32,
    state: &'static str,
    complete: bool,
    running: bool,
    scan: bool,
    mark: bool,
}
impl Facts {
    fn read(q: &Queue, j: &Job, demo: bool) -> Self {
        let speed = if demo && j.status == Phase::Running {
            if j.priority > 0 {
                14260633
            } else {
                8566865
            }
        } else {
            q.speed(&j.id)
        };
        Self {
            done: j.done,
            size: j.size,
            speed,
            priority: j.priority,
            code: bucket(j) as i32,
            state: if q.lookups.contains(&j.id) {
                "Checking…"
            } else if q.in_grabber(&j.id) {
                "Collected"
            } else {
                j.status.name()
            },
            complete: j.status == Phase::Complete,
            running: j.status == Phase::Running,
            scan: j.scan,
            mark: q.selected.contains(&j.id),
        }
    }
    fn rate(self) -> SharedString {
        let speed = self.speed;
        let rate = if let Some(eta) = self.size.saturating_sub(self.done).checked_div(speed) {
            let eta = if eta > 3599 {
                format!("{}h {}m", eta / 3600, eta / 60 % 60)
            } else {
                format!("{}:{:02}", eta / 60, eta % 60)
            };
            if self.size == 0 {
                format!("{}/s", size(speed as i64))
            } else {
                format!("{}/s   ·   {eta}", size(speed as i64))
            }
        } else if self.running {
            "Connecting…".into()
        } else {
            "—".into()
        };
        rate.into()
    }
    fn priority_name(self) -> &'static str {
        match self.priority {
            1 => "High priority",
            -1 => "Low priority",
            _ => "Normal priority",
        }
    }
}
pub(super) fn detail(q: &Queue, j: &Job, demo: bool) -> (SharedString, &'static str) {
    let f = Facts::read(q, j, demo);
    (f.rate(), f.priority_name())
}

struct Record {
    name: SharedString,
    package: SharedString,
    host: SharedString,
    f: Facts,
}
impl Record {
    fn new(j: &Job, f: Facts) -> Self {
        Self {
            name: j.name.as_str().into(),
            package: j.package.as_str().into(),
            host: j.host.as_str().into(),
            f,
        }
    }
    fn update(&mut self, j: &Job, f: Facts) -> bool {
        let mut changed = self.f != f;
        self.f = f;
        for (old, new) in [
            (&mut self.name, &j.name),
            (&mut self.package, &j.package),
            (&mut self.host, &j.host),
        ] {
            if old.as_str() != new.as_str() {
                *old = new.as_str().into();
                changed = true;
            }
        }
        changed
    }
    fn render(&self) -> TransferRow {
        let j = self.f;
        let fraction = if j.complete {
            1.
        } else if j.size == 0 {
            0.
        } else {
            (j.done as f32 / j.size as f32).min(1.)
        };
        let amount = if j.size > 0 {
            format!("{:.0}%   ·   {}", fraction * 100., size(j.size as i64))
        } else if j.done > 0 || j.complete {
            format!("{} received", size(j.done as i64))
        } else {
            "Awaiting size".into()
        };
        TransferRow {
            title: if j.scan {
                format!("Scan page · {}", self.name).into()
            } else {
                self.name.clone()
            },
            second: format!("{}   ·   {}", self.package, self.host).into(),
            host: self.host.clone(),
            bytes: if j.size > 0 {
                size(j.size as i64).into()
            } else {
                "—".into()
            },
            amount: amount.into(),
            speed: j.rate(),
            priority: j.priority_name().into(),
            state: j.state.into(),
            progress: fraction,
            mark: j.mark,
            code: j.code,
        }
    }
}

#[derive(Default)]
pub(super) struct Rows {
    entries: RefCell<Vec<Record>>,
    changes: ModelNotify,
}
impl Model for Rows {
    type Data = TransferRow;
    fn row_count(&self) -> usize {
        self.entries.borrow().len()
    }
    fn row_data(&self, i: usize) -> Option<TransferRow> {
        self.entries.borrow().get(i).map(Record::render)
    }
    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &self.changes
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl Rows {
    pub(super) fn sync(&self, q: &Queue, matched: &[usize], demo: bool) {
        let mut entries = self.entries.borrow_mut();
        let reset = entries.len() != matched.len();
        entries.truncate(matched.len());
        let mut changed = Vec::new();
        for (i, &source) in matched.iter().enumerate() {
            let j = &q.jobs()[source];
            let f = Facts::read(q, j, demo);
            if let Some(record) = entries.get_mut(i) {
                if record.update(j, f) && !reset {
                    changed.push(i);
                }
            } else {
                entries.push(Record::new(j, f));
            }
        }
        if reset && entries.capacity() > 4096 && entries.len() < entries.capacity() / 4 {
            entries.shrink_to_fit();
        }
        drop(entries);
        if reset {
            self.changes.reset();
        } else {
            for i in changed {
                self.changes.row_changed(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::Seed;
    use slint::VecModel;
    // Frozen eager renderer for an apples-to-apples check of every Slint field.
    fn row(q: &Queue, j: &Job, demo: bool) -> TransferRow {
        let fraction = if j.status == Phase::Complete {
            1.
        } else if j.size == 0 {
            0.
        } else {
            (j.done as f32 / j.size as f32).min(1.)
        };
        let speed = if demo && j.status == Phase::Running {
            if j.priority > 0 {
                14260633
            } else {
                8566865
            }
        } else {
            q.speed(&j.id)
        };
        let amount = if j.size > 0 {
            format!("{:.0}%   ·   {}", fraction * 100., size(j.size as i64))
        } else if j.done > 0 || j.status == Phase::Complete {
            format!("{} received", size(j.done as i64))
        } else {
            "Awaiting size".into()
        };
        let rate = if let Some(eta) = j.size.saturating_sub(j.done).checked_div(speed) {
            let eta = if eta > 3599 {
                format!("{}h {}m", eta / 3600, eta / 60 % 60)
            } else {
                format!("{}:{:02}", eta / 60, eta % 60)
            };
            if j.size == 0 {
                format!("{}/s", size(speed as i64))
            } else {
                format!("{}/s   ·   {eta}", size(speed as i64))
            }
        } else if j.status == Phase::Running {
            "Connecting…".into()
        } else {
            "—".into()
        };
        TransferRow {
            title: if j.scan {
                format!("Scan page · {}", j.name).into()
            } else {
                j.name.as_str().into()
            },
            second: format!("{}   ·   {}", j.package, j.host).into(),
            host: j.host.as_str().into(),
            bytes: if j.size > 0 {
                size(j.size as i64).into()
            } else {
                "—".into()
            },
            amount: amount.into(),
            speed: rate.into(),
            priority: match j.priority {
                1 => "High priority",
                -1 => "Low priority",
                _ => "Normal priority",
            }
            .into(),
            state: if q.lookups.contains(&j.id) {
                "Checking…".into()
            } else if q.in_grabber(&j.id) {
                "Collected".into()
            } else {
                j.status.name().into()
            },
            progress: fraction,
            mark: q.selected.contains(&j.id),
            code: bucket(j) as i32,
        }
    }
    #[test]
    fn formatted_rows_match_all_previous_fields_and_refresh_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::open(dir.path().into(), dir.path(), true);
        q.demo_rows();
        let model = Rows::default();
        let mut order: Vec<_> = (0..q.jobs().len()).collect();
        assert!(order.len() > 10);
        let id = q.jobs()[order[0]].id.clone();
        for n in 0..6 {
            if n == 1 {
                q.selected.insert(id.clone());
                order.rotate_left(1);
            }
            if n == 2 {
                q.selected.clear();
                order.reverse();
            }
            if n == 3 {
                order.truncate(3);
            }
            if n == 4 {
                order.clear();
            }
            if n == 5 {
                order = vec![0, 1, 2, 3];
            }
            model.sync(&q, &order, n % 2 == 0);
            assert_eq!(model.row_count(), order.len());
            assert!(model.row_data(order.len()).is_none());
            for (i, &source) in order.iter().enumerate() {
                assert!(model.row_data(i).unwrap() == row(&q, &q.jobs()[source], n % 2 == 0));
            }
        }
        let mut j = q.jobs()[0].clone();
        let mut r = Record::new(&j, Facts::read(&q, &j, true));
        assert!(!r.update(&j, Facts::read(&q, &j, true)));
        for state in [
            Phase::Ready,
            Phase::Running,
            Phase::Checking,
            Phase::Sent,
            Phase::Plugin,
            Phase::Stopping,
            Phase::Complete,
            Phase::Paused,
            Phase::Problem,
        ] {
            j.status = state;
            j.done += 79;
            j.scan = !j.scan;
            j.priority = 1 - j.priority;
            j.size = j.done + 500000;
            j.name.push('A');
            j.host.push('b');
            j.package.push('c');
            assert!(r.update(&j, Facts::read(&q, &j, true)));
            assert!(r.render() == row(&q, &j, true));
        }
    }
    #[test]
    #[ignore = "compare transfer row models with a synthetic queue"]
    fn row_workload() {
        use std::{hint::black_box, time::Instant};
        let temp = tempfile::tempdir().unwrap();
        let mut q = Queue::open(temp.path().into(), temp.path(), true);
        let count = 19050;
        q.import_library(
            (0..count)
                .map(|i| {
                    Seed::new(
                        &format!("https://example.org/{i}.zip"),
                        &format!("Test {i:05}.zip"),
                        &format!("Group {}", i / 60),
                    )
                })
                .collect(),
            0,
            true,
        )
        .unwrap();
        let order: Vec<_> = (0..count).collect();
        let eager = VecModel::default();
        let lazy = Rows::default();
        for n in 0..8 {
            let id = q.jobs()[n].id.clone();
            q.selected.clear();
            q.selected.insert(id);
            let mut timings = [0; 2];
            for mode in [n % 2, 1 - (n % 2)] {
                let begin = Instant::now();
                let view: &dyn Model<Data = TransferRow> = if mode == 0 {
                    let rows = order.iter().map(|&i| row(&q, &q.jobs()[i], false));
                    if eager.row_count() != order.len() {
                        eager.set_vec(rows.collect::<Vec<_>>())
                    } else {
                        for (i, r) in rows.enumerate() {
                            if eager.row_data(i).as_ref() != Some(&r) {
                                eager.set_row_data(i, r)
                            }
                        }
                    }
                    &eager
                } else {
                    lazy.sync(&q, &order, false);
                    &lazy
                };
                for i in 0..40 {
                    black_box(view.row_data(i).unwrap());
                }
                timings[mode] = begin.elapsed().as_micros();
            }
            assert_eq!(lazy.row_count(), count);
            for i in [0, n, 39, count - 1] {
                assert!(eager.row_data(i) == lazy.row_data(i));
            }
            if n > 0 {
                println!("JDLEAN_ROWS,{n},{},{}", timings[0], timings[1]);
            }
        }
    }
}
