use super::*;
use egui::{
    Align, Button, Color32 as Color, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Margin, Response, RichText, Stroke, TextStyle, Ui, Vec2, pos2, vec2,
};

pub const INK: Color = Color::from_rgb(28, 42, 48);
pub const SOFT: Color = Color::from_rgb(82, 101, 110);
pub const LEAF: Color = Color::from_rgb(1, 105, 85);
pub const BRIGHT: Color = Color::from_rgb(0, 135, 107);
pub const PAPER: Color = Color::from_rgb(247, 249, 250);
pub const RAIL: Color = Color::from_rgb(237, 242, 242);
pub const WHITE: Color = Color::WHITE;
pub const EDGE: Color = Color::from_rgb(216, 225, 228);
pub const MINT: Color = Color::from_rgb(222, 244, 236);
pub const WARN: Color = Color::from_rgb(164, 62, 32);
pub const CREAM: Color = Color::from_rgb(255, 242, 230);
pub const SKY: Color = Color::from_rgb(231, 241, 253);
pub const BLUE: Color = Color::from_rgb(37, 88, 151);

pub fn theme(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Ok(data) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        fonts
            .font_data
            .insert("system".into(), Arc::new(FontData::from_owned(data)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "system".into());
    }
    for path in [
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            if path.ends_with("Hiragino Sans GB.ttc") {
                let mut heavy = FontData::from_owned(bytes.clone());
                heavy.index = 2;
                fonts.font_data.insert("strong-zh".into(), Arc::new(heavy));
            }
            let mut zh = FontData::from_owned(bytes);
            if path.ends_with("Hiragino Sans GB.ttc") {
                zh.tweak.y_offset_factor = 0.14;
            }
            fonts.font_data.insert("zh".into(), Arc::new(zh));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push("zh".into());
            }
            break;
        }
    }
    let mut heading_fonts = fonts.families[&FontFamily::Proportional].clone();
    if fonts.font_data.contains_key("strong-zh") {
        heading_fonts.insert(0, "strong-zh".into());
    }
    fonts
        .families
        .insert(FontFamily::Name("heading".into()), heading_fonts);
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.set_visuals(egui::Visuals::light());
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(9., 9.);
        s.spacing.icon_width = 17.;
        s.spacing.icon_width_inner = 11.;
        s.spacing.combo_width = 104.;
        s.spacing.button_padding = vec2(12., 6.);
        s.spacing.interact_size = vec2(34., 31.);
        s.spacing.combo_height = 330.;
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(12.5));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.));
        s.visuals.override_text_color = None;
        s.visuals.weak_text_color = Some(Color::from_rgb(104, 119, 127));
        s.visuals.panel_fill = PAPER;
        s.visuals.window_fill = WHITE;
        s.visuals.extreme_bg_color = WHITE;
        s.visuals.faint_bg_color = Color::from_rgb(238, 244, 242);
        s.visuals.selection.bg_fill = Color::from_rgb(164, 219, 196);
        s.visuals.selection.stroke = Stroke::new(1.5, LEAF);
        s.visuals.hyperlink_color = LEAF;
        s.visuals.widgets.inactive.weak_bg_fill = WHITE;
        s.visuals.widgets.inactive.bg_fill = Color::from_rgb(230, 240, 235);
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1., Color::from_rgb(198, 211, 215));
        s.visuals.widgets.open.weak_bg_fill = MINT;
        s.visuals.widgets.open.bg_stroke = Stroke::new(1., BRIGHT);
        s.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1., SOFT);
        s.visuals.disabled_alpha = 0.63;
        s.visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
        s.visuals.striped = false;
        s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., EDGE);
        s.visuals.widgets.hovered.weak_bg_fill = MINT;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1., BRIGHT);
        s.visuals.widgets.active.bg_stroke = Stroke::new(1., LEAF);
        s.visuals.widgets.active.weak_bg_fill = Color::from_rgb(202, 230, 221);
        for w in [
            &mut s.visuals.widgets.noninteractive,
            &mut s.visuals.widgets.inactive,
            &mut s.visuals.widgets.hovered,
            &mut s.visuals.widgets.active,
            &mut s.visuals.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(7);
            w.fg_stroke = Stroke::new(1.5, INK)
        }
    });
}
pub fn caption(v: impl Into<String>) -> RichText {
    RichText::new(v).color(SOFT).size(13.)
}
pub fn title(v: impl Into<String>) -> RichText {
    RichText::new(v)
        .color(INK)
        .family(FontFamily::Name("heading".into()))
        .size(16.)
}
pub fn heading(ui: &mut Ui, v: &str, sub: &str) {
    ui.label(title(v).size(24.));
    if !sub.is_empty() {
        ui.label(RichText::new(sub).color(SOFT).size(14.));
    }
    ui.add_space(8.);
}
pub fn row(ui: &mut Ui, label: &str, info: &str) {
    ui.label(title(label));
    if !info.is_empty() {
        ui.label(caption(info));
    }
}
pub fn badge(ui: &mut Ui, value: &str, color: Color, fill: Color) {
    Frame::new()
        .fill(fill)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.add(Label::new(RichText::new(value).color(color).size(12.5)).selectable(false));
        });
}
pub fn pill(ui: &mut Ui, value: &str, active: bool) {
    if active {
        badge(ui, value, LEAF, MINT)
    } else {
        badge(ui, value, SOFT, RAIL)
    }
}
pub fn section(ui: &mut Ui, name: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.label(title(name));
        if !subtitle.is_empty() {
            ui.label(caption(subtitle));
        }
    });
}
pub fn status(ui: &mut Ui, text: &str, color: Color) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.;
        let (r, _) = ui.allocate_exact_size(vec2(8., 10.), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 3.6, color);
        ui.label(RichText::new(text).size(13.).color(color))
    });
}
pub fn segment(ui: &mut Ui, selected: bool, label: &str) -> Response {
    ui.add(
        Button::new(
            RichText::new(label)
                .size(14.)
                .color(if selected { LEAF } else { SOFT }),
        )
        .fill(if selected { MINT } else { WHITE })
        .stroke(Stroke::new(1., if selected { BRIGHT } else { EDGE }))
        .min_size(vec2(70., 31.))
        .selected(selected),
    )
}
pub fn switch(ui: &mut Ui, enabled: bool, checked: &mut bool, name: &str) -> Response {
    let mut result = ui
        .add_enabled_ui(enabled, |ui| {
            let (rect, mut resp) = ui.allocate_exact_size(vec2(41., 31.), egui::Sense::click());
            if resp.clicked() {
                *checked = !*checked;
                resp.mark_changed();
            }
            let on = *checked;
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, name)
            });
            let knob = egui::Rect::from_center_size(rect.center(), vec2(38., 22.));
            let paint = ui.painter();
            let outline = if resp.hovered() || resp.has_focus() {
                BRIGHT
            } else {
                Color::TRANSPARENT
            };
            paint.rect_filled(
                knob,
                12.,
                if on {
                    LEAF
                } else {
                    Color::from_rgb(162, 174, 184)
                },
            );
            paint.rect_stroke(
                knob.expand(2.),
                13.,
                Stroke::new(1.5, outline),
                egui::StrokeKind::Outside,
            );
            let delta = ui.ctx().animate_bool_with_time(resp.id, on, 0.12);
            paint.circle_filled(knob.left_center() + vec2(11. + delta * 16., 0.), 8.8, WHITE);
            resp
        })
        .inner;
    result = result.on_hover_text(name);
    result
}
pub fn primary(text: &str) -> Button<'static> {
    Button::new(RichText::new(text.to_owned()).color(WHITE).strong())
        .fill(LEAF)
        .stroke(Stroke::NONE)
        .min_size(vec2(80., 33.))
}
pub fn danger(text: &str) -> Button<'static> {
    Button::new(RichText::new(text.to_owned()).color(WHITE).strong())
        .fill(WARN)
        .stroke(Stroke::NONE)
}
pub fn card() -> Frame {
    Frame::new()
        .fill(WHITE)
        .inner_margin(16)
        .corner_radius(12)
        .stroke(Stroke::new(1., EDGE))
}
pub fn full(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    card().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        f(ui);
    });
}
pub fn note(ui: &mut Ui, warning: bool, text: impl Into<String>) {
    Frame::new()
        .inner_margin(Margin::symmetric(13, 10))
        .corner_radius(9)
        .fill(if warning { CREAM } else { MINT })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(text)
                    .size(13.5)
                    .color(if warning { WARN } else { LEAF }),
            );
        });
}
pub fn right(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        f(ui);
    });
}
pub fn left_label(
    ui: &mut Ui,
    width: f32,
    height: f32,
    txt: impl Into<egui::WidgetText>,
) -> Response {
    let w = width.max(16.);
    ui.allocate_ui_with_layout(
        vec2(w, height),
        egui::Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(w);
            ui.add(Label::new(txt).truncate().halign(Align::Min))
        },
    )
    .inner
}
pub fn field(ui: &mut Ui, key: &str, value: &mut String, hint: &str) -> Response {
    ui.horizontal(|ui| {
        let label = left_label(ui, 100., 30., caption(key));
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(ui.available_width())
                .hint_text(
                    caption(hint)
                        .color(Color::from_rgb(106, 122, 133))
                        .size(14.),
                )
                .margin(Margin::symmetric(9, 7)),
        )
        .labelled_by(label.id)
    })
    .inner
}
pub fn browse(ui: &mut Ui, key: &str, path: &mut Option<PathBuf>, file: bool) {
    ui.horizontal(|ui| {
        left_label(ui, 100., 30., caption(key));
        if ui.button("选择…").clicked() {
            let prompt = rfd::FileDialog::new().set_title(key);
            if let Some(p) = if file {
                prompt.pick_file()
            } else {
                prompt.pick_folder()
            } {
                *path = Some(p);
            }
        }
        if path.is_some() && ui.button("清空").clicked() {
            *path = None;
        }
        let value = path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "未选择".into());
        ui.add(egui::Label::new(caption(&value)).truncate())
            .on_hover_text(value);
    });
}
pub fn human(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let i = (n.ilog2() / 10).min(5);
    let unit = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"][i as usize];
    format!("{:.1} {unit}", n as f64 / (1u64 << (10 * i)) as f64)
}
pub fn date(when: i64) -> String {
    chrono::DateTime::from_timestamp(when, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "未知时间".into())
}
pub fn file_title(r: &Record) -> String {
    if let Some(s) = &r.session
        && r.media() == Media::Session
        && let Some(project) = &s.project
    {
        return format!("{}  ·  {project}", r.title());
    }
    r.title().into()
}
pub fn mark(ui: &mut Ui, src: Source, edge: f32) {
    #[cfg(target_os = "macos")]
    {
        let id = egui::Id::new(("app-icon", src));
        let icon = ui
            .ctx()
            .data(|d| d.get_temp::<Option<egui::TextureHandle>>(id));
        let icon = icon.unwrap_or_else(|| {
            let loaded = modleaf_platform::application_icon(plugin(src).bundle())
                .and_then(|data| {
                    image::load_from_memory_with_format(&data, image::ImageFormat::Png).ok()
                })
                .map(|img| {
                    let rgba = img.thumbnail(112, 112).into_rgba8();
                    let pixels = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        &rgba,
                    );
                    ui.ctx()
                        .load_texture(src.label(), pixels, egui::TextureOptions::LINEAR)
                });
            ui.ctx().data_mut(|d| d.insert_temp(id, loaded.clone()));
            loaded
        });
        if let Some(tex) = icon {
            ui.image((tex.id(), vec2(edge, edge)));
            return;
        }
    }
    let (text, fg, bg) = match src {
        Source::Wechat => (
            "微",
            Color::from_rgb(17, 112, 69),
            Color::from_rgb(216, 245, 225),
        ),
        Source::Whatsapp => (
            "W",
            Color::from_rgb(15, 106, 104),
            Color::from_rgb(218, 242, 242),
        ),
        Source::Codex => (
            "C",
            Color::from_rgb(37, 74, 128),
            Color::from_rgb(226, 237, 254),
        ),
        Source::ClaudeCode => (
            "Cl",
            Color::from_rgb(161, 76, 43),
            Color::from_rgb(252, 233, 219),
        ),
        Source::Outlook => (
            "O",
            Color::from_rgb(42, 68, 150),
            Color::from_rgb(232, 234, 255),
        ),
    };
    let (r, _) = ui.allocate_exact_size(Vec2::splat(edge), egui::Sense::hover());
    ui.painter().rect_filled(r, edge * 0.28, bg);
    ui.painter().text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        text,
        FontId::proportional(edge * 0.53),
        fg,
    );
}
pub fn nav(ui: &mut Ui, tab: Page, selected: bool) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), 36.), egui::Sense::click());
    let p = ui.painter();
    let c = if selected { WHITE } else { INK };
    if selected || resp.hovered() {
        p.rect_filled(rect, 8., if selected { LEAF } else { WHITE });
    }
    if resp.has_focus() && ui.input(|i| i.pointer.hover_pos().is_none()) {
        p.rect_stroke(
            rect.expand(1.),
            9.,
            Stroke::new(1.5, BRIGHT),
            egui::StrokeKind::Outside,
        );
    }
    let m = rect.left_center() + vec2(21., 0.);
    let s = Stroke::new(1.45, c);
    let line = |x: f32, y: f32, u: f32, v: f32| {
        p.line_segment([m + vec2(x, y), m + vec2(u, v)], s);
    };
    let box_at = |x: f32, y: f32, w: f32, h: f32| {
        p.rect_stroke(
            egui::Rect::from_center_size(m + vec2(x, y), vec2(w, h)),
            1.5,
            s,
            egui::StrokeKind::Inside,
        );
    };
    match tab {
        Page::Hub => {
            for i in [-4.5, 4.5] {
                for j in [-4.5, 4.5] {
                    box_at(i, j, 7., 7.);
                }
            }
        }
        Page::Develop => {
            line(-4., -5., -8., 0.);
            line(-8., 0., -4., 5.);
            line(4., -5., 8., 0.);
            line(8., 0., 4., 5.);
            line(2., -8., -2., 8.);
        }
        Page::Library => {
            box_at(0., -5., 17., 5.);
            box_at(0., 2.5, 14., 10.);
            line(-2., 1., 2., 1.);
        }
        Page::Plans => {
            box_at(0., 1., 16., 14.);
            line(-4., -8., -4., -4.);
            line(4., -8., 4., -4.);
            line(-8., -1., 8., -1.);
            line(-3., 3., -1., 5.);
            line(-1., 5., 3., 1.);
        }
        Page::WeChat => {
            p.circle_stroke(m + vec2(-2., -1.), 6.5, s);
            p.circle_filled(m + vec2(4.5, 3.), 5., if selected { LEAF } else { RAIL });
            p.circle_stroke(m + vec2(4.5, 3.), 5., s);
            line(-5., 4., -7., 7.);
        }
        Page::Locations => {
            box_at(0., -4., 16., 7.);
            box_at(0., 4., 16., 7.);
            for y in [-4., 4.] {
                p.circle_filled(m + vec2(4., y), 1.25, c);
            }
        }
        Page::History => {
            p.circle_stroke(m, 7.5, s);
            line(0., -4., 0., 0.);
            line(0., 0., 3., 2.);
        }
    }
    p.text(
        pos2(rect.left() + 41., rect.center().y),
        egui::Align2::LEFT_CENTER,
        tab.label(),
        FontId::proportional(15.),
        c,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            tab.label(),
        )
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{}   ⌘{}", tab.label(), tab as usize + 1))
        .clicked()
}
