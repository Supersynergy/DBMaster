//! Classify cached output cells that lack their own formula tag. This reads
//! only a preflight-checked ZIP and retains coordinates, never cell contents.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    io::{self, BufReader, Read, Seek},
};

use quick_xml::{
    Reader as Xml,
    events::{BytesStart, Event},
};
use zip::ZipArchive;

use super::Control;

const MIB: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 4_096;
const MAX_AREAS: usize = 1_024;
const MAX_BOOK_AREAS: usize = 4_096;
const MAX_XML_WORK: usize = 128 * MIB;
const MAX_SHEET_XML: usize = 64 * MIB;
const MAX_EVENT_BYTES: usize = 256 * 1024;
const MAX_EVENTS: usize = 8_000_000;
const ROW_LIMIT: u32 = 1_048_576;
const COL_LIMIT: u32 = 16_384;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Literal,
    Cache,
    Unknown,
}

/// Missing entries are unverified, not literal. A verified sheet with no
/// ranges has an explicit entry with an empty index.
#[derive(Default)]
pub(super) struct Catalog {
    sheets: BTreeMap<String, Option<Box<Index>>>,
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("FormulaCatalog")
            .field("verified_sheets", &self.sheets.len())
            .finish()
    }
}

impl Catalog {
    pub(super) fn build<R: Read + Seek>(
        zip: &mut ZipArchive<R>,
        suspect: &BTreeSet<String>,
        control: &Control,
    ) -> Self {
        Self::read(zip, suspect, control).unwrap_or_default()
    }

    pub(super) fn kind(&self, sheet: &str, row: u32, col: u32) -> Kind {
        if row >= ROW_LIMIT || col >= COL_LIMIT {
            return Kind::Unknown;
        }
        match self.sheets.get(sheet) {
            Some(Some(index)) if index.contains(row, col) => Kind::Cache,
            Some(_) => Kind::Literal,
            None => Kind::Unknown,
        }
    }

    fn read<R: Read + Seek>(
        zip: &mut ZipArchive<R>,
        suspect: &BTreeSet<String>,
        control: &Control,
    ) -> Option<Self> {
        if zip.len() > MAX_ENTRIES || control.stopped() {
            return None;
        }
        let mut names = BTreeMap::new();
        for entry in zip.file_names() {
            let path = entry.ok()?;
            if !safe_path(&path)
                || names
                    .insert(path.to_ascii_lowercase(), path.into_owned())
                    .is_some()
            {
                return None;
            }
        }
        let workbook = workbook_sheets(zip, names.get("xl/workbook.xml")?, control)?;
        let relationships = workbook_links(zip, names.get("xl/_rels/workbook.xml.rels")?, control)?;

        // Multiple sheet records pointing to one member are an ambiguous
        // binding. Keep unrelated, independently resolved sheets usable.
        let mut resolved = Vec::new();
        let mut uses = BTreeMap::<&str, usize>::new();
        for (sheet, id) in &workbook {
            if let Some(Some(path)) = relationships.get(id)
                && names.contains_key(path)
            {
                *uses.entry(path).or_default() += 1;
                resolved.push((sheet, path));
            }
        }
        let mut catalog = Self::default();
        let mut bytes_left = MAX_XML_WORK;
        let mut areas_left = MAX_BOOK_AREAS;
        for (sheet, path) in resolved {
            if control.stopped() {
                return None;
            }
            if uses[path.as_str()] != 1 {
                continue;
            }
            let index = if suspect.contains(path) || names.contains_key("xl/metadata.xml") {
                let Some(areas) = zip
                    .by_name(&names[path])
                    .ok()
                    .and_then(|entry| worksheet_areas(entry, &mut bytes_left, control))
                else {
                    continue;
                };
                if areas.len() > areas_left {
                    continue;
                }
                areas_left -= areas.len();
                let Some(index) = Index::build(areas) else {
                    continue;
                };
                index
            } else {
                None
            };
            catalog.sheets.insert(sheet.clone(), index);
        }
        Some(catalog)
    }
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.starts_with('/')
        && !path.contains(['\\', ':', '\0'])
        && !path.split('/').any(|part| matches!(part, "." | ".."))
}

fn worksheet_path(target: &str) -> Option<String> {
    // Match Calamine's absolute or workbook-relative lookup, then its
    // ASCII case folding. Never guess a path from an escaping/URL target.
    let path = if let Some(path) = target.strip_prefix('/') {
        path.to_ascii_lowercase()
    } else {
        format!("xl/{}", target.to_ascii_lowercase())
    };
    let member = path.strip_prefix("xl/worksheets/")?.strip_suffix(".xml")?;
    (safe_path(&path)
        && !member.is_empty()
        && !member.contains('/')
        && !path.contains(['?', '#', '%', '&']))
    .then_some(path)
}

/// Return a relevant XML attribute only when its spelling agrees with
/// Calamine. It resolves sheet relationship IDs by local name; the other
/// keys here must be unqualified. Duplicate local keys fence the document.
fn attribute<'a>(
    tag: &'a BytesStart<'_>,
    key: &str,
    allow_prefix: bool,
) -> Option<Option<&'a str>> {
    let mut value = None;
    for attr in tag.attributes() {
        let attr = attr.ok()?;
        if attr.key.local_name().as_ref() != key {
            continue;
        }
        if value.is_some() || (!allow_prefix && attr.key.as_ref() != key) {
            return None;
        }
        let Cow::Borrowed(text) = attr.value else {
            return None;
        };
        if text.len() > 1024 {
            return None;
        }
        value = Some(text);
    }
    Some(value)
}

fn workbook_sheets<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    path: &str,
    control: &Control,
) -> Option<BTreeMap<String, String>> {
    let mut sheets = BTreeMap::new();
    let mut in_sheets = false;
    let mut saw_sheets = false;
    let mut budget = 8 * MIB;
    scan_xml(
        zip.by_name(path).ok()?,
        8 * MIB,
        &mut budget,
        control,
        |event, depth| {
            match event {
                Event::Start(tag) => match tag.local_name().as_ref() {
                    "workbook" if depth == 1 => {}
                    _ if depth == 1 => return None,
                    "sheets" if depth == 2 && !saw_sheets => {
                        saw_sheets = true;
                        in_sheets = true;
                    }
                    "sheets" | "workbook" => return None,
                    "sheet" if depth == 3 && in_sheets => {
                        let name = attribute(tag, "name", false)??;
                        let name = quick_xml::escape::unescape(name).ok()?.into_owned();
                        let id = attribute(tag, "id", true)??;
                        if id.is_empty()
                            || id.contains('&')
                            || name.is_empty()
                            || sheets.len() >= MAX_ENTRIES
                            || sheets.insert(name, id.to_owned()).is_some()
                        {
                            return None;
                        }
                    }
                    "sheet" => return None,
                    _ => {}
                },
                Event::End(tag) if tag.local_name().as_ref() == "sheets" => in_sheets = false,
                _ => {}
            }
            Some(())
        },
    )?;
    Some(sheets)
}

fn workbook_links<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    path: &str,
    control: &Control,
) -> Option<BTreeMap<String, Option<String>>> {
    const WORKSHEET_TYPES: [&str; 2] = [
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet",
        "http://purl.oclc.org/ooxml/officeDocument/relationships/worksheet",
    ];
    let mut links = BTreeMap::new();
    let mut budget = MIB;
    scan_xml(
        zip.by_name(path).ok()?,
        MIB,
        &mut budget,
        control,
        |event, depth| {
            if let Event::Start(tag) = event {
                match tag.local_name().as_ref() {
                    "Relationships" if depth == 1 => {}
                    _ if depth == 1 => return None,
                    "Relationship" if depth == 2 => {
                        let id = attribute(tag, "Id", false)??;
                        let kind = attribute(tag, "Type", false)??;
                        let target = attribute(tag, "Target", false)??;
                        let mode = attribute(tag, "TargetMode", false)?;
                        if id.is_empty() || id.contains('&') || links.len() >= MAX_ENTRIES {
                            return None;
                        }
                        let path = if WORKSHEET_TYPES.contains(&kind)
                            && mode.is_none_or(|mode| mode.eq_ignore_ascii_case("Internal"))
                        {
                            worksheet_path(target)
                        } else {
                            None
                        };
                        if links.insert(id.to_owned(), path).is_some() {
                            return None;
                        }
                    }
                    "Relationship" | "Relationships" => return None,
                    _ => {}
                }
            }
            Some(())
        },
    )?;
    Some(links)
}

#[derive(Clone, Copy, Debug)]
struct Area {
    top: u32,
    bottom: u32,
    left: u32,
    right: u32,
}

impl Area {
    fn parse(value: &str) -> Option<Self> {
        let (first, last) = value.split_once(':').unwrap_or((value, value));
        let (top, left) = coordinate(first, true)?;
        let (bottom, right) = coordinate(last, true)?;
        (top <= bottom && left <= right).then_some(Self {
            top,
            bottom,
            left,
            right,
        })
    }

    fn contains(self, row: u32, col: u32) -> bool {
        (self.top..=self.bottom).contains(&row) && (self.left..=self.right).contains(&col)
    }
}

fn coordinate(raw: &str, absolute_allowed: bool) -> Option<(u32, u32)> {
    let raw = if absolute_allowed {
        raw.strip_prefix('$').unwrap_or(raw)
    } else {
        raw
    };
    let end = raw.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !(1..=3).contains(&end) {
        return None;
    }
    let (column, row) = raw.split_at(end);
    let col = column.bytes().fold(0u32, |acc, byte| {
        acc * 26 + u32::from(byte.to_ascii_uppercase() - b'A' + 1)
    });
    let row = decimal(if absolute_allowed {
        row.strip_prefix('$').unwrap_or(row)
    } else {
        row
    })?;
    (row > 0 && row <= ROW_LIMIT && col <= COL_LIMIT).then(|| (row - 1, col - 1))
}

fn decimal(value: &str) -> Option<u32> {
    (!value.is_empty() && value.len() <= 10 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

#[derive(Debug)]
struct Index {
    row: u32,
    spanning: Vec<Area>,
    before: Option<Box<Self>>,
    after: Option<Box<Self>>,
}

impl Index {
    fn build(mut areas: Vec<Area>) -> Option<Option<Box<Self>>> {
        if areas.is_empty() {
            return Some(None);
        }
        areas.sort_unstable_by_key(|area| area.top);
        let row = areas[areas.len() / 2].top;
        let (mut before, mut after, mut spanning) = (Vec::new(), Vec::new(), Vec::new());
        for area in areas {
            if area.bottom < row {
                before.push(area);
            } else if area.top > row {
                after.push(area);
            } else {
                spanning.push(area);
            }
        }
        spanning.sort_unstable_by_key(|area| area.left);
        if spanning
            .windows(2)
            .any(|pair| pair[0].right >= pair[1].left)
        {
            return None;
        }
        Some(Some(Box::new(Self {
            row,
            spanning,
            before: Self::build(before)?,
            after: Self::build(after)?,
        })))
    }

    fn contains(&self, row: u32, col: u32) -> bool {
        let next = self.spanning.partition_point(|area| area.left <= col);
        if next > 0 && self.spanning[next - 1].contains(row, col) {
            return true;
        }
        if row < self.row {
            self.before
                .as_ref()
                .is_some_and(|node| node.contains(row, col))
        } else if row > self.row {
            self.after
                .as_ref()
                .is_some_and(|node| node.contains(row, col))
        } else {
            false
        }
    }
}

fn worksheet_areas(
    input: impl Read,
    remaining: &mut usize,
    control: &Control,
) -> Option<Vec<Area>> {
    let mut in_data = false;
    let mut saw_data = false;
    let mut row_open = false;
    let mut cell = None;
    let mut cell_open = false;
    let mut row_number = None;
    let mut last_position = None;
    let mut formula_seen = false;
    let mut child_open = false;
    let mut areas = Vec::new();
    let mut metadata = Vec::new();
    let mut masters = BTreeMap::new();
    let mut children = Vec::new();
    scan_xml(input, MAX_SHEET_XML, remaining, control, |event, depth| {
        match event {
            Event::Start(tag) => match tag.local_name().as_ref() {
                "worksheet" if depth == 1 => {}
                _ if depth == 1 => return None,
                "sheetData" if depth == 2 && !saw_data => {
                    saw_data = true;
                    in_data = true;
                }
                "row" if depth == 3 && in_data => {
                    row_open = true;
                    row_number = match attribute(tag, "r", false)? {
                        Some(r) => Some(decimal(r)?.checked_sub(1)?),
                        None => None,
                    };
                    if row_number.is_some_and(|row| row >= ROW_LIMIT) {
                        return None;
                    }
                }
                "c" if depth == 4 && row_open => {
                    formula_seen = false;
                    cell_open = true;
                    cell = match attribute(tag, "r", false)? {
                        Some(r) => {
                            let position = coordinate(r, false)?;
                            if row_number.is_some_and(|row| row != position.0)
                                || last_position.is_some_and(|last| last >= position)
                            {
                                return None;
                            }
                            last_position = Some(position);
                            Some(position)
                        }
                        None => None,
                    };
                    if attribute(tag, "cm", false)?.is_some()
                        || attribute(tag, "vm", false)?.is_some()
                    {
                        if metadata.len() >= MAX_AREAS {
                            return None;
                        }
                        metadata.push(cell?);
                    }
                }
                "f" if depth == 5 && cell_open && !formula_seen => {
                    formula_seen = true;
                    let kind = attribute(tag, "t", false)?;
                    let reference = attribute(tag, "ref", false)?;
                    match kind {
                        None | Some("normal") if reference.is_none() => {}
                        Some("array" | "dataTable" | "shared") => {
                            let (row, col) = cell?;
                            let shared = if kind == Some("shared") {
                                Some(decimal(attribute(tag, "si", false)??)?)
                            } else {
                                None
                            };
                            if let Some(reference) = reference {
                                let area = Area::parse(reference)?;
                                if !area.contains(row, col) || areas.len() >= MAX_AREAS {
                                    return None;
                                }
                                if let Some(id) = shared
                                    && masters.insert(id, area).is_some()
                                {
                                    return None;
                                }
                                areas.push(area);
                            } else if let Some(id) = shared {
                                if children.len() >= MAX_AREAS {
                                    return None;
                                }
                                children.push((id, row, col));
                                child_open = true;
                            } else {
                                return None;
                            }
                        }
                        _ => return None,
                    }
                }
                "sheetData" | "row" | "c" | "f" => return None,
                _ if child_open => return None,
                _ => {}
            },
            Event::End(tag) => match tag.local_name().as_ref() {
                "f" => child_open = false,
                "c" => {
                    cell = None;
                    cell_open = false;
                }
                "row" => row_open = false,
                "sheetData" => in_data = false,
                _ => {}
            },
            Event::Text(text)
                if child_open && !text.bytes().all(|byte| byte.is_ascii_whitespace()) =>
            {
                return None;
            }
            Event::CData(_) | Event::GeneralRef(_) if child_open => return None,
            _ => {}
        }
        Some(())
    })?;
    if !saw_data {
        return None;
    }
    for (id, row, col) in children {
        // Without its master the declared shared range is unknown, even if
        // the child itself visibly has a formula tag. No cell on this sheet
        // can then authorize an external contact as a proven literal.
        if !masters.get(&id)?.contains(row, col) {
            return None;
        }
    }
    for (i, area) in areas.iter().enumerate() {
        if areas[..i].iter().any(|other| {
            area.top <= other.bottom
                && other.top <= area.bottom
                && area.left <= other.right
                && other.left <= area.right
        }) {
            return None;
        }
    }
    if metadata
        .iter()
        .any(|&(row, col)| !areas.iter().any(|area| area.contains(row, col)))
    {
        return None;
    }
    Some(areas)
}

struct XmlBudget<'a, R> {
    input: R,
    total: &'a mut usize,
    member: usize,
    event: usize,
}

impl<R: Read> Read for XmlBudget<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(*self.total).min(self.member).min(self.event);
        if len == 0 {
            return Err(io::Error::other("Formula-origin XML budget"));
        }
        let len = self.input.read(&mut buf[..len])?;
        *self.total -= len;
        self.member -= len;
        self.event -= len;
        Ok(len)
    }
}

fn scan_xml(
    input: impl Read,
    max_bytes: usize,
    remaining: &mut usize,
    control: &Control,
    mut handle: impl FnMut(&Event<'_>, usize) -> Option<()>,
) -> Option<()> {
    let mut xml = Xml::from_reader(BufReader::new(XmlBudget {
        input,
        total: remaining,
        member: max_bytes,
        event: MAX_EVENT_BYTES,
    }));
    xml.config_mut().expand_empty_elements = true;
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut roots = 0usize;
    for _ in 0..MAX_EVENTS {
        if control.stopped() {
            return None;
        }
        xml.get_mut().get_mut().event = MAX_EVENT_BYTES;
        buffer.clear();
        let event = xml.read_event_into(&mut buffer).ok()?;
        match &event {
            Event::Start(_) => {
                if depth == 0 {
                    roots += 1;
                    if roots != 1 {
                        return None;
                    }
                }
                depth += 1;
                if depth > 64 {
                    return None;
                }
                handle(&event, depth)?;
            }
            Event::End(_) => {
                handle(&event, depth)?;
                depth = depth.checked_sub(1)?;
            }
            Event::Decl(decl) => {
                if let Some(encoding) = decl.encoding()
                    && !encoding.ok()?.eq_ignore_ascii_case("utf-8")
                {
                    return None;
                }
            }
            Event::DocType(_) | Event::Empty(_) => return None,
            Event::Text(text)
                if depth == 0 && !text.bytes().all(|byte| byte.is_ascii_whitespace()) =>
            {
                return None;
            }
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => return None,
            Event::Eof => return (depth == 0 && roots == 1).then_some(()),
            _ => handle(&event, depth)?,
        }
    }
    None
}
