use super::*;

fn quality(query: &str, name: &str) -> Option<u8> {
    Name::new(name).quality(&Term::parse(query)[0])
}

#[test]
fn catalogue_typo_words_variants_and_literal_guards() {
    assert_eq!(quality("rechnung", "Eingangsrechnung"), Some(0));
    for typo in ["rechunng", "rechnng", "reechnung", "rechxung"] {
        assert_eq!(quality(typo, "Rechnung"), Some(2), "{typo}");
    }
    assert_eq!(quality("rexhnunx", "Rechnung"), Some(3));
    assert_eq!(quality("rechunng", "offeneRechnungspositionen"), Some(2));
    assert_eq!(quality("ordres", "HTTPOrders"), Some(2));
    for q in ["munchen", "muenchen"] {
        assert_eq!(quality(q, "München"), Some(1));
    }
    assert_eq!(quality("strasse", "Straße"), Some(1));
    assert_eq!(quality("cafe", "Café"), Some(1));
    assert_eq!(quality("Mu\u{308}nchen", "München"), Some(0));
    for (q, n) in [
        ("id", "is"),
        ("kst", "kts"),
        ("2025", "2026"),
        ("AB-1203", "AB-1230"),
        ("order_42", "orders_42"),
        ("ABDC", "ABCD123"),
        ("ab%d", "abcd"),
        ("ab_d", "abXd"),
        ("wset", "Westend"),
        ("invxxy", "invoice"),
        ("\"rechunng\"", "Rechnung"),
        ("kurzname", "kurz__name"),
    ] {
        assert_eq!(quality(q, n), None, "{q} / {n}");
    }
    assert_eq!(quality("\"ERP West\"", "Test ERP West 2"), Some(0));
    assert_eq!(quality("\"ERP West\"", "ERP Versand West"), None);
    assert_eq!(quality("\"ERP West", "Test ERP West"), Some(0));
    assert_eq!(quality("\"\"", "unrelated"), None);
    assert_eq!(quality(r#""A""B""#, r#"A"B"#), Some(0));
    assert_eq!(quality(r#""A""B""#, "BA"), None);
    let escaped = Term::parse(r#""A""" west"#);
    assert_eq!(
        escaped.iter().map(|t| t.raw.as_str()).collect::<Vec<_>>(),
        ["a\"", "west"]
    );
    assert_eq!(quality("größen", "xroessxn"), None);
    assert_eq!(quality("bueromobel", "Büromöbel"), Some(1));
    assert_eq!(quality("Büromöbel", "buermoebel"), Some(2));
    assert_eq!(quality("custmoernumber", "CustomerNumber"), Some(2));
    assert_eq!(quality("west", "wes"), None);
    assert_eq!(quality("東京", "東京湾"), Some(0));
    assert_eq!(quality("abc", "a___b___c"), None);
    assert_eq!(quality(&"z".repeat(2000), &"x".repeat(2000)), None);
}

#[test]
fn catalogue_typo_best_evidence_across_levels_beats_alphabetical_order() {
    let terms = Term::parse("wset ordres");
    let rank_path = |c, t| rank(&terms, [c, "", "main", t], "wset ordres");
    assert!(rank_path("ERP wset", "historie_ordres") < rank_path("West", "ordres"));
    assert!(rank_path("ERP wset", "ordres") < rank_path("ERP wset", "historie_ordres"));
    // The literal match on the table beats the fuzzy match on the connection.
    let terms = Term::parse("orders");
    assert_eq!(
        rank(&terms, ["ordres", "", "main", "orders"], "orders"),
        (0, 0, false)
    );
}

#[test]
fn catalogue_typo_banded_distance_agrees_with_full_matrix_for_prefixes_and_edits() {
    // Independent unbounded full matrix; compare every eligible endpoint.
    fn reference(q: &[char], word: &str) -> Option<u8> {
        let w: Vec<_> = word.chars().collect();
        let mut d = vec![vec![0usize; w.len() + 1]; q.len() + 1];
        for (j, v) in d[0].iter_mut().enumerate() {
            *v = j;
        }
        for i in 1..=q.len() {
            d[i][0] = i;
            for j in 1..=w.len() {
                let mut v = (d[i - 1][j] + 1)
                    .min(d[i][j - 1] + 1)
                    .min(d[i - 1][j - 1] + usize::from(q[i - 1] != w[j - 1]));
                if i >= 2 && j >= 2 && q[i - 1] == w[j - 2] && q[i - 2] == w[j - 1] {
                    v = v.min(d[i - 2][j - 2] + 1);
                }
                d[i][j] = v;
            }
        }
        (4..=w.len())
            .filter(|j| *j == w.len() || q.len() >= 5)
            .map(|j| d[q.len()][j])
            .min()
            .filter(|v| *v <= if q.len() >= 8 { 2 } else { 1 })
            .map(|v| v as u8)
    }
    for label in ["west", "orders", "rechnung", "kundenkonto", "activité"] {
        let q: Vec<_> = label.chars().collect();
        let mut candidates = vec![label.to_owned(), "aaaa".into(), format!("{label}Archiv")];
        for i in 0..q.len() {
            for j in i..q.len() {
                let mut v = q.clone();
                v[i] = 'x';
                v[j] = 'z';
                candidates.push(v.iter().collect());
                let mut v = q.clone();
                v.swap(i, j);
                candidates.push(v.iter().collect());
            }
            let mut v = q.clone();
            v.remove(i);
            candidates.push(v.iter().collect());
            let mut v = q.clone();
            v.insert(i, 'k');
            candidates.push(v.iter().collect());
        }
        for w in candidates {
            assert_eq!(
                typo_distance(&q, &w, q.len()),
                reference(&q, &w),
                "{label} / {w}"
            );
        }
    }
}
