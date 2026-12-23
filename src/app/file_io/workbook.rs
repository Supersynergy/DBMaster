//! Patch scalar cells without serialising the workbook from its table view.
use anyhow::{Context, Result, bail, ensure};
use calamine::{Reader as _, open_workbook_auto};
use dbmaster::data::{CellValue, DataTable};
use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;

#[path = "workbook_dates.rs"]
mod dates;

#[path = "workbook_sparse.rs"]
mod sparse;

#[path = "workbook_times.rs"]
mod times;

#[path = "../../formats/xlsx_integer.rs"]
mod integers;

#[derive(Default)]
struct PatchTypes {
    date_1904: bool,
    times: HashMap<String, times::TimeCell>,
}

pub(super) fn whole_xlsx(
    table: &DataTable,
    target: &Path,
    mode: crate::app::state::SaveMode,
) -> bool {
    let xlsx = |path: &Path| {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"))
    };
    !matches!(
        mode,
        crate::app::state::SaveMode::Copy { filtered: true, .. }
    ) && (!table.structural_changes || original(table, target))
        && xlsx(target)
        && table
            .source_path
            .as_deref()
            .map(Path::new)
            .is_some_and(xlsx)
}

pub(super) fn original(table: &DataTable, path: &Path) -> bool {
    let Some(source) = table.source_path.as_deref().map(Path::new) else {
        return false;
    };
    source
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "xlsx" | "xlsm" | "xlsb" | "xls" | "xlm" | "ods"
            )
        })
        && (source == path
            || source
                .canonicalize()
                .ok()
                .is_some_and(|p| path.canonicalize().ok().as_ref() == Some(&p)))
}

fn attr(tag: &BytesStart<'_>, key: &str) -> Result<Option<String>> {
    tag.try_get_attribute(key)?
        .map(|a| {
            Ok(a.normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                .into_owned())
        })
        .transpose()
}

fn lookup(xml: &str, element: &str, key: &str, value: &str, result: &str) -> Result<String> {
    let mut reader = Reader::from_str(xml);
    let mut found = None;
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e)
                if e.name().as_ref() == element && attr(&e, key)?.as_deref() == Some(value) =>
            {
                ensure!(found.is_none(), "Ambiguous workbook relationship");
                found = Some(attr(&e, result)?.context("Missing workbook relationship")?);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    found.context("Could not resolve the worksheet relationship")
}

fn part(zip: &mut zip::ZipArchive<BufReader<&File>>, name: &str) -> Result<String> {
    let limit = dbmaster::formats::compression::max_decompressed();
    let mut value = String::new();
    zip.by_name(name)?
        .take(limit.saturating_add(1))
        .read_to_string(&mut value)?;
    ensure!(
        value.len() as u64 <= limit,
        "Worksheet XML exceeds the configured decompression limit"
    );
    Ok(value)
}

fn cell_value(value: &CellValue) -> Result<(&'static str, String)> {
    Ok(match value {
        CellValue::String(s) => {
            ensure!(
                s.encode_utf16().count() <= 32767
                    && !s.as_bytes().windows(7).any(|w| w.starts_with(b"_x")
                        && w[2..6].iter().all(u8::is_ascii_hexdigit)
                        && w[6] == b'_')
                    && s.chars().all(|c| c == '\n'
                        || c == '\t'
                        || (c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}')),
                "Text cannot be represented safely in this workbook"
            );
            (
                "inlineStr",
                format!(
                    "<is><t xml:space=\"preserve\">{}</t></is>",
                    quick_xml::escape::escape(s.as_str())
                ),
            )
        }
        CellValue::Bool(b) => ("b", format!("<v>{}</v>", u8::from(*b))),
        CellValue::Int(n) => {
            ensure!(
                integers::exact_number(*n).is_some(),
                "This integer cannot be stored exactly as an Excel number. Use Export workbook to keep its digits as text"
            );
            ("n", format!("<v>{n}</v>"))
        }
        CellValue::Float(n) if n.is_finite() => ("n", format!("<v>{n}</v>")),
        _ => bail!("In-place workbook edits support text, numbers and booleans"),
    })
}

// Only plain scalar cell contents can be replaced. Anything else, including rich
// runs, formula elements, extension metadata and custom cell attributes, survives
// by refusing the edit.
fn replace_cell(
    tag: &BytesStart<'_>,
    body: &str,
    address: &str,
    value: &CellValue,
    types: &PatchTypes,
) -> Result<String> {
    for attribute in tag.attributes() {
        ensure!(
            matches!(attribute?.key.as_ref(), "r" | "s" | "t"),
            "Unsupported metadata at {address}"
        );
    }
    let scalar = body
        .strip_prefix("<v>")
        .and_then(|s| s.strip_suffix("</v>"))
        .is_some_and(|s| !s.contains('<'));
    let inline = body
        .strip_prefix("<is><t>")
        .or_else(|| body.strip_prefix("<is><t xml:space=\"preserve\">"))
        .and_then(|s| s.strip_suffix("</t></is>"))
        .is_some_and(|s| !s.contains('<'));
    ensure!(
        body.is_empty() || scalar || inline,
        "Formula or unsupported cell contents at {address}"
    );
    let style = attr(tag, "s")?.map(|s| s.parse()).transpose()?;
    if dates::calendar_value(value) {
        let kind = attr(tag, "t")?;
        let iso = kind.as_deref() == Some("d");
        ensure!(
            iso || (matches!(kind.as_deref(), None | Some("n")) && style.is_some()),
            "No existing date format at {address}"
        );
        return Ok(cell_xml(
            address,
            style,
            Some(dates::encode(value, address, iso, types.date_1904)?),
        ));
    }
    if times::is_time(value) {
        ensure!(
            scalar && style.is_some() && matches!(attr(tag, "t")?.as_deref(), None | Some("n")),
            "No existing numeric time format at {address}"
        );
        let kind = types
            .times
            .get(address)
            .context("Time format could not be verified")?;
        return Ok(cell_xml(
            address,
            style,
            Some(kind.encode(value, address, types.date_1904)?),
        ));
    }
    scalar_cell(address, style, value)
}

fn scalar_cell(address: &str, style: Option<u32>, value: &CellValue) -> Result<String> {
    let encoded = (!matches!(value, CellValue::Null))
        .then(|| cell_value(value))
        .transpose()?;
    Ok(cell_xml(address, style, encoded))
}

fn cell_xml(address: &str, style: Option<u32>, encoded: Option<(&str, String)>) -> String {
    let mut out = format!("<c r=\"{address}\"");
    if let Some(id) = style {
        out.push_str(&format!(" s=\"{id}\""));
    }
    if let Some((kind, contents)) = encoded {
        out.push_str(&format!(" t=\"{kind}\">{contents}</c>"));
    } else {
        // Keep the address and style, but not the old value or scalar type.
        out.push_str("/>");
    }
    out
}

struct XmlChange {
    start: usize,
    end: usize,
    cell: String,
}

fn patch(
    xml: &str,
    mut changes: HashMap<String, &CellValue>,
    types: &PatchTypes,
) -> Result<String> {
    let mut reader = Reader::from_str(xml);
    let mut splices = Vec::with_capacity(changes.len());
    let mut stack = Vec::new();
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let name = e.name();
                ensure!(
                    name.local_name().as_ref() != "sheetProtection",
                    "This worksheet is protected"
                );
                if name.local_name().as_ref() == "f" {
                    ensure!(
                        attr(e, "ref")?.is_none(),
                        "Range formulas require an Excel editor"
                    );
                }
                if name.as_ref() == "c"
                    && stack == ["worksheet", "sheetData", "row"]
                    && let Some(address) = attr(e, "r")?
                    && let Some(value) = changes.remove(&address)
                {
                    let body = if matches!(event, Event::Start(_)) {
                        let span = reader.read_to_end(name)?;
                        &xml[span.start as usize..span.end as usize]
                    } else {
                        ""
                    };
                    splices.push(XmlChange {
                        start,
                        end: reader.buffer_position() as usize,
                        cell: replace_cell(e, body, &address, value, types)?,
                    });
                } else if matches!(event, Event::Start(_)) {
                    stack.push(name.as_ref().to_owned());
                }
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !changes.is_empty() {
        // Plan against the original bytes so mixed edits only build one
        // output copy. At a shared offset insert before replacing the
        // following cell; stable ordering keeps adjacent inserts in order.
        splices.extend(sparse::plan(xml, changes)?);
        splices.sort_by_key(|edit| (edit.start, edit.end));
    }
    let mut out = String::with_capacity(xml.len());
    let mut copied = 0;
    for edit in splices {
        ensure!(copied <= edit.start, "Overlapping worksheet edits");
        out.push_str(&xml[copied..edit.start]);
        out.push_str(&edit.cell);
        copied = edit.end;
    }
    out.push_str(&xml[copied..]);
    Ok(out)
}

// Preserve the workbook's calculation mode. A manual workbook deliberately
// disables automatic calculation, so changing an input requires a separate export.
fn request_recalculation(xml: &str) -> Result<String> {
    const REQUEST: &str = "<calcPr fullCalcOnLoad=\"1\"/>";
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    let mut insertion = None;
    loop {
        let begin = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        match &event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.name();
                if depth == 0 {
                    ensure!(
                        name.as_ref() == "workbook",
                        "Unsupported workbook namespace"
                    );
                } else if depth == 1 && name.as_ref() == "calcPr" {
                    ensure!(
                        attr(tag, "calcMode")?.as_deref() != Some("manual"),
                        "Workbook uses manual calculation. Use Export workbook to export the active table"
                    );
                    if matches!(attr(tag, "fullCalcOnLoad")?.as_deref(), Some("1" | "true")) {
                        return Ok(xml.to_owned());
                    }
                    let mut patched = BytesStart::new("calcPr");
                    for attribute in tag.attributes() {
                        let attribute = attribute?;
                        if attribute.key.as_ref() != "fullCalcOnLoad" {
                            patched.push_attribute(attribute);
                        }
                    }
                    patched.push_attribute(("fullCalcOnLoad", "1"));
                    let mut writer = quick_xml::Writer::new(Vec::new());
                    writer.write_event(if matches!(event, Event::Empty(_)) {
                        Event::Empty(patched)
                    } else {
                        Event::Start(patched)
                    })?;
                    let mut out = xml.to_owned();
                    out.replace_range(
                        begin..reader.buffer_position() as usize,
                        std::str::from_utf8(&writer.into_inner())?,
                    );
                    return Ok(out);
                } else if depth == 1
                    && matches!(
                        name.as_ref(),
                        "oleSize"
                            | "customWorkbookViews"
                            | "pivotCaches"
                            | "smartTagPr"
                            | "smartTagTypes"
                            | "webPublishing"
                            | "fileRecoveryPr"
                            | "webPublishObjects"
                            | "extLst"
                    )
                {
                    insertion.get_or_insert(begin);
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    let mut out = xml.to_owned();
                    out.insert_str(insertion.unwrap_or(begin), REQUEST);
                    return Ok(out);
                }
            }
            Event::Eof => bail!("Incomplete workbook XML"),
            _ => {}
        }
    }
}

#[cfg(target_os = "macos")]
fn copy_file_metadata(source: &File, destination: &File) -> Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: Both descriptors remain open and copyfile accepts a null state.
    let status = unsafe {
        libc::fcopyfile(
            source.as_raw_fd(),
            destination.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_XATTR | libc::COPYFILE_ACL,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error()).context("Preserving workbook metadata");
    }
    Ok(())
}

fn same_value(a: &CellValue, b: &CellValue) -> bool {
    match (a, b) {
        (CellValue::Int(i), CellValue::Float(f)) | (CellValue::Float(f), CellValue::Int(i)) => {
            integers::exact_number(*i) == Some(*f)
        }
        _ => {
            a == b
                || dates::parse(a)
                    .zip(dates::parse(b))
                    .is_some_and(|(a, b)| a == b)
        }
    }
}

// Rename the workbook behind an in-place link, keeping the user's link in the
// directory. A Save As must never follow a link into a different workbook.
fn destination_for(source: &Path, path: &Path) -> Result<std::path::PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            let target = path
                .canonicalize()
                .context("Resolving workbook destination")?;
            if meta.file_type().is_symlink() {
                ensure!(
                    source.canonicalize()? == target,
                    "Destination link points to a different file"
                );
            }
            Ok(target)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            Ok(parent
                .canonicalize()?
                .join(path.file_name().context("Missing workbook name")?))
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) fn save(path: &Path, sheet: Option<&str>, table: &DataTable) -> Result<()> {
    ensure!(
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("xlsx")),
        "Use Save As to export this workbook to a new file"
    );
    ensure!(
        !table.structural_changes
            && table.row_offset == 0
            && table.total_rows.is_none_or(|n| n == table.row_count()),
        "Rows or columns changed. Use Export workbook to write the table as a sheet"
    );
    let source = table
        .source_path
        .as_deref()
        .map(Path::new)
        .context("No source workbook")?;
    let stamp = super::file_stamp(source).context("Missing source workbook")?;
    let destination_path = destination_for(source, path)?;
    let destination_stamp = super::file_stamp(&destination_path);
    let file = File::open(source)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(&file))?;
    let mut expanded = 0_u64;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        ensure!(
            !entry
                .name()?
                .to_ascii_lowercase()
                .starts_with("_xmlsignatures/"),
            "Signed workbooks require a separate export"
        );
        expanded = expanded.saturating_add(entry.size());
    }
    ensure!(
        expanded <= dbmaster::formats::compression::max_decompressed(),
        "Workbook exceeds the configured decompression limit"
    );
    let mut book = open_workbook_auto(source)?;
    let sheets = book.sheet_names();
    let name = match sheet {
        Some(s) => s,
        None if sheets.len() == 1 => &sheets[0],
        None => bail!("Select a named worksheet before saving"),
    };
    let raw = book.worksheet_range(name)?;
    let origin = raw.start();
    // Retain only the source format of edited time cells before releasing
    // the raw range. The table reader can promote a clock value to a
    // Duration to make a mixed column editable, but its style is unchanged.
    let original_times: HashMap<_, _> = table
        .edits
        .iter()
        .filter_map(|(&(r, c), value)| {
            if !times::is_time(value) {
                return None;
            }
            let kind = times::TimeCell::from_raw(raw.get((r.checked_add(1)?, c))?)?;
            Some(((r, c), kind))
        })
        .collect();
    drop(raw);
    drop(book);
    let base = ExcelReader.read_table(source, name)?;
    // The reader trims trailing rows containing no values. A previous
    // clear leaves those rows in the live tab and their styled cell
    // addresses in the XML; only a missing, wholly blank suffix can match.
    let missing_rows_are_blank = table.rows.get(base.rows.len()..).is_some_and(|rows| {
        rows.iter().all(|row| {
            row.len() == table.col_count() && row.iter().all(|cell| matches!(cell, CellValue::Null))
        })
    });
    ensure!(
        base.columns
            .iter()
            .map(|c| &c.name)
            .eq(table.columns.iter().map(|c| &c.name))
            && missing_rows_are_blank
            && base
                .rows
                .iter()
                .zip(&table.rows)
                .all(|(a, b)| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))),
        "The worksheet or its row order changed. Reopen it before editing"
    );

    let mut changes = HashMap::new();
    let mut types = PatchTypes::default();
    for (&(r, c), value) in &table.edits {
        ensure!(
            r < table.row_count() && c < table.col_count(),
            "Edit outside the worksheet"
        );
        let original = table
            .original_value(r, c)
            .context("Edit outside the worksheet")?;
        if dates::calendar_value(original) {
            ensure!(
                dates::calendar_value(value),
                "Use a date or timestamp for an existing date cell"
            );
        } else if times::is_time(original) {
            ensure!(
                times::same_family(original, value),
                "Keep the existing clock or duration type, or use a separate export"
            );
        } else {
            ensure!(
                !dates::calendar_value(value),
                "New date formats require a separate workbook export"
            );
            ensure!(
                !times::is_time(value),
                "New time formats require a separate workbook export"
            );
        }
        ensure!(
            dates::calendar_value(original)
                || times::is_time(original)
                || matches!(
                    original,
                    CellValue::Null
                        | CellValue::Bool(_)
                        | CellValue::Int(_)
                        | CellValue::Float(_)
                        | CellValue::String(_)
                ),
            "This cell type requires a separate workbook export"
        );
        ensure!(
            !base.formulas.contains_key(&(r, c)),
            "Formula cells require a separate export"
        );
        if same_value(value, original) {
            continue;
        }
        let (row, col) = origin.context("Empty worksheet")?;
        let addr = rust_xlsxwriter::utility::row_col_to_cell(
            row + u32::try_from(r)? + 1,
            u16::try_from(col as usize + c)?,
        );
        if times::is_time(value) {
            let kind = original_times
                .get(&(r, c))
                .copied()
                .with_context(|| format!("No existing numeric time format at {addr}"))?;
            types.times.insert(addr.clone(), kind);
        }
        changes.insert(addr, value);
    }
    let commit = |destination: File| -> Result<()> {
        #[cfg(target_os = "macos")]
        copy_file_metadata(&file, &destination)?;
        if destination_stamp.is_none() {
            destination.set_permissions(file.metadata()?.permissions())?;
        }
        destination.sync_all()?;
        ensure!(
            super::file_stamp(source) == Some(stamp),
            "Source workbook changed during save"
        );
        ensure!(
            destination_for(source, path)? == destination_path
                && super::file_stamp(&destination_path) == destination_stamp,
            "Destination workbook changed during save"
        );
        Ok(())
    };
    if changes.is_empty() {
        if original(table, path) {
            return Ok(());
        }
        return dbmaster::formats::write_atomically(&destination_path, |tmp| {
            let mut copy = File::create_new(tmp)?;
            std::io::copy(&mut File::open(source)?, &mut copy)?;
            commit(copy)
        });
    }
    let workbook = part(&mut archive, "xl/workbook.xml")?;
    let recalc = request_recalculation(&workbook)?;
    let id = lookup(&workbook, "sheet", "name", name, "r:id")?;
    let target = lookup(
        &part(&mut archive, "xl/_rels/workbook.xml.rels")?,
        "Relationship",
        "Id",
        &id,
        "Target",
    )?;
    let member = target
        .strip_prefix('/')
        .map_or_else(|| format!("xl/{target}"), str::to_owned);
    ensure!(
        member.starts_with("xl/worksheets/") && !member.contains(".."),
        "Unsupported worksheet path"
    );
    types.date_1904 = changes.values().any(|value| {
        dates::calendar_value(value) || matches!(value, CellValue::Duration(ns) if *ns < 0)
    }) && dates::uses_1904_epoch(&workbook)?;
    let xml = patch(&part(&mut archive, &member)?, changes, &types)?;
    dbmaster::formats::write_atomically(&destination_path, |tmp| {
        let mut output = zip::ZipWriter::new(File::create_new(tmp)?);
        output.set_raw_comment(archive.comment().into())?;
        for i in 0..archive.len() {
            let entry = archive.by_index_raw(i)?;
            let name = entry.name()?;
            let replacement = if name == member {
                Some(&xml)
            } else if name == "xl/workbook.xml" && recalc != workbook {
                Some(&recalc)
            } else {
                None
            };
            if let Some(replacement) = replacement {
                output.start_file(name.as_ref(), entry.options())?;
                output.write_all(replacement.as_bytes())?;
            } else {
                output.raw_copy_file(entry)?;
            }
        }
        commit(output.finish()?)
    })
}

#[cfg(test)]
#[path = "workbook_tests.rs"]
mod tests;
