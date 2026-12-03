//! Local spelling tolerance for catalogue names only. Never repair keys,
//! change the query, or use a suggestion as an identifier to open.
use std::borrow::Cow;
use std::cell::OnceCell;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

const MAX_WORD: usize = 64;
const MISS: u8 = 100;

fn canonical(text: &str) -> Cow<'_, str> {
    if text.is_ascii() && !text.bytes().any(|c| c.is_ascii_uppercase()) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.to_lowercase().nfc().collect())
}

// Keep both forms only where a real umlaut occurred. In particular, do not
// rewrite an ordinary "ue" in a name like "query". Only strip accents on
// Latin letters: a combining mark in another script can change the word.
fn spellings(word: &str) -> Vec<String> {
    let mut plain = String::new();
    let has_umlaut = word.contains(['ä', 'ö', 'ü']);
    let mut expanded = String::new();
    let mut native = String::new();
    for ch in word.chars() {
        if ch == 'ß' {
            plain.push_str("ss");
            if has_umlaut {
                expanded.push_str("ss");
                native.push_str("ss");
            }
            continue;
        }
        let base = match ch {
            'ä' => 'a',
            'ö' => 'o',
            'ü' => 'u',
            _ if !ch.is_ascii() => {
                let mut parts = std::iter::once(ch).nfd();
                let first = parts.next().unwrap_or(ch);
                if first.is_ascii_alphabetic() && parts.all(is_combining_mark) {
                    first
                } else {
                    ch
                }
            }
            _ => ch,
        };
        plain.push(base);
        if has_umlaut {
            expanded.push(base);
            if matches!(ch, 'ä' | 'ö' | 'ü') {
                expanded.push('e');
                native.push(ch);
            } else {
                native.push(base);
            }
        }
    }
    if has_umlaut {
        vec![plain, expanded, native]
    } else {
        vec![plain]
    }
}

// One small automaton per query word, only when multiple umlauts make mixed
// spellings ambiguous. No exponential enumeration of optional e characters.
fn umlaut_pattern(native: &str) -> regex::Regex {
    let mut expression = String::new();
    let mut chars = native.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            'ä' => expression.push_str("(?:ae?|ä)"),
            'ö' => expression.push_str("(?:oe?|ö)"),
            'ü' => expression.push_str("(?:ue?|ü)"),
            'a' | 'o' | 'u' => {
                let alt = match ch {
                    'a' => 'ä',
                    'o' => 'ö',
                    _ => 'ü',
                };
                if chars.next_if_eq(&'e').is_some() {
                    expression.push_str(&format!("(?:{ch}e|{alt}e?)"));
                } else {
                    expression.push_str(&format!("[{ch}{alt}]"));
                }
            }
            _ => expression.push(ch), // alphabetic input only
        }
    }
    regex::Regex::new(&expression).expect("bounded alphabetic spelling pattern")
}

pub(in crate::app) struct Term {
    raw: String,
    letters: usize,
    mixed_umlauts: bool,
    mixed: OnceLock<regex::Regex>,
    // Precompute code points once per query, never per metadata row.
    forms: Vec<(String, Vec<char>)>,
}

impl Term {
    fn new(text: &str, quoted: bool) -> Self {
        let raw = canonical(text).into_owned();
        let letters = raw.chars().count();
        let safe_word = !quoted && letters >= 4 && raw.chars().all(char::is_alphabetic);
        let forms = if safe_word {
            spellings(&raw)
                .into_iter()
                .map(|s| {
                    let chars = if s.chars().count() <= MAX_WORD {
                        s.chars().collect()
                    } else {
                        Vec::new()
                    };
                    (s, chars)
                })
                .collect()
        } else {
            Vec::new()
        };
        let mixed_umlauts = raw.matches(['ä', 'ö', 'ü']).nth(1).is_some();
        Self {
            raw,
            forms,
            letters,
            mixed_umlauts,
            mixed: OnceLock::new(),
        }
    }

    pub(in crate::app) fn parse(mut query: &str) -> Vec<Self> {
        let mut words = Vec::new();
        loop {
            query = query.trim_start();
            if query.is_empty() {
                return words;
            }
            if let Some(body) = query.strip_prefix('"') {
                // SQL-style doubled quotes stand for one literal quote.
                let mut tail = body;
                let mut text = String::new();
                loop {
                    let Some((part, after)) = tail.split_once('"') else {
                        text.push_str(tail);
                        tail = "";
                        break;
                    };
                    text.push_str(part);
                    if let Some(more) = after.strip_prefix('"') {
                        text.push('"');
                        tail = more;
                    } else {
                        tail = after;
                        break;
                    }
                }
                if text.is_empty() {
                    text.push_str(if body.is_empty() { "\"" } else { "\"\"" });
                }
                words.push(Self::new(&text, true));
                query = tail;
            } else {
                let end = query.find(char::is_whitespace).unwrap_or(query.len());
                words.push(Self::new(&query[..end], false));
                query = &query[end..];
            }
        }
    }
}

struct Name<'a> {
    source: &'a str,
    lower: Cow<'a, str>,
    words: OnceCell<Vec<String>>,
}

impl<'a> Name<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            lower: canonical(source),
            words: OnceCell::new(),
        }
    }

    fn words(&self) -> &[String] {
        self.words.get_or_init(|| {
            let mut words = Vec::new();
            for part in self
                .source
                .split(|c: char| !c.is_alphanumeric() && !is_combining_mark(c))
            {
                // Only natural-language fragments are eligible for correction.
                if part.is_empty() || part.chars().any(char::is_numeric) {
                    continue;
                }
                let mut start = 0;
                let mut previous = None::<char>;
                let mut chars = part.char_indices().peekable();
                while let Some((at, ch)) = chars.next() {
                    if ch.is_uppercase()
                        && previous.is_some_and(|prev| {
                            prev.is_lowercase()
                                || (prev.is_uppercase()
                                    && chars.peek().is_some_and(|(_, next)| next.is_lowercase()))
                        })
                    {
                        words.extend(spellings(&canonical(&part[start..at])));
                        start = at;
                    }
                    previous = Some(ch);
                }
                words.extend(spellings(&canonical(&part[start..])));
                if start != 0 {
                    words.extend(spellings(&canonical(part)));
                }
            }
            words
        })
    }

    // Lower is better: literal, spelling variant, one edit, two edits.
    fn quality(&self, term: &Term) -> Option<u8> {
        if self.lower.contains(&term.raw) {
            return Some(0);
        }
        if term.forms.is_empty() {
            return None;
        }
        let candidates = self.words();
        if term
            .forms
            .iter()
            .any(|(text, _)| candidates.iter().any(|s| s.contains(text)))
        {
            return Some(1);
        }
        if term.letters <= MAX_WORD
            && candidates.iter().any(|s| {
                (term.mixed_umlauts || s.matches(['ä', 'ö', 'ü']).nth(1).is_some())
                    && term
                        .mixed
                        .get_or_init(|| umlaut_pattern(&term.forms.last().unwrap().0))
                        .is_match(s)
            })
        {
            return Some(1);
        }
        let mut best = None;
        for (_, query) in &term.forms {
            if query.is_empty() {
                continue;
            }
            for candidate in candidates {
                if let Some(d) = typo_distance(query, candidate, term.letters) {
                    if d == 1 {
                        return Some(2);
                    }
                    best = Some(3);
                }
            }
        }
        best
    }
}

// Banded optimal-string-alignment distance over characters. Only inspect as
// many leading characters as a match can consume. Four-letter words must
// match a whole word; longer queries may be an unfinished identifier prefix.
fn typo_distance(query: &[char], word: &str, typed_len: usize) -> Option<u8> {
    let n = query.len();
    let k = if typed_len >= 8 { 2 } else { 1 };
    let mut prev2 = [MISS; MAX_WORD + 1];
    let mut prev = [MISS; MAX_WORD + 1];
    let mut next = [MISS; MAX_WORD + 1];
    for (i, v) in prev[..=k].iter_mut().enumerate() {
        *v = i as u8;
    }
    let mut last = None;
    let mut chars = word.chars().peekable();
    let mut best = MISS;
    for j in 1..=n + k {
        let Some(ch) = chars.next() else { break };
        let lo = j.saturating_sub(k).max(1);
        let hi = n.min(j + k);
        next[lo - 1] = if lo == 1 { j as u8 } else { MISS };
        if hi < n {
            next[hi + 1] = MISS;
        }
        for i in lo..=hi {
            let mut d = (prev[i] + 1)
                .min(next[i - 1] + 1)
                .min(prev[i - 1] + u8::from(query[i - 1] != ch));
            if i > 1 && query[i - 2] == ch && last == Some(query[i - 1]) {
                d = d.min(prev2[i - 2] + 1);
            }
            next[i] = d;
        }
        if hi == n && j >= 4 && (chars.peek().is_none() || typed_len >= 5) {
            best = best.min(next[n]);
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut next);
        last = Some(ch);
    }
    (best <= k as u8).then_some(best)
}

pub(in crate::app) fn terms_below<'a>(terms: &[&'a Term], name: &str) -> Vec<&'a Term> {
    if terms.is_empty() {
        return Vec::new();
    }
    let name = Name::new(name);
    terms
        .iter()
        .copied()
        .filter(|t| name.quality(t).is_none())
        .collect()
}

pub(in crate::app) fn leaf_matches(terms: &[&Term], name: &str) -> bool {
    if terms.is_empty() {
        return true;
    }
    let name = Name::new(name);
    terms.iter().all(|t| name.quality(t).is_some())
}

// Rank against the complete path, not the first approximate ancestor that
// consumed a word: a literal descendant may be a better explanation.
pub(super) fn rank(terms: &[Term], path: [&str; 4], raw_query: &str) -> (u8, usize, bool) {
    let names = path.map(Name::new);
    let mut worst = 0;
    let mut sum = 0;
    for term in terms {
        let mut best = MISS;
        for name in &names {
            best = best.min(name.quality(term).unwrap_or(MISS));
            if best == 0 {
                break;
            }
        }
        worst = worst.max(best);
        sum += usize::from(best);
    }
    let table = names[3].lower.as_ref();
    (
        worst,
        sum,
        table != raw_query && !terms.iter().any(|term| term.raw == table),
    )
}

#[cfg(test)]
#[path = "db_catalog_match_tests.rs"]
mod tests;
