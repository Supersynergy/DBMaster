//! Bounded Boolean rules and per-row witnesses for the lead search.

use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use eframe::egui;
use dbmaster::ui::control_row::{control_row, control_text_edit};

use super::{MAX_QUERY_CHARS, details::Facet, label};

const MAX_DEPTH: usize = 4;
const MAX_LEAVES: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Rule {
    Match { facet: Facet, term: String },
    Group { op: Logic, rules: Vec<Rule> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Logic {
    All,
    Any,
}

impl Logic {
    fn label(self, de: bool) -> &'static str {
        match self {
            Self::All => label(de, "UND", "AND"),
            Self::Any => label(de, "ODER", "OR"),
        }
    }
}

enum Node {
    Leaf(usize),
    Group(Logic, Vec<Node>),
}

pub(super) struct Program<'a> {
    pub(super) terms: Vec<(Facet, &'a str)>,
    root: Node,
}

impl Rule {
    pub(super) fn compile(&self) -> Result<Program<'_>> {
        let mut terms = Vec::new();
        let root = self.compile_at(1, &mut terms)?;
        Ok(Program { terms, root })
    }

    fn compile_at<'a>(&'a self, depth: usize, terms: &mut Vec<(Facet, &'a str)>) -> Result<Node> {
        ensure!(
            depth <= MAX_DEPTH,
            "Rule nesting is limited to {MAX_DEPTH} levels."
        );
        Ok(match self {
            Self::Match { facet, term } => {
                ensure!(
                    terms.len() < MAX_LEAVES,
                    "A rule can use at most {MAX_LEAVES} conditions."
                );
                ensure!(
                    term.chars().count() <= MAX_QUERY_CHARS && !term.trim().is_empty(),
                    "Enter 1 to {MAX_QUERY_CHARS} characters for each rule condition."
                );
                let index = terms.len();
                terms.push((*facet, term.trim()));
                Node::Leaf(index)
            }
            Self::Group { op, rules } => {
                ensure!(
                    !rules.is_empty(),
                    "Each rule group needs at least one condition."
                );
                Node::Group(
                    *op,
                    rules
                        .iter()
                        .map(|rule| rule.compile_at(depth + 1, terms))
                        .collect::<Result<_>>()?,
                )
            }
        })
    }

    fn blank_match() -> Self {
        Self::Match {
            facet: Facet::Person,
            term: String::new(),
        }
    }

    fn blank_group() -> Self {
        Self::Group {
            op: Logic::All,
            rules: vec![Self::blank_match()],
        }
    }

    fn leaf_count(&self) -> usize {
        match self {
            Self::Match { .. } => 1,
            Self::Group { rules, .. } => rules.iter().map(Self::leaf_count).sum(),
        }
    }
}

impl Program<'_> {
    /// `alias` is an internal SQL expression naming the raw hit mask, never user input.
    /// The output retains all successful OR alternatives, but no hit from a failed AND.
    pub(super) fn mask_sql(&self, alias: &str) -> String {
        self.root.mask_sql(alias)
    }

    pub(super) fn can_match(&self, available: impl Fn(Facet) -> bool) -> bool {
        self.root.can_match(&|i| available(self.terms[i].0))
    }

    pub(super) fn reason(&self, mask: u64, de: bool) -> String {
        self.root.reason(&self.terms, mask, de).unwrap_or_default()
    }
}

impl Node {
    fn mask_sql(&self, alias: &str) -> String {
        match self {
            Self::Leaf(index) => format!("(({alias}) & {}::UBIGINT)", 1u64 << index),
            Self::Group(op, rules) => {
                let hits = rules
                    .iter()
                    .map(|rule| rule.mask_sql(alias))
                    .collect::<Vec<_>>();
                let union = hits.join(" | ");
                match op {
                    Logic::Any => format!("({union})"),
                    Logic::All => {
                        let required = hits
                            .iter()
                            .map(|hit| format!("{hit} <> 0"))
                            .collect::<Vec<_>>();
                        format!(
                            "(CASE WHEN {} THEN ({union}) ELSE 0::UBIGINT END)",
                            required.join(" AND ")
                        )
                    }
                }
            }
        }
    }

    fn can_match(&self, available: &impl Fn(usize) -> bool) -> bool {
        match self {
            Self::Leaf(index) => available(*index),
            Self::Group(Logic::All, rules) => rules.iter().all(|node| node.can_match(available)),
            Self::Group(Logic::Any, rules) => rules.iter().any(|node| node.can_match(available)),
        }
    }

    fn reason(&self, terms: &[(Facet, &str)], mask: u64, de: bool) -> Option<String> {
        match self {
            Self::Leaf(index) => {
                let (facet, term) = terms[*index];
                (mask & (1u64 << index) != 0).then(|| format!("{}: {term:?}", facet.label(de)))
            }
            Self::Group(op, rules) => {
                let mut reasons = Vec::new();
                for rule in rules {
                    match rule.reason(terms, mask, de) {
                        Some(reason) => reasons.push(reason),
                        None if *op == Logic::All => return None,
                        None => {}
                    }
                }
                (!reasons.is_empty())
                    .then(|| format!("({})", reasons.join(&format!(" {} ", op.label(de)))))
            }
        }
    }
}

// Editor identity is transient, not part of a persisted rule. Surviving widgets
// keep their IDs when an earlier sibling is removed, including their text caret.
#[derive(Clone, Default)]
struct Editor {
    ids: BTreeMap<Vec<usize>, u64>,
    next_id: u64,
    focus: Option<Vec<usize>>,
    enter: bool,
    leaves: usize,
}

impl Editor {
    fn id(&mut self, path: &[usize]) -> u64 {
        if let Some(&id) = self.ids.get(path) {
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.ids.insert(path.to_vec(), id);
        id
    }

    fn remove(&mut self, parent: &[usize], index: usize) {
        self.ids = std::mem::take(&mut self.ids)
            .into_iter()
            .filter_map(|(mut path, id)| {
                if path.starts_with(parent) && path.len() > parent.len() {
                    let child = &mut path[parent.len()];
                    if *child == index {
                        return None;
                    }
                    if *child > index {
                        *child -= 1;
                    }
                }
                Some((path, id))
            })
            .collect();
    }
}

pub(super) fn render(rule: &mut Option<Rule>, ui: &mut egui::Ui, de: bool) -> bool {
    let editor_id = ui.make_persistent_id("lead_rule_editor");
    let mut editor = ui.data_mut(|data| data.get_temp::<Editor>(editor_id).unwrap_or_default());
    editor.enter = false;
    control_row(ui, |ui| {
        if rule.is_none() {
            if ui
                .button(label(de, "Regel hinzufügen", "Add rule"))
                .on_hover_text(label(
                    de,
                    "Eine Regelgruppe für dieselbe Zeile anlegen",
                    "Create a rule group for the same row",
                ))
                .clicked()
            {
                *rule = Some(Rule::blank_group());
                editor.focus = Some(vec![0]);
            }
        } else if ui
            .button(label(de, "Regel entfernen", "Remove rule"))
            .on_hover_text(label(
                de,
                "Den gesamten Regelbaum entfernen",
                "Remove the entire rule tree",
            ))
            .clicked()
        {
            *rule = None;
            editor.ids.clear();
            editor.focus = None;
        }
    });
    if let Some(rule) = rule {
        editor.leaves = rule.leaf_count();
        render_node(rule, ui, de, &[], false, &mut editor);
    }
    let enter = editor.enter;
    ui.data_mut(|data| data.insert_temp(editor_id, editor));
    enter
}

fn render_node(
    rule: &mut Rule,
    ui: &mut egui::Ui,
    de: bool,
    path: &[usize],
    removable: bool,
    editor: &mut Editor,
) -> bool {
    ui.push_id(("lead_rule_node", editor.id(path)), |ui| match rule {
        Rule::Match { facet, term } => control_row(ui, |ui| {
            egui::ComboBox::from_id_salt("facet")
                .selected_text(facet.label(de))
                .show_ui(ui, |ui| {
                    for option in [Facet::Person, Facet::Company, Facet::City] {
                        ui.selectable_value(facet, option, option.label(de));
                    }
                })
                .response
                .on_hover_text(label(
                    de,
                    "Feld der Bedingung wählen",
                    "Choose the field for this condition",
                ));
            let width = ui.available_width().clamp(72.0, 170.0);
            let input = control_text_edit(
                ui,
                width,
                egui::TextEdit::singleline(term)
                    .id(ui.make_persistent_id("term"))
                    .hint_text(facet.label(de))
                    .char_limit(MAX_QUERY_CHARS),
            )
            .on_hover_text(label(
                de,
                "Suchwert eingeben; mit Enter suchen",
                "Enter a search term; press Enter to search",
            ));
            if editor.focus.as_deref() == Some(path) {
                input.request_focus();
                editor.focus = None;
            }
            editor.enter |=
                input.lost_focus() && ui.input(|events| events.key_pressed(egui::Key::Enter));
            remove_button(ui, de, removable)
        }),
        Rule::Group { op, rules } => {
            let remove = control_row(ui, |ui| {
                egui::ComboBox::from_id_salt("logic")
                    .selected_text(op.label(de))
                    .show_ui(ui, |ui| {
                        for choice in [Logic::All, Logic::Any] {
                            ui.selectable_value(op, choice, choice.label(de));
                        }
                    })
                    .response
                    .on_hover_text(label(
                        de,
                        "UND: alle Zweige; ODER: mindestens ein Zweig",
                        "AND: all branches; OR: at least one branch",
                    ));
                let has_room = editor.leaves < MAX_LEAVES;
                let leaf = ui
                    .add_enabled(
                        has_room && path.len() + 1 < MAX_DEPTH,
                        egui::Button::new(label(de, "+ Bedingung", "+ Condition")),
                    )
                    .on_hover_text(label(
                        de,
                        "Eine Bedingung in dieser Gruppe anlegen",
                        "Add a condition in this group",
                    ))
                    .on_disabled_hover_text(label(
                        de,
                        "Maximal 12 Bedingungen und 4 Ebenen",
                        "At most 12 conditions and 4 levels",
                    ))
                    .clicked();
                let group = ui
                    .add_enabled(
                        has_room && path.len() + 2 < MAX_DEPTH,
                        egui::Button::new(label(de, "+ Gruppe", "+ Group")),
                    )
                    .on_hover_text(label(de, "Eine Untergruppe anlegen", "Add a nested group"))
                    .on_disabled_hover_text(label(
                        de,
                        "Maximal 12 Bedingungen und 4 Ebenen",
                        "At most 12 conditions and 4 levels",
                    ))
                    .clicked();
                if leaf || group {
                    let mut focus = path.to_vec();
                    focus.push(rules.len());
                    if group {
                        focus.push(0);
                    }
                    editor.focus = Some(focus);
                    rules.push(if group {
                        Rule::blank_group()
                    } else {
                        Rule::blank_match()
                    });
                    editor.leaves += 1;
                }
                remove_button(ui, de, removable)
            });
            let mut remove_child = None;
            ui.indent("children", |ui| {
                let can_remove = rules.len() > 1;
                for (i, child) in rules.iter_mut().enumerate() {
                    let mut child_path = path.to_vec();
                    child_path.push(i);
                    if render_node(child, ui, de, &child_path, can_remove, editor) {
                        remove_child = Some(i);
                    }
                }
            });
            if let Some(i) = remove_child {
                editor.leaves -= rules.remove(i).leaf_count();
                editor.remove(path, i);
            }
            remove
        }
    })
    .inner
}

fn remove_button(ui: &mut egui::Ui, de: bool, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(label(de, "Entfernen", "Remove")))
        .on_hover_text(label(de, "Diesen Zweig entfernen", "Remove this branch"))
        .on_disabled_hover_text(label(
            de,
            "Eine Gruppe braucht mindestens einen Zweig",
            "A group needs at least one branch",
        ))
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_builder_preserves_focus_and_submits_with_enter() {
        let ctx = egui::Context::default();
        let mut rule = Some(Rule::blank_group());
        ctx.run_ui(Default::default(), |ui| {
            let id = ui.make_persistent_id("lead_rule_editor");
            ui.data_mut(|data| {
                data.insert_temp(
                    id,
                    Editor {
                        focus: Some(vec![0]),
                        ..Editor::default()
                    },
                );
            });
            assert!(!render(&mut rule, ui, true));
        })
        .textures_delta
        .clear();
        let focus = ctx
            .memory(|m| m.focused())
            .expect("condition did not receive focus");
        ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Text("Berlin".into())],
                ..Default::default()
            },
            |ui| assert!(!render(&mut rule, ui, true)),
        )
        .textures_delta
        .clear();
        assert_eq!(ctx.memory(|m| m.focused()), Some(focus));
        assert_eq!(
            rule.as_ref().unwrap().compile().unwrap().terms[0].1,
            "Berlin"
        );
        ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| assert!(render(&mut rule, ui, true)),
        )
        .textures_delta
        .clear();
    }

    #[test]
    fn rule_builder_rejects_empty_overlong_wide_and_deep_trees() {
        let simple = Rule::Match {
            facet: Facet::City,
            term: "Berlin".into(),
        };
        assert!(Rule::blank_match().compile().is_err());
        assert!(
            Rule::Group {
                op: Logic::Any,
                rules: vec![]
            }
            .compile()
            .is_err()
        );
        assert!(
            Rule::Group {
                op: Logic::Any,
                rules: vec![simple.clone(); MAX_LEAVES + 1]
            }
            .compile()
            .is_err()
        );
        let deep = (0..MAX_DEPTH).fold(simple, |rule, _| Rule::Group {
            op: Logic::All,
            rules: vec![rule],
        });
        assert!(deep.compile().is_err());
        assert!(
            Rule::Match {
                facet: Facet::City,
                term: "å".repeat(MAX_QUERY_CHARS + 1)
            }
            .compile()
            .is_err()
        );
    }
}
