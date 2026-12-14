use super::*;
use egui::{
    Align, Button, Color32 as Color, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Margin, Response, RichText, Stroke, TextStyle, Ui, Vec2, pos2, vec2,
};

pub const INK: Color = Color::from_rgb(25, 46, 51);
pub const SOFT: Color = Color::from_rgb(82, 106, 110);
pub const LEAF: Color = Color::from_rgb(9, 102, 87);
pub const BRIGHT: Color = Color::from_rgb(30, 132, 110);
pub const PAPER: Color = Color::from_rgb(248, 250, 249);
pub const WHITE: Color = Color::WHITE;
pub const EDGE: Color = Color::from_rgb(216, 227, 224);
pub const MINT: Color = Color::from_rgb(222, 243, 234);
pub const WARN: Color = Color::from_rgb(158, 70, 36);
pub const CREAM: Color = Color::from_rgb(255, 246, 229);

pub fn theme(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for path in [
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "zh".into(),
                std::sync::Arc::new(FontData::from_owned(bytes)),
            );
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push("zh".into());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.set_visuals(egui::Visuals::light());
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(9., 9.);
        s.spacing.button_padding = vec2(12., 6.);
        s.spacing.interact_size = vec2(34., 30.);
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
        s.visuals.override_text_color = Some(INK);
        s.visuals.panel_fill = PAPER;
        s.visuals.window_fill = WHITE;
        s.visuals.extreme_bg_color = WHITE;
        s.visuals.faint_bg_color = Color::from_rgb(238, 244, 242);
        s.visuals.selection.bg_fill = Color::from_rgb(164, 219, 196);
        s.visuals.selection.stroke = Stroke::new(1.5, LEAF);
        s.visuals.hyperlink_color = LEAF;
        s.visuals.widgets.inactive.weak_bg_fill = WHITE;
        s.visuals.widgets.inactive.bg_fill = Color::from_rgb(230, 240, 235);
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1., EDGE);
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
    RichText::new(v).color(INK).strong().size(17.)
}
pub fn heading(ui: &mut Ui, v: &str, sub: &str) {
    ui.label(RichText::new(v).color(INK).strong().size(27.));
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
pub fn pill(ui: &mut Ui, value: &str, active: bool) {
    Frame::new()
        .fill(if active { MINT } else { PAPER })
        .corner_radius(12)
        .inner_margin(Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.label(
                RichText::new(value)
                    .color(if active { LEAF } else { SOFT })
                    .size(12.5),
            );
        });
}
pub fn primary(text: &str) -> Button<'static> {
    Button::new(RichText::new(text.to_owned()).color(WHITE).strong())
        .fill(LEAF)
        .stroke(Stroke::NONE)
        .min_size(vec2(78., 32.))
}
pub fn danger(text: &str) -> Button<'static> {
    Button::new(RichText::new(text.to_owned()).color(WHITE).strong())
        .fill(WARN)
        .stroke(Stroke::NONE)
}
pub fn card() -> Frame {
    Frame::new()
        .fill(WHITE)
        .inner_margin(17)
        .corner_radius(13)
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
pub fn field(ui: &mut Ui, key: &str, value: &mut String, hint: &str) -> Response {
    ui.horizontal(|ui| {
        ui.add_sized(
            [100., 28.],
            egui::Label::new(caption(key)).halign(Align::Min),
        );
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(ui.available_width())
                .hint_text(hint)
                .margin(Margin::symmetric(9, 7)),
        )
    })
    .inner
}
pub fn browse(ui: &mut Ui, key: &str, path: &mut Option<PathBuf>, file: bool) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [95., 28.],
            egui::Label::new(caption(key)).halign(Align::Min),
        );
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
        if path.is_some() && ui.small_button("清空").clicked() {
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
        ui.allocate_exact_size(vec2(ui.available_width(), 37.), egui::Sense::click());
    let p = ui.painter();
    let c = if selected { LEAF } else { INK };
    if selected || resp.hovered() {
        p.rect_filled(
            rect,
            8.,
            if selected {
                Color::from_rgb(207, 235, 224)
            } else {
                WHITE
            },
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
            p.circle_filled(m + vec2(4.5, 3.), 5., if selected { MINT } else { WHITE });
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
        .clicked()
}
