use super::*;

fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}

fn typed_key(n: usize) -> Key {
    match n {
        0 => Key::Exact(vec![Part::Int(1), Part::Bool(true)]),
        1 => Key::Exact(vec![Part::Text("1".into()), Part::Bool(true)]),
        2 => Key::Exact(vec![Part::Bool(true), Part::Int(1)]),
        3 => Key::Exact(vec![Part::Int(1), Part::Bool(false)]),
        4 => Key::Exact(vec![Part::Text(" 1".into()), Part::Bool(true)]),
        5 => Key::Blank,
        _ => Key::Invalid,
    }
}

fn history(row: usize, key: usize, from: Option<u32>, end: End) -> History {
    History {
        row,
        key: typed_key(key),
        from: from.map(date),
        end,
        value: CellValue::Int(row as i64),
    }
}

fn event(row: usize, key: usize, day: Option<u32>) -> Event {
    Event {
        row,
        key: typed_key(key),
        date: day.map(date),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OraclePeriod {
    Active,
    Inactive,
    Broken,
}

fn classify(row: &History, day: NaiveDate) -> OraclePeriod {
    use OraclePeriod::*;
    let Some(from) = row.from else { return Broken };
    match row.end {
        End::Unbounded if day >= from => Active,
        End::Unbounded => Inactive,
        End::Until(end) if end > from => {
            if (from..end).contains(&day) {
                Active
            } else {
                Inactive
            }
        }
        End::Until(_) | End::Invalid => Broken,
    }
}

fn check_oracle(events: &[Event], history: &[History]) -> Report {
    let report = analyze(events, history, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.results.len(), events.len());
    assert_eq!(
        report.blank_history_keys,
        history.iter().filter(|row| row.key == Key::Blank).count()
    );
    assert_eq!(
        report.invalid_history_keys,
        history.iter().filter(|row| row.key == Key::Invalid).count()
    );
    assert_eq!(
        report.invalid_periods,
        history
            .iter()
            .filter(|row| classify(row, date(1)) == OraclePeriod::Broken)
            .count()
    );

    for (event, decision) in events.iter().zip(&report.results) {
        use OraclePeriod::*;
        let matching = history
            .iter()
            .enumerate()
            .filter(|(_, row)| row.key == event.key)
            .collect::<Vec<_>>();
        let mut active = Vec::new();
        let mut broken = Vec::new();
        let expected = match (&event.key, event.date) {
            (Key::Blank, _) => Status::BlankKey,
            (Key::Invalid, _) => Status::InvalidKey,
            (Key::Exact(_), None) => Status::InvalidDate,
            (Key::Exact(_), Some(day)) => {
                for &(i, row) in &matching {
                    match classify(row, day) {
                        Active => active.push(i),
                        Broken => broken.push(i),
                        Inactive => (),
                    }
                }
                if !broken.is_empty() {
                    Status::InvalidHistory
                } else {
                    match (active.len(), matching.is_empty()) {
                        (0, true) => Status::NoHistory,
                        (0, false) => Status::OutsideValidity,
                        (1, _) => Status::Matched,
                        _ => Status::Overlap,
                    }
                }
            }
        };
        assert_eq!(
            (decision.status, decision.valid),
            (expected, active.len()),
            "event {}",
            event.row
        );
        let evidence = decision.witnesses.into_iter().flatten().collect::<Vec<_>>();
        match expected {
            Status::InvalidHistory => {
                assert!(evidence.iter().any(|i| broken.contains(i)));
                assert!(
                    evidence
                        .iter()
                        .all(|i| active.contains(i) || broken.contains(i))
                );
            }
            Status::Overlap | Status::Matched => {
                assert_eq!(evidence.len(), active.len().min(2));
                assert!(evidence.iter().all(|i| active.contains(i)));
            }
            _ => assert!(evidence.is_empty()),
        }
        if let [a, b] = evidence.as_slice() {
            assert_ne!(a, b);
        }
    }
    report
}

#[test]
fn half_open_boundaries_and_same_start_overlap() {
    let rows = [
        history(90, 0, Some(4), End::Until(date(7))),
        history(50, 0, Some(4), End::Unbounded),
        history(30, 0, Some(2), End::Until(date(4))),
        history(10, 1, Some(3), End::Until(date(4))),
    ];
    let events = [
        event(1, 0, Some(7)),
        event(2, 0, Some(4)),
        event(3, 0, Some(1)),
        event(4, 0, Some(2)),
        event(5, 1, Some(4)),
        event(6, 2, Some(4)),
        event(7, 0, None),
        event(8, 5, None),
        event(9, 6, None),
    ];
    let report = check_oracle(&events, &rows);
    assert_eq!(report.results[0].witnesses, [Some(1), None]);
    assert_eq!(report.results[1].witnesses, [Some(1), Some(0)]);
}

#[test]
fn malformed_periods_poison_only_their_exact_key() {
    let rows = [
        history(90, 0, Some(3), End::Unbounded),
        history(80, 0, Some(3), End::Until(date(6))),
        history(70, 0, Some(7), End::Until(date(7))),
        history(60, 0, None, End::Unbounded),
        history(50, 1, Some(2), End::Until(date(8))),
        history(40, 2, Some(4), End::Until(date(3))),
        history(30, 3, Some(3), End::Invalid),
        history(20, 4, Some(3), End::Invalid),
        history(10, 5, None, End::Invalid),
        history(9, 6, Some(2), End::Unbounded),
    ];
    let events = [
        event(1, 0, Some(4)),
        event(2, 1, Some(4)),
        event(3, 2, Some(4)),
        event(4, 3, Some(4)),
        event(5, 5, Some(4)),
        event(6, 6, Some(4)),
    ];
    let report = check_oracle(&events, &rows);
    assert_eq!(report.invalid_periods, 6);
    assert_eq!(report.results[0].valid, 2);
    assert_eq!(report.results[1].witnesses, [Some(4), None]);
}

#[test]
fn indexed_prefixes_match_the_brute_force_oracle() {
    let mut state = 0x43f2_d91a_u64;
    let mut next = |max| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((state >> 32) as usize) % max
    };
    let events = (0..7)
        .flat_map(|key| {
            (1..=31)
                .rev()
                .map(move |d| event(key * 40 + d as usize, key, Some(d)))
        })
        .collect::<Vec<_>>();
    for case in 0..48 {
        let rows = (0..(case * 9))
            .map(|r| {
                let key = next(7);
                let from = (next(25) + 1) as u32;
                let end = match next(6) {
                    0 => End::Unbounded,
                    1 if case % 3 == 0 => End::Invalid,
                    2 if case % 3 == 0 => End::Until(date(from)),
                    _ => End::Until(date(from + 1 + next(6) as u32)),
                };
                history(1000 + r, key, Some(from), end)
            })
            .collect::<Vec<_>>();
        check_oracle(&events, &rows);
    }
}

#[test]
fn bounded_evidence_for_one_heavily_overlapping_key() {
    let n = 20_000;
    let rows = (0..n)
        .map(|r| history(100_000 + r, 0, Some(1), End::Unbounded))
        .collect::<Vec<_>>();
    let events = (0..n).map(|r| event(r, 0, Some(31))).collect::<Vec<_>>();
    let report = analyze(&events, &rows, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.results.len(), n);
    assert!(report.results.iter().all(|result| {
        result.status == Status::Overlap
            && result.valid == n
            && result.witnesses == [Some(0), Some(1)]
    }));
}

#[test]
fn pre_cancelled_input_yields_no_report() {
    let stop = AtomicBool::new(true);
    assert!(analyze(&[], &[], &stop).is_none());
}
