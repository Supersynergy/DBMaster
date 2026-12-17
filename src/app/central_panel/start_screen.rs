use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_line, control_row};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecentStatus {
    Ready(u64),
    Missing,
    Unavailable,
}

fn recent_status(path: &Path) -> RecentStatus {
    match path.metadata() {
        Ok(info) if info.is_file() => RecentStatus::Ready(info.len()),
        Ok(_) => RecentStatus::Unavailable,
        Err(err) if err.kind() == ErrorKind::NotFound && is_missing(path) => RecentStatus::Missing,
        Err(_) => RecentStatus::Unavailable,
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum RecentMatch {
    Filename,
    Direct,
    Similar,
}

struct RecentQuery {
    literal: String,
    folded: String,
}

impl RecentQuery {
    fn new(raw: &str) -> Self {
        Self {
            literal: raw.trim().to_lowercase(),
            folded: dbmaster::data::country_match::normalise(raw),
        }
    }

    fn rank(&self, path: &str) -> Option<RecentMatch> {
        if self.literal.is_empty() {
            return Some(RecentMatch::Direct);
        }
        let file_name = filename(Path::new(path));
        let literal_name = file_name.to_lowercase();
        let fold = dbmaster::data::country_match::normalise;
        let folded_name = fold(&file_name);
        let all_in =
            |query: &str, value: &str| query.split_whitespace().all(|word| value.contains(word));
        if all_in(&self.literal, &literal_name)
            || (!self.folded.is_empty() && all_in(&self.folded, &folded_name))
        {
            return Some(RecentMatch::Filename);
        }
        let literal_path = path.to_lowercase();
        if self
            .literal
            .split_whitespace()
            .all(|word| literal_path.contains(word))
        {
            return Some(RecentMatch::Direct);
        }
        if self.folded.is_empty() {
            return None;
        }
        let folded_path = fold(path);
        let mut missing = self
            .folded
            .split_whitespace()
            .filter(|term| !folded_path.contains(term))
            .peekable();
        if missing.peek().is_none() {
            return Some(RecentMatch::Direct);
        }
        // Literal searches still cover the whole path. For a typo, avoid
        // making distant machine/system directory names approximate matches.
        let nearby: Vec<Vec<char>> = Path::new(path)
            .ancestors()
            .take(4)
            .filter_map(Path::file_name)
            .flat_map(|part| {
                fold(&part.to_string_lossy())
                    .split_whitespace()
                    .map(|word| word.chars().take(50).collect::<Vec<_>>())
                    .filter(|chars| (3..=49).contains(&chars.len()))
                    .collect::<Vec<_>>()
            })
            .collect();
        missing
            .all(|term| {
                let term: Vec<_> = term.chars().take(49).collect();
                (4..=48).contains(&term.len())
                    && term.iter().any(|ch| ch.is_alphabetic())
                    && nearby.iter().any(|word| one_edit_apart(&term, word))
            })
            .then_some(RecentMatch::Similar)
    }
}

/// One substitution, insertion, deletion or adjacent transposition.
/// Walk the first discrepancy and compare the remaining suffixes.
fn one_edit_apart(a: &[char], b: &[char]) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let i = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a[i..] == b[i + 1..],
        std::cmp::Ordering::Greater => a[i + 1..] == b[i..],
        std::cmp::Ordering::Equal if i < a.len() => {
            a[i + 1..] == b[i + 1..]
                || (i + 1 < a.len()
                    && a[i] == b[i + 1]
                    && a[i + 1] == b[i]
                    && a[i + 2..] == b[i + 2..])
        }
        std::cmp::Ordering::Equal => false,
    }
}

fn is_missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn remove_missing(paths: &mut Vec<String>) -> bool {
    let count = paths.len();
    // Recheck, rather than deleting history based on a stale screen. Never
    // remove offline-but-present links or paths with permission errors.
    paths.retain(|path| !is_missing(Path::new(path)));
    count != paths.len()
}

#[derive(Clone)]
struct RecentSnapshot {
    paths: Vec<String>,
    statuses: Vec<RecentStatus>,
    checked: Instant,
}

impl RecentSnapshot {
    fn get(ui: &egui::Ui, paths: &[String]) -> Self {
        let key = ui.id().with("recent_status");
        if let Some(snapshot) = ui.data(|d| d.get_temp::<Self>(key))
            && snapshot.checked.elapsed() < Duration::from_secs(5)
            && snapshot.paths == paths
        {
            return snapshot;
        }
        let snapshot = Self {
            paths: paths.to_vec(),
            statuses: paths.iter().map(|p| recent_status(Path::new(p))).collect(),
            checked: Instant::now(),
        };
        ui.data_mut(|d| d.insert_temp(key, snapshot.clone()));
        snapshot
    }
}

#[derive(Default)]
struct StartActions {
    open: bool,
    new_table: bool,
    lead_lookup: bool,
    browse: bool,
    browse_external: bool,
    recent: Option<PathBuf>,
    reveal: Option<PathBuf>,
    copy: Option<PathBuf>,
    remove_missing: bool,
}

impl OctaApp {
    pub(super) fn render_start_screen(&mut self, ui: &mut egui::Ui) {
        let mut actions = StartActions::default();
        let lead_unavailable = self.lead_search_unavailable();
        egui::ScrollArea::vertical()
            .id_salt("dbmaster_start")
            .show(ui, |ui| {
                let width = (ui.available_width() - 24.0).clamp(0.0, 720.0);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.add_space(20.0);
                            let visuals = ui.visuals();
                            egui::Frame::new()
                                .fill(visuals.faint_bg_color)
                                .stroke(visuals.widgets.noninteractive.bg_stroke)
                                .corner_radius(10)
                                .inner_margin(18)
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    control_line(ui, |ui| {
                                        if let Some(tex) = &self.welcome_logo_texture {
                                            ui.image((tex.id(), egui::vec2(44.0, 44.0)));
                                        }
                                        ui.vertical(|ui| {
                                            ui.label(
                                                egui::RichText::new("DBMaster").strong().size(25.0),
                                            );
                                            ui.weak("CSV / Excel / SQLite / DuckDB / Parquet");
                                        });
                                    });
                                    ui.add_space(10.0);
                                    control_row(ui, |ui| {
                                        actions.open = ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(t("start.file")).strong(),
                                                )
                                                .selected(true),
                                            )
                                            .on_hover_text(t("file_menu.open_hint"))
                                            .clicked();
                                        actions.new_table = ui
                                            .add(egui::Button::new(t("file_menu.new_table")).wrap())
                                            .on_hover_text(t("file_menu.new_table_hint"))
                                            .clicked();
                                        actions.lead_lookup = ui
                                            .add_enabled(
                                                lead_unavailable.is_none(),
                                                egui::Button::new(t("start.lead_lookup")).wrap(),
                                            )
                                            .on_hover_text(t("start.lead_lookup_hint"))
                                            .on_disabled_hover_text(
                                                lead_unavailable.as_deref().unwrap_or_default(),
                                            )
                                            .clicked();
                                    });
                                    ui.add_space(4.0);
                                    ui.separator();
                                    control_row(ui, |ui| {
                                        actions.browse = ui
                                            .add(
                                                egui::Button::new(t("start.browse"))
                                                    .frame_when_inactive(false)
                                                    .wrap(),
                                            )
                                            .on_hover_text(t("file_menu.open_directory_hint"))
                                            .clicked();
                                        actions.browse_external = ui
                                            .add(
                                                egui::Button::new(t("start.open_folder_external"))
                                                    .frame_when_inactive(false)
                                                    .wrap(),
                                            )
                                            .on_hover_text(t("start.open_folder_external_hint"))
                                            .clicked();
                                    });
                                });

                            ui.add_space(16.0);
                            render_recent(ui, &self.recent_files, &mut actions);
                            ui.add_space(16.0);
                            ui.separator();
                            ui.weak(format!("DBMaster {}", crate::product::version_label()));
                            ui.add_space(12.0);
                        },
                    );
                });
            });
        if actions.open {
            self.open_file();
        }
        if actions.lead_lookup {
            self.open_lead_search(ui.ctx());
        }
        if actions.browse
            && let Some(path) = rfd::FileDialog::new().pick_folder()
        {
            self.directory_tree = Some(dbmaster::ui::directory_tree::DirectoryTreeState::new(path));
        }
        if actions.browse_external {
            self.choose_folder_in_file_manager(ui.ctx());
        }
        if actions.new_table {
            self.new_table_dialog = Some(crate::app::state::NewTableState::default());
        }
        if let Some(path) = actions.recent {
            self.enqueue_open_files(vec![path]);
        }
        if let Some(path) = actions.reveal
            && let Err(error) = dbmaster::platform::reveal_in_file_manager(&path)
        {
            self.status_message = Some((
                t("msg.open_failed")
                    .replace("{file}", &path.display().to_string())
                    .replace("{error}", &error.to_string()),
                Instant::now(),
            ));
        }
        if let Some(path) = actions.copy {
            ui.ctx().copy_text(path.to_string_lossy().into_owned());
        }
        if actions.remove_missing && remove_missing(&mut self.recent_files) {
            self.save_recent_files();
        }
    }
}

fn render_recent(ui: &mut egui::Ui, paths: &[String], actions: &mut StartActions) {
    ui.heading(t("menu.recent_files"));
    ui.add_space(4.0);
    if paths.is_empty() {
        ui.weak(t("start.empty"));
        return;
    }
    let snapshot = RecentSnapshot::get(ui, paths);
    let query_id = ui.id().with("recent_filter");
    let mut query = ui.data(|d| d.get_temp::<String>(query_id).unwrap_or_default());
    let filter = t("start.filter");
    if !query.is_empty()
        && ui.memory(|m| m.has_focus(query_id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        query.clear();
    }
    dbmaster::ui::control_row::control_text_edit(
        ui,
        ui.available_width().min(340.0),
        egui::TextEdit::singleline(&mut query)
            .id(query_id)
            .event_filter(egui::EventFilter {
                escape: true,
                ..Default::default()
            })
            .hint_text(&filter),
    )
    .on_hover_text(t("start.filter_hint"));
    ui.add_space(8.0);
    ui.data_mut(|d| d.insert_temp(query_id, query.clone()));
    let query = RecentQuery::new(&query);

    let mut unavailable = Vec::new();
    let mut ready = 0;
    let mut matches: Vec<_> = snapshot
        .paths
        .iter()
        .zip(snapshot.statuses)
        .filter_map(|(path, status)| Some((query.rank(path)?, path, status)))
        .collect();
    matches.sort_by_key(|(rank, _, _)| *rank);
    for (_, path, status) in matches {
        match status {
            RecentStatus::Ready(size) => {
                render_recent_file(ui, Path::new(path), size, actions);
                ready += 1;
            }
            _ => unavailable.push((path, status)),
        }
    }
    if ready == 0 && unavailable.is_empty() {
        ui.weak(t("start.no_matches"));
    }
    if !unavailable.is_empty() {
        ui.add_space(6.0);
        let status = t("start.unavailable").replace("{count}", &unavailable.len().to_string());
        let header = egui::CollapsingHeader::new(status)
            .id_salt("unavailable_recent")
            .show(ui, |ui| {
                for (path, _) in &unavailable {
                    let file = Path::new(path);
                    ui.add(egui::Label::new(filename(file)).truncate())
                        .on_hover_text(*path);
                }
                if query.literal.is_empty()
                    && unavailable.iter().any(|(_, s)| *s == RecentStatus::Missing)
                {
                    actions.remove_missing = ui
                        .button(t("start.remove_missing"))
                        .on_hover_text(t("start.remove_missing_hint"))
                        .clicked();
                }
            });
        header
            .header_response
            .on_hover_text(t("start.unavailable_hint"));
    }
}

fn filename(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

fn render_recent_file(ui: &mut egui::Ui, path: &Path, size: u64, actions: &mut StartActions) {
    let name = filename(path);
    let reveal = t("context_menu.reveal_file");
    ui.push_id(path, |ui| {
        let width = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let padding = ui.spacing().button_padding.x * 2.0;
        let font = egui::TextStyle::Button.resolve(ui.style());
        let reveal_width = ui
            .painter()
            .layout_no_wrap(reveal.clone(), font, ui.visuals().text_color())
            .size()
            .x
            .ceil()
            + padding
            + 2.0;
        let inline = width >= (reveal_width + gap + 210.0);
        let file_width = if inline {
            width - reveal_width - gap
        } else {
            width
        };

        let details = |ui: &mut egui::Ui| {
            let folder = path.parent().and_then(Path::file_name).unwrap_or_default();
            let size = dbmaster::ui::status_bar::human_size(size);
            let details = if folder.is_empty() {
                size
            } else {
                format!("{}  /  {size}", folder.to_string_lossy())
            };
            ui.add(egui::Label::new(egui::RichText::new(details).small().weak()).truncate())
                .on_hover_text(path.display().to_string());
        };
        let open = |ui: &mut egui::Ui, actions: &mut StartActions| {
            let response = ui
                .allocate_ui_with_layout(
                    egui::vec2(file_width, 0.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Button::new(
                                egui::RichText::new(&*name)
                                    .strong()
                                    .color(ui.visuals().hyperlink_color),
                            )
                            .min_size(egui::vec2(file_width, 28.0))
                            .frame_when_inactive(false)
                            .truncate(),
                        )
                    },
                )
                .inner
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!(
                    "{}\n{}",
                    t("context_menu.open_file_in_tab_hint"),
                    path.display()
                ));
            if response.clicked() {
                actions.recent = Some(path.to_path_buf());
            }
            response.context_menu(|ui| {
                if ui
                    .button(t("context_menu.copy_file_path"))
                    .on_hover_text(t("context_menu.copy_file_path_hint"))
                    .clicked()
                {
                    actions.copy = Some(path.to_path_buf());
                    ui.close();
                }
            });
        };
        let show = |ui: &mut egui::Ui, actions: &mut StartActions| {
            if ui
                .add(egui::Button::new(&reveal).frame_when_inactive(false).wrap())
                .on_hover_text(t("context_menu.reveal_file_hint"))
                .clicked()
            {
                actions.reveal = Some(path.to_path_buf());
            }
        };
        if inline {
            control_line(ui, |ui| {
                open(ui, actions);
                show(ui, actions);
            });
            details(ui);
        } else {
            open(ui, actions);
            details(ui);
            show(ui, actions);
        }
        ui.add_space(2.0);
        ui.separator();
        ui.add_space(4.0);
    });
}

#[cfg(test)]
#[path = "start_screen_tests.rs"]
mod tests;
