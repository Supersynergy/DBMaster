use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::NaiveDate;
use dbmaster::data::CellValue;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) enum Part {
    Text(String),
    Int(i64),
    WideUnsigned(u64),
    Bool(bool),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Key {
    Exact(Vec<Part>),
    Blank,
    Invalid,
}

pub(super) struct Event {
    pub(super) row: usize,
    pub(super) key: Key,
    pub(super) date: Option<NaiveDate>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum End {
    Unbounded,
    Until(NaiveDate),
    Invalid,
}

pub(super) struct History {
    pub(super) row: usize,
    pub(super) key: Key,
    pub(super) from: Option<NaiveDate>,
    pub(super) end: End,
    pub(super) value: CellValue,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Status {
    Matched,
    NoHistory,
    OutsideValidity,
    Overlap,
    InvalidHistory,
    BlankKey,
    InvalidKey,
    InvalidDate,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Decision {
    pub(super) status: Status,
    pub(super) valid: usize,
    pub(super) witnesses: [Option<usize>; 2],
}

pub(super) struct Report {
    pub(super) results: Vec<Decision>,
    pub(super) blank_history_keys: usize,
    pub(super) invalid_history_keys: usize,
    pub(super) invalid_periods: usize,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Limit {
    Until(NaiveDate),
    Unbounded,
}

#[derive(Clone, Copy)]
struct Period {
    from: NaiveDate,
    limit: Limit,
    index: usize,
}

impl Period {
    fn new(index: usize, row: &History) -> Option<Self> {
        let from = row.from?;
        let limit = match row.end {
            End::Unbounded => Limit::Unbounded,
            End::Until(end) if from < end => Limit::Until(end),
            End::Until(_) | End::Invalid => return None,
        };
        Some(Self { from, limit, index })
    }
}

#[derive(Default)]
struct Bucket {
    periods: Vec<Period>,
    malformed: [Option<usize>; 2],
    ends: Vec<Limit>,
    strongest: Vec<[Option<usize>; 2]>,
}

impl Bucket {
    fn add_malformed(&mut self, index: usize) {
        if let Some(slot) = self.malformed.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(index);
        }
    }

    fn index(&mut self, stop: &AtomicBool) -> Option<()> {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if self.periods.len() <= 1 {
            return Some(());
        }
        self.periods.sort_unstable_by_key(|p| (p.from, p.index));
        if stop.load(Ordering::Relaxed) {
            return None;
        }

        // A prefix's two latest ends suffice: if any two periods still
        // cover the date, these two cover it. Starts and finite ends give
        // the exact count independently of those evidence rows.
        self.ends.reserve(self.periods.len());
        self.strongest.reserve(self.periods.len());
        let mut best = [None; 2];
        for (i, p) in self.periods.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if matches!(p.limit, Limit::Until(_)) {
                self.ends.push(p.limit);
            }
            let better = |other: usize| p.limit > self.periods[other].limit;
            if best[0].is_none_or(better) {
                best = [Some(i), best[0]];
            } else if best[1].is_none_or(better) {
                best[1] = Some(i);
            }
            self.strongest
                .push(best.map(|entry| entry.map(|j| self.periods[j].index)));
        }
        self.ends.sort_unstable();
        (!stop.load(Ordering::Relaxed)).then_some(())
    }

    fn decide(&self, date: NaiveDate) -> Decision {
        let threshold = Limit::Until(date);
        let (valid, evidence) = match self.periods.as_slice() {
            [] => (0, [None; 2]),
            [p] if p.from <= date && threshold < p.limit => (1, [Some(p.index), None]),
            [_] => (0, [None; 2]),
            periods => {
                let started = periods.partition_point(|p| p.from <= date);
                let expired = self.ends.partition_point(|&limit| limit <= threshold);
                let valid = started - expired;
                let evidence = if valid == 0 {
                    [None; 2]
                } else {
                    let [first, second] = self.strongest[started - 1];
                    [first, if valid > 1 { second } else { None }]
                };
                (valid, evidence)
            }
        };

        if self.malformed[0].is_some() {
            return Decision {
                status: Status::InvalidHistory,
                valid,
                witnesses: [self.malformed[0], evidence[0].or(self.malformed[1])],
            };
        }
        let status = match valid {
            0 if self.periods.is_empty() => Status::NoHistory,
            0 => Status::OutsideValidity,
            1 => Status::Matched,
            _ => Status::Overlap,
        };
        Decision {
            status,
            valid,
            witnesses: evidence,
        }
    }
}

pub(super) fn analyze(events: &[Event], history: &[History], stop: &AtomicBool) -> Option<Report> {
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let mut buckets: HashMap<&[Part], Bucket> = HashMap::new();
    for event in events {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        if let (Key::Exact(key), Some(_)) = (&event.key, event.date) {
            buckets.entry(key).or_default();
        }
    }

    let mut report = Report {
        results: Vec::with_capacity(events.len()),
        blank_history_keys: 0,
        invalid_history_keys: 0,
        invalid_periods: 0,
    };
    for (index, row) in history.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let period = Period::new(index, row);
        report.invalid_periods += usize::from(period.is_none());
        match &row.key {
            Key::Blank => report.blank_history_keys += 1,
            Key::Invalid => report.invalid_history_keys += 1,
            Key::Exact(key) => {
                if let Some(bucket) = buckets.get_mut(key.as_slice()) {
                    if let Some(period) = period {
                        bucket.periods.push(period);
                    } else {
                        bucket.add_malformed(index);
                    }
                }
            }
        }
    }
    for bucket in buckets.values_mut() {
        bucket.index(stop)?;
    }

    for event in events {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let status = match (&event.key, event.date) {
            (Key::Blank, _) => Status::BlankKey,
            (Key::Invalid, _) => Status::InvalidKey,
            (Key::Exact(_), None) => Status::InvalidDate,
            (Key::Exact(key), Some(date)) => {
                report.results.push(buckets[key.as_slice()].decide(date));
                continue;
            }
        };
        report.results.push(Decision {
            status,
            valid: 0,
            witnesses: [None; 2],
        });
    }
    (!stop.load(Ordering::Relaxed)).then_some(report)
}

#[cfg(test)]
#[path = "temporal_engine_tests.rs"]
mod tests;
