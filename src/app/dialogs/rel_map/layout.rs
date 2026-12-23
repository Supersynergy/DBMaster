//! Geometry: node sizes, edge anchors, seed positions, the laid-out map
//! and its PDF / PNG / SVG / HTML export.
//!
//! Split out of `app/dialogs/rel_map.rs` (1,434 lines). Code moved unchanged.

use super::*;
use super::{display_edges::DisplayEdge, draw::display_tooltip};

/// Per-diagram layout. The catalogue map and a confirmed trail never share
/// node positions, selected edges, expanded columns, or saved drag offsets.
#[derive(Default)]
pub(super) struct Canvas {
    pub(super) positions: Vec<Pos2>,
    pub(super) chip_offsets: Vec<Vec2>,
    pub(super) expanded: HashSet<usize>,
    pub(super) inspected_edge: Option<usize>,
}

impl Canvas {
    pub(super) fn for_map(map: &RelMap, named: bool) -> Self {
        Self {
            positions: seed_positions(map.nodes.len(), named),
            chip_offsets: vec![Vec2::ZERO; map.edges.len()],
            ..Self::default()
        }
    }
}

/// How many columns a box lists: all of them once the user has clicked its
/// `+N` row open, otherwise the first `MAX_LISTED_COLS`.
pub(super) fn listed_cols(cols: usize, expanded: bool) -> usize {
    if expanded {
        cols
    } else {
        cols.min(MAX_LISTED_COLS)
    }
}

/// Usable width for a box's title: the box minus 8px padding on each side.
pub(super) const TITLE_W: f32 = NODE_W - 16.0;

/// Size of a box's title text, on screen and in the export alike.
pub(super) const TITLE_FONT: f32 = 13.0;

/// Cut `text` to fit `max_w`, ending in `...` (ASCII: the bundled font has no
/// ellipsis glyph). `width_of` measures, so the drawing and the export each use
/// the font they really render with. The full name stays in the box's hover.
pub(super) fn elide_to_width(text: &str, max_w: f32, width_of: impl Fn(&str) -> f32) -> String {
    if width_of(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len())
        .rev()
        .map(|n| chars[..n].iter().collect::<String>() + "...")
        .find(|cand| width_of(cand) <= max_w)
        .unwrap_or_else(|| "...".to_string())
}

/// Width of `text` at the title size, as egui lays it out.
pub(super) fn title_width(ctx: &egui::Context, text: &str) -> f32 {
    ctx.fonts_mut(|f| {
        f.layout_no_wrap(
            text.to_string(),
            FontId::proportional(TITLE_FONT),
            egui::Color32::WHITE,
        )
        .size()
        .x
    })
}

/// Height of a node box, given how many columns it lists.
pub(super) fn node_height(cols: usize, listed: usize) -> f32 {
    // One extra row for the "+N more" line when the list was cut short.
    let extra = if listed < cols { 1.0 } else { 0.0 };
    HEADER_H + (listed as f32 + extra) * ROW_H + 6.0
}

/// Where a column's line should attach, on the given side of a node.
///
/// A column past the end of the list attaches to the last visible row, which
/// is why `listed` has to be passed rather than assumed: expanding a box
/// moves the line to the column it actually names.
pub(super) fn anchor(top_left: Pos2, col: usize, right_side: bool, listed: usize) -> Pos2 {
    let row = col.min(listed.saturating_sub(1));
    let y = top_left.y + HEADER_H + row as f32 * ROW_H + ROW_H / 2.0;
    let x = if right_side {
        top_left.x + NODE_W
    } else {
        top_left.x
    };
    Pos2::new(x, y)
}

/// Both ends of one edge and its chip, in map space (no scroll offset).
///
/// The drawing adds the painter's origin to these and the export does not,
/// which is the only difference between what is on screen and what is
/// written to a file. Sharing the arithmetic is what stops the two drifting.
pub(super) fn edge_geometry(
    st: &Canvas,
    map: &RelMap,
    ei: usize,
) -> Option<(Pos2, Pos2, Pos2, bool)> {
    let e = map.edges.get(ei)?;
    let lp = st.positions.get(e.left_table).copied()?;
    let rp = st.positions.get(e.right_table).copied()?;
    let ln = map.nodes.get(e.left_table)?;
    let rn = map.nodes.get(e.right_table)?;
    // Attach to whichever sides face each other, so the line does not cross
    // back over its own box.
    let self_key = e.left_table == e.right_table;
    let left_first = lp.x <= rp.x;
    let a = anchor(
        lp,
        e.left_col,
        left_first,
        listed_cols(ln.columns.len(), st.expanded.contains(&e.left_table)),
    );
    let b = anchor(
        rp,
        e.right_col,
        self_key || !left_first,
        listed_cols(rn.columns.len(), st.expanded.contains(&e.right_table)),
    );
    let straight_mid = Pos2::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
    let mut bend = st.chip_offsets.get(ei).copied().unwrap_or_default();
    if self_key && bend == Vec2::ZERO {
        // Both ports are on the same side so the label is not buried inside
        // the table box. An extra vertical bend keeps a same-column loop visible.
        bend = Vec2::new(95.0, if a == b { 24.0 } else { 0.0 });
    }
    Some((a, b, straight_mid + bend, bend != Vec2::ZERO))
}

/// The on-screen and exported chip use the same widths; see the export
/// renderer's chip_width. Scores and short FK tags keep their compact size.
fn chip_width(label: &str) -> f32 {
    if label.is_ascii() && label.len() <= 6 {
        46.0
    } else {
        132.0
    }
}

pub(super) const CHIP_H: f32 = 18.0;

pub(super) struct PlacedEdge<'a> {
    pub(super) edge: &'a DisplayEdge,
    pub(super) a: Pos2,
    pub(super) b: Pos2,
    pub(super) mid: Pos2,
    pub(super) bent: bool,
    pub(super) label: String,
    pub(super) width: f32,
}

pub(super) fn place_edges<'a>(
    ctx: &egui::Context,
    st: &Canvas,
    map: &RelMap,
    edges: &'a [DisplayEdge],
) -> Vec<PlacedEdge<'a>> {
    let mut placed: Vec<PlacedEdge<'_>> = Vec::with_capacity(edges.len());
    let mut occupied = std::collections::BTreeMap::<i32, Vec<usize>>::new();
    let spacing = CHIP_H + 4.0;
    let lane = |y: f32| (y / spacing).floor() as i32;
    for edge in edges {
        let Some((a, b, mut mid, mut bent)) = edge_geometry(st, map, edge.index) else {
            continue;
        };
        let e = &map.edges[edge.index];
        let label = if let Some(confirmed) = &edge.confirmed {
            match confirmed.profile {
                trail_eval::Profile::Measured { kind, .. } => {
                    format!("{}. {}", confirmed.step, draw::cardinality(kind))
                }
                _ => format!("#{}", confirmed.step),
            }
        } else if edge.compound() {
            let text = format!(
                "{}x {}",
                edge.parts.len(),
                e.constraint.as_deref().unwrap_or("-")
            );
            elide_to_width(&text, 124.0, |v| {
                ctx.fonts_mut(|f| {
                    f.layout_no_wrap(
                        v.to_owned(),
                        FontId::proportional(11.0),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
                })
            })
        } else if edge.incomplete {
            format!("{}?", t("relmap.chip_declared"))
        } else if e.scored {
            format!("{:.2}", e.score)
        } else {
            t("relmap.chip_declared")
        };
        let width = chip_width(&label);
        let automatic = st
            .chip_offsets
            .get(edge.index)
            .is_none_or(|v| *v == Vec2::ZERO);
        if automatic {
            // Different table pairs can cross at the same point. Look at
            // all nearby chip bounds, not only siblings on the same pair.
            // One y stripe and its neighbours cover the exclusion distance.
            loop {
                let row = lane(mid.y);
                let next = occupied
                    .range(row.saturating_sub(1)..=row.saturating_add(1))
                    .flat_map(|(_, indices)| indices)
                    .filter_map(|&i| {
                        let old = &placed[i];
                        ((mid.x - old.mid.x).abs() < (width + old.width) / 2.0 + 4.0
                            && (mid.y - old.mid.y).abs() < spacing)
                            .then_some(old.mid.y + spacing)
                    })
                    .reduce(f32::max);
                let Some(bottom) = next.filter(|y| *y > mid.y) else {
                    break;
                };
                mid.y = bottom;
                bent = true;
            }
        }
        occupied.entry(lane(mid.y)).or_default().push(placed.len());
        placed.push(PlacedEdge {
            edge,
            a,
            b,
            mid,
            bent,
            label,
            width,
        });
    }
    placed
}

/// Parse a typed threshold. Accepts a comma decimal mark, because half of
/// the locales Octa ships write `0,35`, and clamps rather than rejecting a
/// value outside 0..1 - a threshold above 1 is reachable by holding a key
/// down and means "show nothing", which is not worth an error message.
pub(super) fn parse_score(text: &str) -> Option<f64> {
    let t = text.trim().replace(',', ".");
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().map(|v| v.clamp(0.0, 1.0))
}

/// Seed a grid so the first render is readable before anyone drags anything.
pub(super) fn seed_positions(count: usize, named: bool) -> Vec<Pos2> {
    let per_row = (count as f32).sqrt().ceil().max(1.0) as usize;
    (0..count)
        .map(|i| {
            Pos2::new(
                20.0 + (i % per_row) as f32 * if named { GRID_X + 64.0 } else { GRID_X },
                20.0 + (i / per_row) as f32 * GRID_Y,
            )
        })
        .collect()
}

/// Snapshot the map exactly as it stands, ready to be written to a file.
///
/// Uses the same `edge_geometry`, `node_height` and `listed_cols` the drawing
/// does, minus the painter's origin, so what lands in the PDF is what was on
/// screen: the boxes where they were dragged, the lines where they were bent,
/// the column lists as far as they were opened.
pub(super) fn build_layout(
    st: &RelMapState,
    map: &RelMap,
    visuals: &egui::Visuals,
    ctx: &egui::Context,
) -> MapLayout {
    let display = display_edges::edges(map, &st.db_fks);
    build_visual_layout(&st.canvas, map, &display, visuals, ctx)
}

pub(super) fn build_visual_layout(
    st: &Canvas,
    map: &RelMap,
    display: &[DisplayEdge],
    visuals: &egui::Visuals,
    ctx: &egui::Context,
) -> MapLayout {
    let nodes = map
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let pos = st.positions.get(i).copied().unwrap_or_default();
            NodeBox {
                name: elide_to_width(&n.name, TITLE_W, |s| title_width(ctx, s)),
                columns: n.columns.clone(),
                listed: listed_cols(n.columns.len(), st.expanded.contains(&i)),
                x: pos.x,
                y: pos.y,
                rows: n.rows,
            }
        })
        .collect();

    let edges = place_edges(ctx, st, map, display)
        .into_iter()
        .map(|p| {
            let e = &map.edges[p.edge.index];
            EdgeLine {
                left_table: e.left_table,
                left_col: e.left_col,
                right_table: e.right_table,
                right_col: e.right_col,
                ax: p.a.x,
                ay: p.a.y,
                bx: p.b.x,
                by: p.b.y,
                mx: p.mid.x,
                my: p.mid.y,
                bent: p.bent,
                label: p.label,
                tooltip: display_tooltip(map, p.edge),
            }
        })
        .collect();

    MapLayout {
        title: t("relmap.title"),
        nodes,
        edges,
        colors: MapColors {
            background: visuals.panel_fill.to_array(),
            node_fill: visuals.faint_bg_color.to_array(),
            node_stroke: visuals.widgets.noninteractive.fg_stroke.color.to_array(),
            text: visuals.text_color().to_array(),
            weak_text: visuals.weak_text_color().to_array(),
            line: visuals.hyperlink_color.to_array(),
            chip_fill: visuals.extreme_bg_color.to_array(),
        },
        node_w: NODE_W,
        header_h: HEADER_H,
        row_h: ROW_H,
    }
}

/// Ask for a path and write the map to it. Returns what to tell the user.
pub(super) fn export_map(layout: &MapLayout, format: RelMapExportFormat) -> Option<(bool, String)> {
    let ext = format.extension();
    let path = rfd::FileDialog::new()
        .set_title(t("relmap.export"))
        .add_filter(format.label(), &[ext])
        .set_file_name(format!("relationship-map.{ext}"))
        .save_file()?;
    match dbmaster::data::rel_map_export::render(layout, format)
        .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()))
    {
        Ok(()) => Some((
            true,
            t("relmap.export_done").replace("{path}", &path.display().to_string()),
        )),
        Err(e) => Some((false, e)),
    }
}

/// Put a freshly built map on screen: reset the layout, straighten every line.
///
/// Shared by the scan and by the redraw that follows a table being ticked,
/// because both change how many boxes and lines there are, and both index
/// vectors have to stay parallel to them.
pub(super) fn apply_map(st: &mut RelMapState, map: RelMap) {
    let named = display_edges::edges(&map, &st.db_fks)
        .iter()
        .any(DisplayEdge::compound);
    st.canvas = Canvas::for_map(&map, named);
    st.export_result = None;
    st.map = Some(map);
}
