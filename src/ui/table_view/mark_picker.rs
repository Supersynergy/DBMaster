use color::{ColorSpaceTag as Space, DynamicColor, Rgba8, Srgb};
use egui::{Color32, RichText, Ui};

type Rgb = [u8; 3];
const FORMATS: [&str; 24] = [
    "HEX",
    "RGB",
    "HSL",
    "HSV",
    "HWB",
    "CMYK",
    "Lab",
    "LCH",
    "OKLab",
    "OKLCH",
    "P3",
    "sRGB",
    "Linear",
    "Adobe RGB",
    "ProPhoto",
    "Rec.2020",
    "XYZ D50",
    "XYZ D65",
    "RGB %",
    "0xRGB",
    "Excel",
    "ARGB",
    "RGBA",
    "HSLA",
];

fn dynamic([r, g, b]: Rgb) -> DynamicColor {
    DynamicColor::from_alpha_color::<Srgb>(Rgba8 { r, g, b, a: 255 }.into())
}

fn parse(input: &str) -> Option<Rgb> {
    let input = input.trim().to_ascii_lowercase();
    if let Some(number) = input
        .strip_prefix("excel(")
        .and_then(|v| v.strip_suffix(')'))
    {
        // Excel/VBA's RGB() packs red into the least significant byte.
        let [r, g, b, high] = number.trim().parse::<u32>().ok()?.to_le_bytes();
        return (high == 0).then_some([r, g, b]);
    }
    let input = if let Some(hex) = input.strip_prefix("0x") {
        if hex.len() != 6 {
            return None;
        }
        format!("#{hex}")
    } else if let Some(hex) = input
        .strip_prefix("argb(#ff")
        .and_then(|s| s.strip_suffix(')'))
    {
        if hex.len() != 6 {
            return None;
        }
        format!("#{hex}")
    } else {
        input
    };
    let code = if matches!(input.len(), 3 | 6) && input.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{input}")
    } else if let Some((kind, body)) = input
        .split_once('(')
        .filter(|(k, _)| matches!(*k, "cmyk" | "hsv" | "hsb"))
    {
        let values = body
            .strip_suffix(')')?
            .split(',')
            .map(|part| {
                let n = part
                    .trim()
                    .strip_suffix('%')
                    .unwrap_or(part.trim())
                    .parse::<f32>()
                    .ok()?;
                n.is_finite().then_some(n)
            })
            .collect::<Option<Vec<_>>>()?;
        let percent = |n: &f32| (0.0..=100.0).contains(n);
        match (kind, values.as_slice()) {
            ("cmyk", [c, m, y, k]) if values.iter().all(percent) => {
                return Some(
                    [*c, *m, *y]
                        .map(|n| (255.0 * (1.0 - n / 100.0) * (1.0 - k / 100.0)).round() as u8),
                );
            }
            ("hsv" | "hsb", [h, s, v]) if percent(s) && percent(v) => {
                let l = v * (1.0 - s / 200.0);
                let sat = if l <= 0.0 || l >= 100.0 {
                    0.0
                } else {
                    100.0 * (v - l) / l.min(100.0 - l)
                };
                format!("hsl({h} {sat}% {l}%)")
            }
            _ => return None,
        }
    } else {
        input
    };
    let rgba = color::parse_color(&code).ok()?.to_alpha_color::<Srgb>();
    if rgba.components[3] != 1.0 || !rgba.components.iter().all(|x| x.is_finite()) {
        return None;
    }
    let Rgba8 { r, g, b, .. } = rgba.to_rgba8();
    Some([r, g, b])
}

fn encode(rgb @ [r, g, b]: Rgb, mode: &str) -> String {
    let c = dynamic(rgb);
    match mode {
        "HEX" => format!("#{r:02X}{g:02X}{b:02X}"),
        "RGB" => format!("rgb({r}, {g}, {b})"),
        "RGBA" => format!("rgba({r}, {g}, {b}, 1)"),
        "RGB %" => {
            let [r, g, b] = rgb.map(|n| n as f32 * 100.0 / 255.0);
            format!("rgb({r:.3}% {g:.3}% {b:.3}%)")
        }
        "0xRGB" => format!("0x{r:02X}{g:02X}{b:02X}"),
        "Excel" => format!("excel({})", u32::from_le_bytes([r, g, b, 0])),
        "ARGB" => format!("argb(#FF{r:02X}{g:02X}{b:02X})"),
        "CMYK" => {
            let max = r.max(g).max(b) as f32;
            let [c, m, y] = rgb.map(|n| {
                if max == 0.0 {
                    0.0
                } else {
                    100.0 * (1.0 - n as f32 / max)
                }
            });
            let k = 100.0 * (1.0 - max / 255.0);
            format!("cmyk({c:.2}, {m:.2}, {y:.2}, {k:.2})")
        }
        "HSV" => {
            let [h, s, l, _] = c.convert(Space::Hsl).components;
            let v = l + s * l.min(100.0 - l) / 100.0;
            let sat = if v == 0.0 { 0.0 } else { 200.0 * (1.0 - l / v) };
            format!("hsv({h:.2}, {sat:.2}%, {v:.2}%)")
        }
        _ => {
            let space = match mode {
                "HSL" | "HSLA" => Space::Hsl,
                "sRGB" => Space::Srgb,
                "Linear" => Space::LinearSrgb,
                "Adobe RGB" => Space::A98Rgb,
                "ProPhoto" => Space::ProphotoRgb,
                "Rec.2020" => Space::Rec2020,
                "XYZ D50" => Space::XyzD50,
                "XYZ D65" => Space::XyzD65,
                "HWB" => Space::Hwb,
                "Lab" => Space::Lab,
                "LCH" => Space::Lch,
                "OKLab" => Space::Oklab,
                "OKLCH" => Space::Oklch,
                "P3" => Space::DisplayP3,
                _ => unreachable!(),
            };
            let converted = c.convert(space);
            let [x, y, z, _] = converted.components;
            match mode {
                "HSL" => format!("hsl({x:.3} {y:.3}% {z:.3}%)"),
                "HWB" => format!("hwb({x:.3} {y:.3}% {z:.3}%)"),
                "HSLA" => format!("hsla({x:.3}, {y:.3}%, {z:.3}%, 1)"),
                "Lab" | "LCH" | "OKLab" | "OKLCH" => {
                    format!("{}({x:.6} {y:.6} {z:.6})", mode.to_ascii_lowercase())
                }
                _ => converted.to_string(),
            }
        }
    }
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let [x, y] = [a, b].map(|rgb| f64::from(dynamic(rgb).relative_luminance()) + 0.05);
    (x.max(y) / x.min(y)) as f32
}

fn automatic(fill: Rgb) -> Rgb {
    if contrast(fill, [0; 3]) >= contrast(fill, [255; 3]) {
        [0; 3]
    } else {
        [255; 3]
    }
}

#[cfg(test)]
mod codes {
    use super::*;
    #[test]
    fn all_modes_roundtrip() {
        for mode in FORMATS {
            for rgb in [
                [0; 3],
                [255; 3],
                [123; 3],
                [255, 0, 0],
                [0, 255, 255],
                [12, 34, 56],
                [240, 40, 123],
                [1, 2, 3],
            ] {
                let code = encode(rgb, mode);
                assert_eq!(parse(&code), Some(rgb), "{mode} {code}");
                assert!(contrast(rgb, automatic(rgb)) >= 4.5);
            }
        }
    }
    #[test]
    fn spreadsheet_and_wide_gamut_codes() {
        let rgb = [18, 52, 86];
        assert_eq!(parse("0x123456"), Some(rgb));
        assert_eq!(parse("excel(5649426)"), Some(rgb));
        assert_eq!(parse("excel(16777216)"), None);
        assert_eq!(parse("argb(#80123456)"), None);
        assert_eq!(parse("argb(#FF123456)"), Some(rgb));
        assert_eq!(parse("color(xyz-d65 0 0 0)"), Some([0; 3]));
        assert_eq!(parse("color(display-p3 1 0 0)"), Some([255, 0, 0]));
    }

    #[test]
    fn paste_and_validation() {
        assert_eq!(parse("abc"), Some([170, 187, 204]));
        assert_eq!(parse("rebeccapurple"), Some([102, 51, 153]));
        assert_eq!(parse("hsb(120,100,100)"), Some([0, 255, 0]));
        for bad in [
            "#zzz",
            "#ff000080",
            "transparent",
            "cmyk(1,2,3,200)",
            "hsv(20,NaN,2)",
            "rgb(1,2)",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(contrast([0; 3], [255; 3]), 21.0);
    }
}

#[path = "mark_palettes.rs"]
mod palettes;
use palettes::THEMES;

type Pair = [Rgb; 2];
const MAX_SAVED: usize = 64;

#[derive(Clone, Default)]
struct Library {
    theme: usize,
    query: String,
    saved: Vec<Pair>,
    recent: Vec<Pair>,
    error: Option<String>,
    unreadable: bool,
}

// A portable, bounded list of background/text HEX pairs, one per line.
fn decode_pairs(input: &str) -> Result<Vec<Pair>, String> {
    let mut pairs = Vec::new();
    for line in input.lines().filter(|l| !l.trim().is_empty()) {
        let mut words = line.split_whitespace();
        let Some(pair) = words
            .next()
            .and_then(parse)
            .zip(words.next().and_then(parse))
        else {
            return Err("#RRGGBB #RRGGBB".into());
        };
        if words.next().is_some() || pairs.len() >= MAX_SAVED {
            return Err("#RRGGBB #RRGGBB · max 64".into());
        }
        pairs.push(pair.into());
    }
    Ok(pairs)
}

fn encode_pairs(pairs: &[Pair]) -> String {
    pairs
        .iter()
        .map(|[a, b]| format!("{} {}\n", encode(*a, "HEX"), encode(*b, "HEX")))
        .collect()
}

impl Library {
    fn remember(&mut self, pair: Pair) {
        self.recent.retain(|p| *p != pair);
        self.recent.insert(0, pair);
        self.recent.truncate(10);
    }

    fn toggle(&mut self, pair: Pair, write: impl FnOnce(&str) -> Result<(), String>) {
        let mut next = self.saved.clone();
        if let Some(pos) = next.iter().position(|p| *p == pair) {
            next.remove(pos);
        } else if next.len() < MAX_SAVED {
            next.insert(0, pair);
        } else {
            return;
        }
        match write(&encode_pairs(&next)) {
            Ok(()) => {
                self.saved = next;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn gallery(&mut self, ui: &mut Ui, t: fn(&str) -> String) -> Option<palettes::Theme> {
        let hint = t("edit_menu.mark_hint");
        ui.horizontal(|ui| {
            ui.strong(format!(
                "{} {}",
                t("settings.default_theme"),
                if self.query.trim_start().starts_with('#') {
                    "HEX"
                } else {
                    THEMES[self.theme].0
                }
            ));
            ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .desired_width(140.0)
                    .char_limit(128)
                    .hint_text(format!("{} / #HEX", t("menu.search"))),
            )
            .on_hover_text(format!(
                "{} · {hint}\n#176B87 #64CCC5 #DAFFFB",
                t("menu.search")
            ));
            if !self.query.is_empty()
                && ui
                    .small_button("×")
                    .on_hover_text(t("edit_menu.clear"))
                    .clicked()
            {
                self.query.clear();
            }
        });
        let query = self.query.trim().to_ascii_lowercase();
        if query.starts_with('#') {
            let custom = palettes::Theme::custom(&query);
            if custom.is_none() {
                ui.colored_label(ui.visuals().error_fg_color, "1–10 × #RRGGBB");
            }
            return custom;
        }
        let matches: Vec<_> = THEMES
            .iter()
            .enumerate()
            .filter(|(_, theme)| theme.0.to_ascii_lowercase().contains(&query))
            .collect();
        if matches.is_empty() {
            ui.weak(t("search.no_matches"));
            return None;
        }
        let area = egui::ScrollArea::vertical()
            .id_salt("theme-gallery")
            .max_height(77.0)
            .auto_shrink([false, true]);
        area.show_rows(ui, 21.0, matches.len(), |ui, range| {
            for i in range {
                let (index, theme) = matches[i];
                let response = ui
                    .add_sized(
                        [ui.available_width(), 21.0],
                        egui::Button::selectable(index == self.theme, ""),
                    )
                    .on_hover_text(format!("{} · {hint}", theme.0));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, theme.0)
                });
                ui.painter().text(
                    response.rect.left_center() + egui::vec2(6.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    theme.0,
                    egui::TextStyle::Button.resolve(ui.style()),
                    ui.visuals().text_color(),
                );
                for (col, hex) in theme.1.iter().enumerate() {
                    let [_, r, g, b] = hex.to_be_bytes();
                    let center = response.rect.right_center()
                        - egui::vec2(16.0 + (9 - col) as f32 * 23.0, 0.0);
                    ui.painter().rect_filled(
                        egui::Rect::from_center_size(center, egui::vec2(22.0, 13.0)),
                        2.0,
                        Color32::from_rgb(r, g, b),
                    );
                }
                if response.clicked() {
                    self.theme = index;
                }
            }
        });
        None
    }
}

fn pair_row(ui: &mut Ui, name: &str, pairs: &[Pair], draft: &mut Draft) {
    if pairs.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        ui.small(name);
        egui::ScrollArea::horizontal()
            .id_salt(name)
            .max_height(28.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for &pair in pairs {
                    let [fill, text] = pair;
                    let title =
                        format!("{name} · {} / {}", encode(fill, "HEX"), encode(text, "HEX"));
                    let response = ui
                        .add_sized(
                            [31.0, 21.0],
                            egui::Button::new(RichText::new("Aa").color(paint(text)))
                                .fill(paint(fill)),
                        )
                        .on_hover_text(&title);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &title)
                    });
                    if response.clicked() {
                        draft.set(0, fill);
                        draft.set(1, text);
                        draft.auto = false;
                    }
                }
            });
    });
}

fn paint([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

#[derive(Clone)]
struct Draft {
    pair: [Rgb; 2],
    codes: [String; 2],
    mode: &'static str,
    auto: bool,
    wheel: [bool; 2],
}

impl Draft {
    fn set(&mut self, i: usize, rgb: Rgb) {
        self.pair[i] = rgb;
        self.codes[i] = encode(rgb, self.mode);
    }

    fn channel(
        &mut self,
        ui: &mut Ui,
        i: usize,
        label: &str,
        hint: &str,
        copy: &str,
        theme: &palettes::Theme,
    ) {
        ui.horizontal(|ui| {
            let rgb = self.pair[i];
            let toggle = egui::Button::new(
                RichText::new(if self.wheel[i] { "▦" } else { "◉" }).color(paint(automatic(rgb))),
            )
            .fill(paint(rgb));
            let response = ui
                .add_sized([34.0, 22.0], toggle)
                .on_hover_text(format!("{label} · HSV · {hint}"));
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{label} · HSV"))
            });
            if response.clicked() {
                self.wheel[i] = !self.wheel[i];
            }
            ui.strong(label);
            let code = parse(&self.codes[i]).map(|rgb| encode(rgb, self.mode));
            let response = ui.add_enabled(code.is_some(), egui::Button::new(copy).small());
            if let Some(code) = code {
                if response.on_hover_text(format!("{copy} · {code}")).clicked() {
                    ui.ctx().copy_text(code);
                }
            } else {
                response.on_disabled_hover_text("#RRGGBB · rgb(0, 0, 0) · hsl(0 0% 0%)");
            }
        });
        let response = ui
            .add(
                egui::TextEdit::singleline(&mut self.codes[i])
                    .char_limit(128)
                    .desired_width(ui.available_width()),
            )
            .on_hover_text(format!("{label} · {} · {hint}", self.mode));
        if response.changed() {
            if i == 1 {
                self.auto = false;
            }
            if let Some(rgb) = parse(&self.codes[i]) {
                self.pair[i] = rgb;
            }
        }
        if parse(&self.codes[i]).is_none() {
            ui.painter().rect_stroke(
                response.rect,
                2.0,
                (1.5, ui.visuals().error_fg_color),
                egui::StrokeKind::Inside,
            );
        }
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        // A second popup would replace the menu owning the draft.
        if self.wheel[i] {
            ui.spacing_mut().slider_width = 184.0;
            let mut colour = paint(self.pair[i]);
            if egui::color_picker::color_picker_color32(
                ui,
                &mut colour,
                egui::color_picker::Alpha::Opaque,
            ) {
                self.set(i, [colour.r(), colour.g(), colour.b()]);
                if i == 1 {
                    self.auto = false;
                }
            }
            return;
        }
        for (index, row) in theme.grid().into_iter().enumerate() {
            if index == 1 {
                ui.add_space(3.0);
            }
            ui.horizontal(|ui| {
                for rgb in row {
                    let title = format!("{label} · {} · {}", theme.0, encode(rgb, "HEX"));
                    let mut button = egui::Button::new("").fill(paint(rgb));
                    if rgb == self.pair[i] {
                        button = button.stroke((2.0, paint(automatic(rgb))));
                    }
                    let response = ui
                        .add_sized([19.0, 18.0], button)
                        .on_hover_text(format!("{title}\n{hint}"));
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &title)
                    });
                    if response.clicked() {
                        self.set(i, rgb);
                        if i == 1 {
                            self.auto = false;
                        }
                    }
                }
            });
        }
    }
}

pub fn show(
    ui: &mut Ui,
    fill: Rgb,
    text: Option<Rgb>,
    t: fn(&str) -> String,
    load: fn() -> Result<String, String>,
    write: fn(&str) -> Result<(), String>,
) -> Option<[Rgb; 2]> {
    let hint = t("edit_menu.mark_hint");
    let label = format!(
        "{} + {}",
        t("mark_picker.background"),
        t("retype.type_text")
    );
    let config =
        egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (button, popup) = egui::menu::SubMenuButton::new(&label)
        .config(config)
        .ui(ui, |ui| {
            // Only reuse a draft across consecutive frames of the same menu.
            // Escape or clicking outside must not leak edits into another selection.
            let frame = ui.ctx().cumulative_frame_nr();
            let id = ui.id().with((fill, text));
            let mut draft = ui
                .data(|d| d.get_temp::<(u64, Draft)>(id))
                .filter(|(last, _)| frame.saturating_sub(*last) <= 1)
                .map(|(_, draft)| draft)
                .unwrap_or_else(|| {
                    let pair = [fill, text.unwrap_or_else(|| automatic(fill))];
                    Draft {
                        pair,
                        codes: pair.map(|rgb| encode(rgb, "HEX")),
                        mode: "HEX",
                        auto: text.is_none(),
                        wheel: [false; 2],
                    }
                });
            let library_id = egui::Id::new("dbmaster.mark.library");
            let mut library = ui
                .data(|d| d.get_temp::<Library>(library_id))
                .unwrap_or_else(|| {
                    let mut library = Library::default();
                    match load().and_then(|s| decode_pairs(&s)) {
                        Ok(saved) => library.saved = saved,
                        Err(e) => {
                            library.error = Some(e);
                            library.unreadable = true;
                        }
                    }
                    library
                });
            let max_height = (ui.ctx().content_rect().height() - 42.0).max(120.0);
            let applied = egui::ScrollArea::vertical()
                .id_salt("mark-editor")
                .max_height(max_height)
                .show(ui, |ui| editor(ui, &mut draft, &mut library, t, write))
                .inner;
            if let Some(pair) = applied {
                library.remember(pair);
            }
            if library.unreadable
                && ui
                    .button(t("dbview.retry"))
                    .on_hover_text(t("mark_picker.pair_hint"))
                    .clicked()
            {
                match load().and_then(|s| decode_pairs(&s)) {
                    Ok(saved) => {
                        library.saved = saved;
                        library.error = None;
                        library.unreadable = false;
                    }
                    Err(e) => library.error = Some(e),
                }
            }
            ui.data_mut(|d| {
                if applied.is_some() {
                    d.remove::<(u64, Draft)>(id);
                } else {
                    d.insert_temp(id, (frame, draft));
                }
                d.insert_temp(library_id, library);
            });
            applied
        });
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label)
    });
    button.on_hover_text(hint);
    popup.and_then(|response| response.inner)
}

fn editor(
    ui: &mut Ui,
    draft: &mut Draft,
    library: &mut Library,
    t: fn(&str) -> String,
    write: fn(&str) -> Result<(), String>,
) -> Option<[Rgb; 2]> {
    let hint = t("edit_menu.mark_hint");
    ui.set_width(492.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for mode in FORMATS {
            if ui
                .selectable_label(draft.mode == mode, mode)
                .on_hover_text(format!("{hint} · {mode}"))
                .clicked()
            {
                draft.mode = mode;
                for (code, rgb) in draft.codes.iter_mut().zip(draft.pair) {
                    if parse(code).is_some() {
                        *code = encode(rgb, mode);
                    }
                }
            }
        }
    });
    ui.separator();
    let custom = ui
        .scope(|ui| {
            let custom = library.gallery(ui, t);
            pair_row(ui, &t("mark_picker.saved"), &library.saved, draft);
            pair_row(ui, &t("sql.history"), &library.recent, draft);
            custom
        })
        .inner;
    let theme = custom.as_ref().unwrap_or(&THEMES[library.theme]);
    ui.columns(2, |cols| {
        draft.channel(
            &mut cols[0],
            0,
            &t("mark_picker.background"),
            &hint,
            &t("header.copy"),
            theme,
        );
        if draft.auto {
            draft.set(1, automatic(draft.pair[0]));
        }
        draft.channel(
            &mut cols[1],
            1,
            &t("retype.type_text"),
            &hint,
            &t("header.copy"),
            theme,
        );
    });
    ui.separator();
    ui.horizontal(|ui| {
        if ui
            .button("⇄")
            .on_hover_text(format!(
                "{} ⇄ {} · {hint}",
                t("mark_picker.background"),
                t("retype.type_text")
            ))
            .clicked()
        {
            draft.pair.swap(0, 1);
            draft.codes.swap(0, 1);
            draft.auto = false;
        }
        if ui
            .checkbox(&mut draft.auto, t("column_format.auto"))
            .on_hover_text(format!("{} · WCAG · {hint}", t("retype.type_text")))
            .changed()
            && draft.auto
        {
            draft.set(1, automatic(draft.pair[0]));
        }
        let [bg, fg] = draft.pair;
        let ratio = contrast(bg, fg);
        let rating = if ratio >= 7.0 {
            "AAA"
        } else if ratio >= 4.5 {
            "AA"
        } else {
            "< AA"
        };
        ui.label(
            RichText::new("  Aa  123,45  ")
                .size(17.0)
                .background_color(paint(bg))
                .color(paint(fg)),
        );
        ui.label(format!("{ratio:.2}:1 · {rating}"));
    });
    let valid = draft.codes.iter().all(|s| parse(s).is_some());
    let saved = library.saved.contains(&draft.pair);
    let mut apply = false;
    ui.horizontal(|ui| {
        let name = if saved {
            t("common.delete")
        } else {
            t("common.save")
        };
        if ui
            .add_enabled(
                valid && !library.unreadable && (saved || library.saved.len() < MAX_SAVED),
                egui::Button::new(format!("★ {name} {}/64", library.saved.len())),
            )
            .on_hover_text(t("mark_picker.pair_hint"))
            .on_disabled_hover_text("#RRGGBB · max 64")
            .clicked()
        {
            library.toggle(draft.pair, write);
        }
        apply = ui
            .add_enabled(
                valid,
                egui::Button::new(t("common.apply"))
                    .min_size(egui::vec2(ui.available_width(), 26.0)),
            )
            .on_hover_text(hint)
            .on_disabled_hover_text("#RRGGBB · rgb(0, 0, 0) · hsl(0 0% 0%)")
            .clicked();
    });
    if let Some(e) = &library.error {
        ui.colored_label(
            ui.visuals().error_fg_color,
            format!("{} {e}", t("chat.error")),
        );
    }
    apply.then_some(draft.pair)
}

#[cfg(test)]
mod interaction {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, TreeId};

    #[test]
    fn gallery_has_distinct_bases_and_contrasting_auto_text() {
        let mut seen = std::collections::HashSet::new();
        assert_eq!(THEMES.len(), 42);
        for theme in THEMES {
            assert!(seen.insert(theme.0));
            let grid = theme.grid();
            for (rgb, hex) in grid[0].iter().zip(theme.1) {
                assert_eq!(encode(*rgb, "HEX"), format!("#{hex:06X}"));
            }
            for rgb in grid.into_iter().flatten() {
                assert!(contrast(rgb, automatic(rgb)) >= 4.5);
            }
        }
        let own = palettes::Theme::custom("#f00, #123456; #ABC")
            .unwrap()
            .grid();
        assert_eq!(&own[0][..3], &[[255, 0, 0], [18, 52, 86], [170, 187, 204]]);
        assert_eq!(own[0][5], [0, 255, 255]);
        assert_eq!(
            palettes::Theme::custom("#000").unwrap().grid()[0][9],
            [248; 3]
        );
        assert!(palettes::Theme::custom("#123 #no").is_none());
        assert!(palettes::Theme::custom(&"#fff ".repeat(11)).is_none());
    }

    #[test]
    fn saved_pairs_survive_reload_and_a_failed_write_can_be_retried() {
        let mut library = Library::default();
        let pair = [[0, 1, 2], [253, 254, 255]];
        library.toggle(pair, |_| Err("full".to_owned()));
        assert!(library.saved.is_empty());
        assert_eq!(library.error.as_deref(), Some("full"));
        let mut file = String::new();
        library.toggle(pair, |s| {
            file = s.to_string();
            Ok(())
        });
        assert!(library.error.is_none());
        assert_eq!(file, "#000102 #FDFEFF\n");
        assert_eq!(decode_pairs(&file).unwrap(), vec![pair]);
        assert!(decode_pairs(&file.repeat(MAX_SAVED + 1)).is_err());
        assert!(decode_pairs("#abc #xy").is_err());
        library.toggle(pair, |s| {
            assert!(s.is_empty());
            Ok(())
        });
        assert!(library.saved.is_empty());
        for n in 0..15 {
            library.remember([[n; 3], [0; 3]]);
        }
        library.remember([[12; 3], [0; 3]]);
        assert_eq!(library.recent.len(), 10);
        assert_eq!(library.recent[0], [[12; 3], [0; 3]]);
        assert_eq!(library.recent.iter().filter(|p| p[0] == [12; 3]).count(), 1);
    }

    #[test]
    fn copy_uses_active_format_and_incomplete_input_survives_switch() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut draft = Draft {
            pair: [[255, 0, 0], [255; 3]],
            codes: ["red".into(), "#12".into()],
            mode: "HEX",
            auto: false,
            wheel: [false; 2],
        };
        let mut events = Vec::new();
        for step in 0..4 {
            let mut applied = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events: std::mem::take(&mut events),
                    ..Default::default()
                },
                |ui| {
                    applied = editor(
                        ui,
                        &mut draft,
                        &mut Library::default(),
                        str::to_owned,
                        |_| Ok(()),
                    );
                },
            );
            out.textures_delta.clear();
            let tree = out.platform_output.accesskit_update.unwrap();
            let nodes = |name: &'static str| {
                tree.nodes
                    .iter()
                    .filter(move |(_, n)| n.label() == Some(name))
            };
            let copied: Vec<_> = out
                .platform_output
                .commands
                .iter()
                .filter_map(|cmd| match cmd {
                    egui::OutputCommand::CopyText(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect();
            if step == 1 {
                assert_eq!(copied, ["#FF0000"]);
            } else {
                assert!(copied.is_empty());
            }
            if step == 3 {
                assert_eq!(applied, Some([[255, 0, 0], [1, 2, 3]]));
                break;
            }
            assert!(applied.is_none());
            let target = match step {
                0 => nodes("header.copy").next().unwrap().0,
                1 => nodes("RGB").next().unwrap().0,
                _ => {
                    assert_eq!(draft.codes, ["rgb(255, 0, 0)", "#12"]);
                    assert!(nodes("common.apply").next().unwrap().1.is_disabled());
                    assert!(nodes("header.copy").nth(1).unwrap().1.is_disabled());
                    draft.set(1, [1, 2, 3]);
                    nodes("common.apply").next().unwrap().0
                }
            };
            events.push(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target_node: target,
                target_tree: TreeId::ROOT,
                data: None,
            }));
        }
    }

    #[test]
    fn menu_selects_two_swatches_swaps_then_applies_once() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut events = Vec::new();
        for target in [
            "Mark",
            "mark_picker.background + retype.type_text",
            "mark_picker.background · HSV",
            "mark_picker.background · HSV",
            "Office Modern",
            "mark_picker.background · Office Modern · #156082",
            "retype.type_text · Office Modern · #FFFFFF",
            "OKLCH",
            "⇄",
            "common.apply",
            "",
        ] {
            let mut applied = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: std::mem::take(&mut events),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(920.0, 640.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.menu_button("Mark", |ui| {
                        applied = show(
                            ui,
                            [0; 3],
                            None,
                            str::to_owned,
                            || Ok(String::new()),
                            |_| Ok(()),
                        );
                        if applied.is_some() {
                            ui.close();
                        }
                    });
                },
            );
            output.textures_delta.clear();
            if target.is_empty() {
                assert_eq!(applied, Some([[255; 3], [21, 96, 130]]));
                let library = ctx
                    .data(|d| d.get_temp::<Library>(egui::Id::new("dbmaster.mark.library")))
                    .unwrap();
                assert_eq!(library.recent, vec![[[255; 3], [21, 96, 130]]]);
                break;
            }
            assert_eq!(applied, None);
            let tree = output.platform_output.accesskit_update.unwrap();
            let node = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(target))
                .unwrap_or_else(|| {
                    panic!(
                        "missing {target}: {:?}",
                        tree.nodes
                            .iter()
                            .filter_map(|(_, n)| n.label())
                            .collect::<Vec<_>>()
                    )
                });
            events.push(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target_node: node.0,
                target_tree: TreeId::ROOT,
                data: None,
            }));
        }
    }
}
