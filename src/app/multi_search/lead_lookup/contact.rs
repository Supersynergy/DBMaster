//! An exact lead match can propose a recipient. Only a separate, freshly
//! verified confirmation can yield a URI; this module never opens it.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use eframe::egui;
use dbmaster::{
    data::{CellValue, DataTable, id_checks},
    i18n::t,
};

use crate::app::{
    pushdown::{ServerTask, spawn_local_fallible},
    state::TabState,
};

use super::{Control, Hit, MAX_HITS, Role, Snapshot, batch, loaded, origin};

#[derive(Clone)]
pub(super) struct Offer {
    recipient: String,
    hit: Hit,
}

impl Offer {
    pub(super) fn single(snapshot: &Snapshot, input: &str) -> Option<Self> {
        if !allowed_address(input)
            || !snapshot.finished
            || !snapshot.errors.is_empty()
            || !snapshot.native_failed.is_empty()
            || !snapshot.native_files_failed.is_empty()
            || !snapshot.native_unmatched.is_empty()
            || !snapshot.missing_details.is_empty()
            || snapshot.loaded.values().any(|coverage| {
                coverage.changed || coverage.partial || !coverage.covered || coverage.omitted > 0
            })
        {
            return None;
        }
        let mut exact = snapshot.hits.iter().filter(|hit| hit.distance == 0);
        // Hitting the ranking limit cannot prove that the retained rows are
        // all the candidates, even when they happen to have the same address.
        if exact.clone().take(MAX_HITS).count() >= MAX_HITS {
            return None;
        }
        let candidate = exact.clone().find(|hit| eligible(hit, input))?;
        if exact.any(|hit| {
            !same_record(candidate, hit)
                || hit.alias_match
                || (hit.role == Role::Email && !eligible(hit, input))
        }) {
            return None;
        }
        Some(Self::new(candidate))
    }

    pub(super) fn batch(result: &batch::ResultSet, slot: usize) -> Option<Self> {
        let input = result.request.entries.get(slot)?;
        if result.request.mode != batch::Mode::Exact
            || result.request.has_row_filters()
            || !allowed_address(input)
        {
            return None;
        }
        let summary = result.summary(slot);
        if summary.partial || summary.status != batch::Status::Found {
            return None;
        }
        let [hit] = summary.hits.as_slice() else {
            return None;
        };
        eligible(hit, input).then(|| Self::new(hit))
    }

    fn new(hit: &Hit) -> Self {
        let mut hit = hit.clone();
        // Consent needs only the matching address and its original witness.
        hit.context = Default::default();
        Self {
            recipient: hit.value.clone(),
            hit,
        }
    }

    pub(super) fn belongs_to(&self, hit: &Hit) -> bool {
        eligible(hit, &self.recipient) && same_record(&self.hit, hit)
    }

    fn same_offer(&self, other: &Self) -> bool {
        if !self.belongs_to(&other.hit) || self.hit.column != other.hit.column {
            return false;
        }
        match (&self.hit.origin, &other.hit.origin) {
            (
                Some(origin::Anchor::Native { digest, .. }),
                Some(origin::Anchor::Native { digest: other, .. }),
            ) => digest == other,
            (Some(origin::Anchor::Loaded(_)), Some(origin::Anchor::Loaded(_))) => true,
            (Some(origin::Anchor::Sqlite(a)), Some(origin::Anchor::Sqlite(b))) => a.same_witness(b),
            (Some(origin::Anchor::Parquet(a)), Some(origin::Anchor::Parquet(b))) => {
                a.same_witness(b)
            }
            #[cfg(unix)]
            (Some(origin::Anchor::Delimited(a)), Some(origin::Anchor::Delimited(b))) => {
                a.same_witness(b)
            }
            #[cfg(unix)]
            (Some(origin::Anchor::Xlsx(a)), Some(origin::Anchor::Xlsx(b))) => a.same_witness(b),
            _ => false,
        }
    }

    fn source_label(&self) -> String {
        if self.hit.path.as_os_str().is_empty() {
            self.hit.table.clone()
        } else {
            format!("{} / {}", super::file_label(&self.hit.path), self.hit.table)
        }
    }

    fn available(&self, tabs: &[TabState]) -> bool {
        match &self.hit.origin {
            Some(origin::Anchor::Native { version, .. }) => {
                native_open(&self.hit.path, tabs) && version.check(&self.hit.path).is_ok()
            }
            Some(origin::Anchor::Sqlite(bookmark)) => bookmark.available(tabs),
            Some(origin::Anchor::Parquet(bookmark)) => bookmark.available(tabs),
            #[cfg(unix)]
            Some(origin::Anchor::Delimited(bookmark)) => bookmark.available(tabs, self.hit.tab),
            #[cfg(unix)]
            Some(origin::Anchor::Xlsx(bookmark)) => bookmark.contact_available(tabs),
            Some(origin::Anchor::Loaded(_)) => loaded_source(&self.hit, tabs).is_some(),
            Some(origin::Anchor::NestedNative { .. } | origin::Anchor::Jsonl(_)) | None => false,
        }
    }
}

fn eligible(hit: &Hit, input: &str) -> bool {
    hit.role == Role::Email
        && hit.distance == 0
        && !hit.alias_match
        && match &hit.origin {
            Some(origin::Anchor::Loaded(_)) => hit.tab.is_some() && hit.scan_row.is_some(),
            Some(origin::Anchor::Native { rowid, .. }) => hit.tab.is_none() && *rowid >= 0,
            Some(origin::Anchor::Sqlite(_) | origin::Anchor::Parquet(_)) => hit.tab.is_none(),
            #[cfg(unix)]
            Some(origin::Anchor::Delimited(_)) => hit.tab.is_some(),
            #[cfg(unix)]
            Some(origin::Anchor::Xlsx(bookmark)) => hit.tab.is_none() && bookmark.literal(),
            Some(origin::Anchor::NestedNative { .. } | origin::Anchor::Jsonl(_)) | None => false,
        }
        && address_matches(&hit.value, input)
}

fn same_record(a: &Hit, b: &Hit) -> bool {
    if a.tab != b.tab || a.path != b.path || a.table != b.table {
        return false;
    }
    match (&a.origin, &b.origin) {
        (
            Some(origin::Anchor::Native {
                rowid: a, version, ..
            }),
            Some(origin::Anchor::Native {
                rowid: b,
                version: other,
                ..
            }),
        ) => a == b && version == other,
        (Some(origin::Anchor::Sqlite(a)), Some(origin::Anchor::Sqlite(b))) => a.same_record(b),
        (Some(origin::Anchor::Parquet(a)), Some(origin::Anchor::Parquet(b))) => a.same_record(b),
        #[cfg(unix)]
        (Some(origin::Anchor::Delimited(a)), Some(origin::Anchor::Delimited(b))) => {
            a.same_record(b)
        }
        #[cfg(unix)]
        (Some(origin::Anchor::Xlsx(a)), Some(origin::Anchor::Xlsx(b))) => a.same_record(b),
        (Some(origin::Anchor::Loaded(anchor)), Some(origin::Anchor::Loaded(other))) => {
            a.tab.is_some() && a.scan_row.is_some() && a.scan_row == b.scan_row && anchor == other
        }
        _ => false,
    }
}

fn allowed_address(address: &str) -> bool {
    let Some((local, host)) = address.split_once('@') else {
        return false;
    };
    address.len() <= 254
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        && host.split('.').all(|label| label.len() <= 63)
        && id_checks::email_ok(address)
}

fn address_matches(found: &str, requested: &str) -> bool {
    if !allowed_address(found) || !allowed_address(requested) {
        return false;
    }
    match (found.split_once('@'), requested.split_once('@')) {
        (Some((a, host_a)), Some((b, host_b))) => a == b && host_a.eq_ignore_ascii_case(host_b),
        _ => false,
    }
}

fn mailto(address: &str) -> Option<String> {
    if !allowed_address(address) {
        return None;
    }
    let mut uri = String::from("mailto:");
    for byte in address.bytes() {
        if byte.is_ascii_alphanumeric() || b".-_@".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            const HEX: &[u8] = b"0123456789ABCDEF";
            uri.push('%');
            uri.push(char::from(HEX[usize::from(byte >> 4)]));
            uri.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    Some(uri)
}

fn verify_cell(table: &DataTable, row: usize, column: usize, recipient: &str) -> bool {
    matches!(
        table.get(row, column),
        Some(CellValue::String(raw))
            if address_matches(raw.trim_matches(loaded::email_space), recipient)
    )
}

fn native_open(path: &Path, tabs: &[TabState]) -> bool {
    tabs.iter().any(|tab| {
        tab.protected_origin.is_none()
            && tab
                .table
                .source_path
                .as_deref()
                .is_some_and(|source| dbmaster::data::same_file(Path::new(source), path))
    })
}

fn loaded_source<'a>(hit: &Hit, tabs: &'a [TabState]) -> Option<&'a TabState> {
    tabs.iter().find(|tab| {
        Some(tab.id.0) == hit.tab
            && tab.protected_origin.is_none()
            && Path::new(tab.table.source_path.as_deref().unwrap_or_default()) == hit.path
            && tab
                .table
                .db_meta
                .as_ref()
                .map(|meta| meta.table_name.as_str())
                .or(tab.sheet_name.as_deref())
                .is_none_or(|name| name == hit.table)
    })
}

struct Job {
    task: ServerTask<()>,
    control: Option<Arc<Control>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(control) = &self.control {
            control.stop();
        }
    }
}

enum Proof {
    CheckingNative(Job),
    CheckingLoaded(origin::LoadedJump),
    Native,
    Loaded(origin::LoadedJump),
    Stale,
    Error,
}

struct Pending {
    offer: Offer,
    proof: Proof,
    focus_cancel: bool,
    consent_visible: bool,
}

impl Pending {
    fn start(offer: Offer, tabs: &[TabState]) -> Self {
        let proof = if offer.available(tabs) {
            Self::check_origin(&offer, tabs).unwrap_or(Proof::Error)
        } else {
            Proof::Stale
        };
        Self {
            offer,
            proof,
            focus_cancel: true,
            consent_visible: false,
        }
    }

    fn check_origin(offer: &Offer, tabs: &[TabState]) -> Result<Proof> {
        let hit = &offer.hit;
        let recipient = offer.recipient.clone();
        let column = hit.column.clone();
        match &hit.origin {
            Some(origin::Anchor::Native {
                rowid,
                digest,
                version,
            }) => {
                let (path, table, rowid, digest, version) = (
                    hit.path.clone(),
                    hit.table.clone(),
                    *rowid,
                    digest.clone(),
                    version.clone(),
                );
                let task = spawn_local_fallible(move || {
                    let (_handle, rows, row, col) =
                        origin::open_native(path, table, column, rowid, digest, version)?;
                    ensure!(
                        verify_cell(&rows, row, col, &recipient),
                        "Recipient changed"
                    );
                    Ok(())
                });
                Ok(Proof::CheckingNative(Job {
                    task,
                    control: None,
                }))
            }
            Some(origin::Anchor::Sqlite(bookmark)) => {
                let bookmark = bookmark.clone();
                let control = Arc::new(Control::default());
                let worker = Arc::clone(&control);
                let task = spawn_local_fallible(move || {
                    let record = bookmark.read_checked(&worker, &column)?;
                    ensure!(
                        verify_cell(&record.table, 0, record.column, &recipient),
                        "Recipient changed"
                    );
                    Ok(())
                });
                Ok(Proof::CheckingNative(Job {
                    task,
                    control: Some(control),
                }))
            }
            Some(origin::Anchor::Parquet(bookmark)) => {
                let bookmark = bookmark.clone();
                let control = Arc::new(Control::default());
                let worker = Arc::clone(&control);
                let task = spawn_local_fallible(move || {
                    let record = bookmark.read_checked(&worker, &column)?;
                    ensure!(
                        verify_cell(&record.table, 0, record.column, &recipient),
                        "Recipient changed"
                    );
                    Ok(())
                });
                Ok(Proof::CheckingNative(Job {
                    task,
                    control: Some(control),
                }))
            }
            #[cfg(unix)]
            Some(origin::Anchor::Delimited(bookmark)) => {
                let bookmark = bookmark.clone();
                let control = Arc::new(Control::default());
                let worker = Arc::clone(&control);
                let task = spawn_local_fallible(move || {
                    let record = bookmark.read_checked(&worker, &column)?;
                    ensure!(
                        verify_cell(&record.table, 0, record.column, &recipient),
                        "Recipient changed"
                    );
                    Ok(())
                });
                Ok(Proof::CheckingNative(Job {
                    task,
                    control: Some(control),
                }))
            }
            #[cfg(unix)]
            Some(origin::Anchor::Xlsx(bookmark)) => {
                let bookmark = bookmark.clone();
                let sheet = hit.table.clone();
                let control = Arc::new(Control::default());
                let worker = Arc::clone(&control);
                let task = spawn_local_fallible(move || {
                    let record = bookmark.read_checked(&worker, &sheet, &column)?;
                    ensure!(
                        !record.cached_formula
                            && verify_cell(&record.table, 0, record.column, &recipient),
                        "Recipient changed"
                    );
                    Ok(())
                });
                Ok(Proof::CheckingNative(Job {
                    task,
                    control: Some(control),
                }))
            }
            Some(origin::Anchor::Loaded(anchor)) => {
                let tab =
                    loaded_source(hit, tabs).ok_or_else(|| anyhow::anyhow!("Source changed"))?;
                Ok(Proof::CheckingLoaded(origin::LoadedJump::new(
                    tab,
                    column,
                    anchor.clone(),
                    hit.value.clone(),
                    true,
                )))
            }
            Some(origin::Anchor::NestedNative { .. } | origin::Anchor::Jsonl(_)) | None => Ok(Proof::Error),
        }
    }

    fn advance(&mut self, current: Option<&Offer>, tabs: &[TabState], ctx: &egui::Context) {
        if !current.is_some_and(|offer| self.offer.same_offer(offer)) {
            self.proof = Proof::Stale;
            return;
        }
        match &mut self.proof {
            Proof::CheckingNative(job) => match job.task.poll_result() {
                Some(Ok(())) if self.offer.available(tabs) => self.proof = Proof::Native,
                Some(Ok(())) => self.proof = Proof::Stale,
                Some(Err(_)) => self.proof = Proof::Error,
                None => ctx.request_repaint_after(Duration::from_millis(32)),
            },
            Proof::CheckingLoaded(jump) => match jump.step(tabs) {
                Ok(Some((tab, row, col)))
                    if verify_cell(&tabs[tab].table, row, col, &self.offer.recipient) =>
                {
                    let Proof::CheckingLoaded(jump) =
                        std::mem::replace(&mut self.proof, Proof::Error)
                    else {
                        return;
                    };
                    self.proof = Proof::Loaded(jump);
                }
                Ok(None) => ctx.request_repaint(),
                Ok(Some(_)) | Err(_) => self.proof = Proof::Stale,
            },
            _ => {}
        }
    }

    fn ready(&self) -> bool {
        matches!(self.proof, Proof::Native | Proof::Loaded(_))
    }

    fn confirmed_uri(&mut self, current: Option<&Offer>, tabs: &[TabState]) -> Option<String> {
        if !self.consent_visible
            || !current.is_some_and(|offer| self.offer.same_offer(offer))
            || !self.offer.available(tabs)
        {
            return None;
        }
        match &mut self.proof {
            Proof::Native => {}
            Proof::Loaded(jump) => {
                let (tab, row, col) = jump.step(tabs).ok()??;
                if !verify_cell(&tabs.get(tab)?.table, row, col, &self.offer.recipient) {
                    return None;
                }
            }
            _ => return None,
        }
        mailto(&self.offer.recipient)
    }
}

#[derive(Default)]
pub(super) struct Panel(Option<Pending>);

impl Panel {
    pub(super) fn clear(&mut self) {
        self.0 = None;
    }

    pub(super) fn begin(&mut self, offer: Offer, tabs: &[TabState]) {
        self.clear();
        self.0 = Some(Pending::start(offer, tabs));
    }

    pub(super) fn render(
        &mut self,
        ctx: &egui::Context,
        current: Option<&Offer>,
        tabs: &[TabState],
    ) -> Option<String> {
        let pending = self.0.as_mut()?;
        pending.advance(current, tabs, ctx);
        let ready = pending.ready();
        let response = egui::Modal::new(egui::Id::new("lead_contact_consent")).show(ctx, |ui| {
            ui.set_max_width((ctx.viewport_rect().width() - 54.).clamp(210., 520.));
            ui.heading(t("lead_contact.title"));
            ui.label(&pending.offer.recipient);
            ui.small(pending.offer.source_label());
            ui.label(match pending.proof {
                Proof::Native | Proof::Loaded(_) => t("lead_contact.consent"),
                Proof::CheckingNative(_) | Proof::CheckingLoaded(_) => t("lead_contact.checking"),
                Proof::Stale => t("lead_contact.stale"),
                Proof::Error => t("lead_contact.error"),
            });
            dbmaster::ui::control_row::control_row(ui, |ui| {
                let cancel = ui
                    .button(t("common.cancel"))
                    .on_hover_text(t("multi_search.close_hint"));
                if std::mem::take(&mut pending.focus_cancel) {
                    cancel.request_focus();
                }
                let open = ui
                    .add_enabled(
                        ready && pending.consent_visible,
                        egui::Button::new(t("lead_contact.open")),
                    )
                    .on_hover_text(t("lead_contact.open_hint"))
                    .on_disabled_hover_text(t("lead_contact.checking"));
                (cancel.clicked(), open.clicked())
            })
        });
        if response.inner.0 || response.should_close() {
            self.clear();
            return None;
        }
        if response.inner.1 {
            if let Some(uri) = pending.confirmed_uri(current, tabs) {
                self.clear();
                return Some(uri);
            }
            pending.proof = Proof::Stale;
            pending.consent_visible = false;
            ctx.request_repaint();
        } else if ready && !pending.consent_visible {
            // The first ready frame only presents the consent. An Enter key
            // that opened the dialog cannot also activate the external action.
            pending.consent_visible = true;
            ctx.request_repaint();
        }
        None
    }
}

#[cfg(test)]
#[path = "contact_tests.rs"]
mod tests;
