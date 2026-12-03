use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, ensure};
use duckdb::{Connection, types::Value};

use super::{aliases, normalized, normalized_folded, normalized_person, normalized_person_folded, quote_ident, short_name_swaps};

#[cfg(test)]
#[path = "fuzzy_batch_tests.rs"]
mod tests;

pub(super) const MAX_TERMS: usize = 32;

const QUERY_STRIDE: usize = 6;
const ALIAS_DELIMITER: char = '\u{1f}';

#[derive(Clone)]
pub(super) struct Plan {
    invalid: Vec<usize>,
    aliases: Vec<Vec<usize>>,
    bound: Vec<Value>,
    min_len: usize,
    max_len: usize,
    needs_sharp_s: bool,
    needs_double_s: bool,
    orthographic_slots: BTreeSet<usize>,
    company_aliases: bool,
    person_names: bool,
    pub(super) person_variant: Option<Box<Plan>>,
}

#[derive(Clone, Copy)]
pub(super) enum DictionaryKeys {
    Bytes,
    VerifiedBinaryText,
}

/// Estimate only eligible raw UTF-8 bytes. Share the allocation heuristic
/// between native single lookups and batch lookups.
pub(super) fn prefers_dictionary_for_column(
    conn: &Connection,
    source: &str,
    column: &str,
    budget: f64,
    min_repeats: u64,
    keys: DictionaryKeys,
) -> Result<bool> {
    let col = quote_ident(column);
    let key = match keys {
        DictionaryKeys::Bytes => "encode(raw)",
        // Only native lookups with a verified binary session and table select this.
        DictionaryKeys::VerifiedBinaryText => "raw",
    };
    // Distinct counts in 32-byte width buckets keep frequent short
    // strings from hiding the cost of rare wide keys. Each eligible
    // UTF-8 value is at most 2048 bytes, so this holds only 65 sketches.
    let (rows, unique, estimated): (u64, u64, f64) = conn.query_row(
        &format!(
            "WITH candidates AS (
             SELECT CAST({col} AS VARCHAR) AS raw FROM {source} WHERE {col} IS NOT NULL
         ), buckets AS (
             SELECT ((strlen(raw) + 31) // 32) * 32 AS upper_width,
                    count(*) AS n, approx_count_distinct({key}) AS distinct_keys
             FROM candidates WHERE length(raw) <= 512 GROUP BY upper_width
         )
         SELECT coalesce(sum(n), 0)::UBIGINT, coalesce(sum(distinct_keys), 0)::UBIGINT,
                coalesce(sum(distinct_keys * (upper_width + 192)), 0)::DOUBLE
         FROM buckets"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    // Reserve headroom for estimation error and aggregate overhead.
    Ok(unique > 0
        && rows >= unique.saturating_mul(min_repeats)
        && unique <= 900_000
        && 1.2 * estimated <= budget)
}

fn max_edits(n: usize) -> usize {
    match n {
        0..=3 => 0,
        4..=7 => 1,
        8..=14 => 2,
        _ => 3,
    }
}

fn fragment_keys(needle: &[char], k: usize) -> Vec<String> {
    // Exactly the guarded blocks used by the single lookup. A single edit
    // (including an adjacent swap) can damage at most one block. The
    // surviving block need only supply one of its own contiguous fragments.
    let width = (needle.len() - k) / (k + 1);
    let mut keys = (0..=k)
        .map(|block| {
            let start = block * (width + 1);
            let word = needle[start..start + width]
                .split(|c| *c == ' ')
                .max_by_key(|word| word.len())
                .unwrap();
            if word.is_empty() {
                " ".to_owned()
            } else {
                word.iter().take(3).collect()
            }
        })
        .collect::<Vec<_>>();
    keys.sort_unstable_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    keys.dedup();
    keys
}

impl Plan {
    #[cfg(test)]
    pub(super) fn build(entries: &[String]) -> Result<Self> {
        Self::with_company_aliases(entries, None)
    }

    pub(super) fn with_company_aliases(
        entries: &[String],
        book: Option<&aliases::Book>,
    ) -> Result<Self> {
        Self::with_normalizer(entries, book, false)
    }

    pub(super) fn with_people(entries: &[String]) -> Result<Self> {
        Self::with_normalizer(entries, None, true)
    }

    fn with_normalizer(entries: &[String], book: Option<&aliases::Book>, person_names: bool) -> Result<Self> {
        ensure!(entries.len() <= MAX_TERMS, "too many fuzzy batch entries");
        let mut plan = Self {
            invalid: Vec::new(),
            aliases: Vec::new(),
            bound: vec![Value::Text("^$".into())],
            min_len: usize::MAX,
            max_len: 0,
            needs_sharp_s: false,
            needs_double_s: false,
            orthographic_slots: BTreeSet::new(),
            company_aliases: false,
            person_names,
            person_variant: None,
        };
        if entries.is_empty() {
            return Ok(plan);
        }

        let conn = Connection::open_in_memory()?;
        let sql = format!(
            "SELECT {} FROM (SELECT unnest($1::VARCHAR[]) AS raw,
                                    generate_subscripts($1::VARCHAR[], 1) AS slot)
             ORDER BY slot",
            if person_names { normalized_person("raw") } else { normalized("raw") }
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            [Value::List(
                entries.iter().cloned().map(Value::Text).collect(),
            )],
            |r| r.get::<_, String>(0),
        )?;
        let mut groups = HashMap::new();
        let mut alternatives = BTreeSet::new();
        for (slot, row) in rows.enumerate() {
            let needle = row?;
            if needle.is_empty() {
                plan.invalid.push(slot);
                continue;
            }

            let sharp = needle.contains("ss");
            let double = needle.contains('ß');
            if sharp || double {
                plan.orthographic_slots.insert(slot);
                plan.needs_sharp_s |= sharp;
                plan.needs_double_s |= double;
            }
            let aliases = match book.map(|book| book.resolve(&entries[slot])) {
                Some(aliases::Decision::Unique(expansion)) => expansion.keys,
                _ => Vec::new(),
            };
            let next_group = plan.aliases.len();
            // The same DuckDB-normalised spelling can come from an input
            // that the alias book refuses (such as a URL). Do not share its
            // company's expansion across these input slots.
            let group = *groups.entry((needle.clone(), aliases.clone())).or_insert(next_group);
            if let Some(aliases) = plan.aliases.get_mut(group) {
                aliases.push(slot);
                continue;
            }
            plan.aliases.push(vec![slot]);
            let chars = needle.chars().collect::<Vec<_>>();
            let k = max_edits(chars.len());
            plan.min_len = plan.min_len.min(chars.len() - k);
            plan.max_len = plan.max_len.max(chars.len() + k);
            let keys = fragment_keys(&chars, k);
            if let [a, b, c] = chars.as_slice()
                && chars.iter().all(char::is_ascii_lowercase)
            {
                // Both complete words are necessary prefilter alternatives.
                // Keep this ASCII rule in sync with short_name_swaps().
                alternatives.insert([*b, *a, *c].iter().collect());
                alternatives.insert([*a, *c, *b].iter().collect());
            }
            plan.bound.push(Value::Text(needle));
            for key in &keys {
                // Non-space keys only contain Unicode letters/numbers, so
                // they are safe regex literals and must occur in folded.
                // A normalised space implies a non-letter/number in folded.
                alternatives.insert(if key == " " {
                    r"[^\p{L}\p{N}]".to_owned()
                } else {
                    key.clone()
                });
            }
            plan.bound.extend(keys.into_iter().map(Value::Text));
            plan.bound.resize(
                plan.aliases.len() * QUERY_STRIDE,
                Value::Text(String::new()),
            );
            // An exact alias has its own necessary regex fragment and
            // length window. Never admit a typo solely against an alias.
            for alias in &aliases {
                plan.company_aliases = true;
                let len = alias.chars().count();
                plan.min_len = plan.min_len.min(len);
                plan.max_len = plan.max_len.max(len);
                let fragment: String = alias.split_whitespace().next().unwrap_or("").chars().take(3).collect();
                if !fragment.is_empty() {
                    alternatives.insert(fragment);
                }
            }
            // The validated book permits only normalised letters, numbers
            // and spaces, hence no delimiter can appear inside a key.
            plan.bound.push(Value::Text(aliases.join(&ALIAS_DELIMITER.to_string())));
        }
        if !alternatives.is_empty() {
            plan.bound[0] = Value::Text(alternatives.into_iter().collect::<Vec<_>>().join("|"));
        }
        Ok(plan)
    }

    pub(super) fn orthographic_slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.orthographic_slots.iter().copied()
    }

    pub(super) fn primary_only(&self) -> Option<Self> {
        (self.needs_sharp_s || self.needs_double_s).then(|| {
            let mut plan = self.clone();
            plan.needs_sharp_s = false;
            plan.needs_double_s = false;
            plan
        })
    }

    pub(super) fn invalid(&self) -> &[usize] {
        &self.invalid
    }

    pub(super) fn aliases(&self, group: usize) -> &[usize] {
        self.aliases.get(group).map_or(&[], Vec::as_slice)
    }

    pub(super) fn params(&self, loaded: Option<Vec<Value>>) -> Vec<Value> {
        let mut params = vec![Value::List(self.bound.clone())];
        params.extend(loaded.map(Value::List));
        params
    }

    pub(super) fn query(
        &self,
        source: &str,
        column: &str,
        locator: Option<&str>,
        native: bool,
    ) -> String {
        // Loaded projections are already bounded to one small chunk.
        self.query_shape(source, column, locator, native, (!native).then_some(DictionaryKeys::Bytes))
    }

    pub(super) fn native_query(
        &self,
        conn: &Connection,
        source: &str,
        column: &str,
        locator: Option<&str>,
        keys: DictionaryKeys,
    ) -> Result<String> {
        let keys = match (keys, locator) {
            (DictionaryKeys::VerifiedBinaryText, Some("rowid")) => keys,
            _ => DictionaryKeys::Bytes,
        };
        let dictionary = self.prefers_dictionary(conn, source, column, keys)?;
        Ok(self.query_shape(source, column, locator, true, dictionary.then_some(keys)))
    }

    fn prefers_dictionary(
        &self, conn: &Connection, source: &str, column: &str, keys: DictionaryKeys,
    ) -> Result<bool> {
        const DICTIONARY_BUDGET: f64 = 224.0 * 1024.0 * 1024.0;
        self.prefers_dictionary_under(conn, source, column, DICTIONARY_BUDGET, keys)
    }

    fn prefers_dictionary_under(
        &self,
        conn: &Connection,
        source: &str,
        column: &str,
        budget: f64,
        keys: DictionaryKeys,
    ) -> Result<bool> {
        if self.aliases.is_empty() {
            return Ok(false);
        }
        prefers_dictionary_for_column(conn, source, column, budget, 2, keys)
    }

    pub(super) fn query_with_rule_mask(
        &self,
        source: &str,
        column: &str,
        locator: Option<&str>,
        native: bool,
    ) -> String {
        self.query_shape_with_mask(source, column, locator, native, (!native).then_some(DictionaryKeys::Bytes), true)
    }

    fn query_shape(
        &self,
        source: &str,
        column: &str,
        locator: Option<&str>,
        native: bool,
        dictionary: Option<DictionaryKeys>,
    ) -> String {
        self.query_shape_with_mask(source, column, locator, native, dictionary, false)
    }

    fn query_shape_with_mask(
        &self,
        source: &str,
        column: &str,
        locator: Option<&str>,
        native: bool,
        dictionary: Option<DictionaryKeys>,
        rule_mask: bool,
    ) -> String {
        let col = quote_ident(column);
        let locator = locator.unwrap_or("NULL::BIGINT");
        let raw = format!("CAST({col} AS VARCHAR)");
        let norm = if self.person_names {
            normalized_person_folded("folded")
        } else {
            normalized_folded("folded")
        };
        let digest = if native {
            "sha256(hit.raw)"
        } else {
            "NULL::VARCHAR"
        };
        // The rule proof must travel with the chosen locator, not with
        // the spelling group: duplicate display values can satisfy
        // different OR branches.
        let mask_column = if rule_mask { ", lead_mask" } else { "" };
        let row_mask = if rule_mask { ", rule_mask := lead_mask" } else { "" };
        let witness_mask = if rule_mask { ", rule_mask := witness.rule_mask" } else { "" };
        let primary_mask = if rule_mask { ", rule_mask := s.locators[1].rule_mask" } else { "" };
        let variant_mask = if rule_mask { ", rule_mask := r.locators[1].rule_mask" } else { "" };
        let output_mask = if rule_mask { ", hit.rule_mask" } else { "" };
        let values = match dictionary {
            Some(DictionaryKeys::VerifiedBinaryText) => {
                // A verified binary table with genuine rowids can group
                // the text in place and keep just the two smallest rowids.
                // No generated, nested or caller-supplied rowid reaches here.
                debug_assert!(!rule_mask);
                "SELECT raw, list_transform(min(source_locator, 2),
                             lambda pos: struct_pack(phys := pos)) AS locators
                 FROM base_rows GROUP BY raw".to_owned()
            }
            Some(DictionaryKeys::Bytes) => {
                // The byte dictionary also supports absent locators and
                // tables with an unknown or non-binary collation.
                format!("SELECT decode(raw_key) AS raw, arg_min(
                     struct_pack(phys := source_locator{row_mask}), coalesce(source_locator, -1), 2
                 ) AS locators FROM (
                     SELECT encode(raw) AS raw_key, source_locator{mask_column} FROM base_rows
                 ) keys GROUP BY raw_key")
            }
            None => format!("SELECT raw, list_value(struct_pack(phys := source_locator{row_mask})) AS locators FROM base_rows"),
        };
        let ordinary = "regexp_matches(folded, list_extract($1::VARCHAR[], 1))";
        let sharp = if self.needs_sharp_s { " OR contains(folded, 'ß')" } else { "" };
        let double = if self.needs_double_s { " OR contains(folded, 'ss')" } else { "" };
        let regex_filter = if sharp.is_empty() && double.is_empty() {
            ordinary.to_owned()
        } else {
            format!("({ordinary}{sharp}{double})")
        };
        let normal_rows = if native && dictionary.is_some() {
            // A group has evidence even when its physical locator is null:
            // the byte dictionary retains a struct for that observation.
            // Make the text predicates depend on the aggregate so DuckDB
            // cannot push them into the scan of duplicate source rows.
            format!(
                "SELECT raw, locators, CASE WHEN len(locators) > 0 THEN {norm} END AS norm
                 FROM folded_rows
                 WHERE CASE WHEN len(locators) > 0 THEN {regex_filter} ELSE FALSE END"
            )
        } else {
            format!("SELECT raw, locators, {norm} AS norm FROM folded_rows WHERE {regex_filter}")
        };
        let min_len = self.min_len.min(self.max_len);
        let max_len = self.max_len;
        let keys = if self.company_aliases {
            "list_transform(list_filter(string_split(terms[7 + ix * 6], chr(31)), lambda key: key <> ''), lambda key: encode(key))"
        } else {
            "[]::BLOB[]"
        };
        let admits_alias = if self.company_aliases {
            "WHEN list_contains(q.company_keys, encode(norm)) THEN TRUE"
        } else {
            ""
        };
        let is_alias = if self.company_aliases {
            "norm <> chosen.needle AND list_contains(chosen.company_keys, encode(norm))"
        } else {
            "FALSE"
        };
        let ranking = if self.company_aliases {
            "CASE WHEN distance = 0 THEN 0 WHEN alias_match THEN 1 ELSE 10002 - quality END"
        } else {
            "10000 - quality"
        };
        let reserve_ranking = if self.company_aliases {
            "CASE WHEN s.distance = 0 THEN 0 WHEN s.alias_match THEN 1 ELSE 10002 - s.quality END"
        } else {
            "10000 - s.quality"
        };
        // Exact equality after a German orthographic substitution is a
        // separate suggestion, never a new primary match or identity.
        let (variant_cte, variant_rows) = if self.needs_sharp_s || self.needs_double_s {
            (
                format!(r#", sharp_keys AS (
                 SELECT grp, needle, k, company_keys, replace(needle, 'ß', 'ss') AS key
                 FROM limits WHERE contains(needle, 'ß') OR contains(needle, 'ss')
             ), sharp_hits AS (
                 SELECT q.grp, arg_min(
                     struct_pack(raw := r.raw, distance := 0::UBIGINT,
                                 quality := 0::UINTEGER, locator := r.locators[1].phys, alias_match := FALSE{variant_mask}),
                     struct_pack(source_value := encode(r.raw),
                                 source_locator := coalesce(r.locators[1].phys, -1))
                 ) AS hit
                 FROM normal_rows r JOIN sharp_keys q
                   ON replace(r.norm, 'ß', 'ss') COLLATE "binary" = q.key COLLATE "binary"
                 WHERE r.norm COLLATE "binary" <> q.needle COLLATE "binary"
                   AND NOT list_contains(q.company_keys, encode(r.norm))
                   AND damerau_levenshtein(r.norm, q.needle) > q.k
                 GROUP BY q.grp
             )"#),
                "UNION ALL SELECT grp, hit, TRUE AS alternate, TRUE AS orthographic FROM sharp_hits",
            )
        } else {
            (String::new(), "")
        };

        // Use the OR of the guarded fragments as a global prefilter. For
        // shortlisted names a vectorised list predicate admits only plausible
        // groups before unnesting. This avoids both a full row/query product
        // and exploding every shortlisted string into all its substrings.
        // Each group appears once in the list; keep at most two final hits.
        let swaps = short_name_swaps("needle");
        format!(
            "WITH bound AS (SELECT $1::VARCHAR[] AS terms),
             needles AS (
                 SELECT ix AS grp, terms[2 + ix * {QUERY_STRIDE}] AS needle,
                        list_filter(terms[3 + ix * {QUERY_STRIDE}:6 + ix * {QUERY_STRIDE}],
                                    lambda key: key <> '') AS keys, {keys} AS company_keys
                 FROM bound, range(0, (len(terms) - 1) // {QUERY_STRIDE}) q(ix)
             ), limits AS (
                 SELECT *, length(needle) AS n, {swaps} AS short_swaps,
                        CASE WHEN n < 4 THEN 0 WHEN n < 8 THEN 1 WHEN n < 15 THEN 2 ELSE 3 END AS k
                 FROM needles
             ), packed AS (
                 SELECT list(struct_pack(
                     grp := grp, needle := needle, n := n, k := k, company_keys := company_keys,
                     short_swaps := short_swaps,
                     a := keys[1], b := keys[2], c := keys[3], d := keys[4]
                 ) ORDER BY grp) AS options
                 FROM limits
             ), base_rows AS (
                 SELECT {raw} AS raw, CAST({locator} AS BIGINT) AS source_locator{mask_column}
                 FROM {source} WHERE {col} IS NOT NULL AND length({raw}) <= 512
             ), candidates AS (
                 {values}
             ), folded_rows AS (
                 SELECT raw, locators, lower(strip_accents(raw)) AS folded FROM candidates
             ), normal_rows AS (
                 {normal_rows}
             ), pairs AS (
                 SELECT raw, locators, norm,
                     unnest(list_filter(options, lambda q:
                         CASE {admits_alias}
                              WHEN abs(length(norm) - q.n) > q.k THEN FALSE
                              WHEN q.k = 0 THEN norm = q.needle OR list_contains(q.short_swaps, norm)
                              ELSE contains(norm, q.a)
                                OR coalesce(contains(norm, q.b), FALSE)
                                OR coalesce(contains(norm, q.c), FALSE)
                                OR coalesce(contains(norm, q.d), FALSE)
                         END)) AS chosen
                 FROM normal_rows, packed
                 WHERE length(norm) BETWEEN {min_len} AND {max_len}
             ), distances AS (
                 SELECT raw, locators, chosen.grp AS grp, chosen.n AS n,
                        CASE WHEN list_contains(chosen.short_swaps, norm) THEN 1 ELSE chosen.k END AS k,
                        {is_alias} AS alias_match,
                        CASE WHEN norm = chosen.needle THEN 0
                             WHEN alias_match THEN 1
                             ELSE damerau_levenshtein(norm, chosen.needle) END AS distance
                 FROM pairs
             ), scores AS MATERIALIZED (
                 SELECT *, CASE WHEN alias_match THEN 9900
                          ELSE CAST(round(10000.0 * (n - distance) / n) AS UINTEGER) END AS quality
                 FROM distances WHERE distance <= k OR alias_match
             ), witnesses AS (
                 SELECT grp, raw, distance, quality, alias_match, unnest(locators) AS witness FROM scores
             ), primary_by_group AS (
                 SELECT grp, arg_min(
                    struct_pack(raw := raw, distance := distance, quality := quality, locator := witness.phys, alias_match := alias_match{witness_mask}),
                    struct_pack(rank_loss := {ranking}, distance := distance, source_value := raw,
                                source_locator := coalesce(witness.phys, -1)), 2
                 ) AS ranked FROM witnesses GROUP BY grp
             ), hits AS (
                 SELECT grp, unnest(ranked) AS hit, FALSE AS alternate FROM primary_by_group
                 UNION ALL
                 SELECT s.grp, arg_min(
                     struct_pack(raw := s.raw, distance := s.distance, quality := s.quality, locator := s.locators[1].phys, alias_match := s.alias_match{primary_mask}),
                     struct_pack(rank_loss := {reserve_ranking}, distance := s.distance, source_value := s.raw,
                                 source_locator := coalesce(s.locators[1].phys, -1))
                 ) AS hit, TRUE AS alternate
                 FROM scores s JOIN primary_by_group p ON s.grp=p.grp
                 WHERE encode(p.ranked[1].raw)=encode(p.ranked[2].raw)
                   AND encode(s.raw)<>encode(p.ranked[1].raw)
                 GROUP BY s.grp
             ){variant_cte}
             SELECT grp, left(hit.raw, 256), hit.locator, {digest},
                    hit.distance::UINTEGER, hit.quality, alternate, hit.raw, orthographic, hit.alias_match{output_mask}
             FROM (
                 SELECT *, FALSE AS orthographic FROM hits {variant_rows}
             ) all_hits
             ORDER BY grp, orthographic, alternate, hit.quality DESC, hit.distance, hit.raw, hit.locator"
        )
    }
}
