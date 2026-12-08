use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::backend::PastRun;

// Dark cyber-slate + mint/emerald + pink CTA palette inspired by the user's mockups.
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(10, 14, 19);
pub const BG_CANVAS: Color32 = Color32::from_rgb(13, 19, 26);
pub const BG_CARD: Color32 = Color32::from_rgb(18, 25, 34);
pub const BG_CARD_ALT: Color32 = Color32::from_rgb(23, 32, 44);
pub const BORDER: Color32 = Color32::from_rgb(34, 47, 63);
pub const BORDER_MINT: Color32 = Color32::from_rgb(94, 224, 168);
pub const ACCENT_MINT: Color32 = Color32::from_rgb(94, 224, 168);
pub const ACCENT_MINT_BG: Color32 = Color32::from_rgb(22, 49, 44);
pub const ACCENT_PINK_L: Color32 = Color32::from_rgb(244, 191, 203);
pub const ACCENT_PINK_R: Color32 = Color32::from_rgb(232, 148, 178);
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(242, 184, 75);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(235, 241, 248);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(138, 154, 174);
pub const TEXT_DARK: Color32 = Color32::from_rgb(13, 17, 23);

pub fn apply_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CANVAS;
    visuals.panel_fill = BG_CANVAS;
    visuals.faint_bg_color = BG_CARD;
    visuals.extreme_bg_color = BG_SIDEBAR;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_CARD_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(28, 40, 54);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_MINT);
    visuals.widgets.active.bg_fill = ACCENT_MINT_BG;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_MINT);
    visuals.selection.bg_fill = ACCENT_MINT_BG;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_MINT);
    ctx.set_visuals(visuals);
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(16))
}

pub fn sidebar_item(ui: &mut Ui, icon: &str, label: &str, badge: Option<&str>, active: bool) -> Response {
    let desired = Vec2::new(ui.available_width(), 38.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let painter = ui.painter();

    let bg = if active {
        ACCENT_MINT_BG
    } else if resp.hovered() {
        Color32::from_rgb(19, 27, 37)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.2_f32, BORDER_MINT)
    } else {
        Stroke::NONE
    };
    painter.rect(rect, CornerRadius::same(6), bg, stroke, StrokeKind::Inside);

    let text_color = if active { TEXT_PRIMARY } else { TEXT_MUTED };
    let icon_color = if active { ACCENT_MINT } else { TEXT_MUTED };
    painter.text(
        Pos2::new(rect.left() + 14.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        icon,
        FontId::proportional(15.0),
        icon_color,
    );
    painter.text(
        Pos2::new(rect.left() + 38.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        text_color,
    );
    if let Some(b) = badge {
        painter.text(
            Pos2::new(rect.right() - 14.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            b,
            FontId::proportional(12.0),
            if active { ACCENT_MINT } else { TEXT_MUTED },
        );
    }
    resp
}

/// Signature pink-to-peach PLAY CTA button matching the user's mockup.
pub fn hero_play_button(ui: &mut Ui, title: &str, subtitle: &str, enabled: bool) -> Response {
    let desired = Vec2::new(220.0, 50.0);
    let (rect, resp) = ui.allocate_exact_size(desired, if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter();

    let fill = if !enabled {
        Color32::from_rgb(52, 60, 70)
    } else if resp.is_pointer_button_down_on() {
        ACCENT_PINK_R
    } else if resp.hovered() {
        Color32::from_rgb(250, 206, 217)
    } else {
        ACCENT_PINK_L
    };
    painter.rect(rect, CornerRadius::same(6), fill, Stroke::NONE, StrokeKind::Inside);

    // Subtle right-side highlight strip for gradient feel.
    if enabled {
        let right_strip = Rect::from_min_max(
            Pos2::new(rect.center().x + 20.0, rect.top()),
            rect.max,
        );
        painter.rect_filled(
            right_strip,
            CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 },
            Color32::from_rgba_unmultiplied(232, 148, 178, 90),
        );
    }

    let ink = if enabled { TEXT_DARK } else { TEXT_MUTED };
    painter.text(
        Pos2::new(rect.left() + 20.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "▶",
        FontId::proportional(16.0),
        ink,
    );
    painter.text(
        Pos2::new(rect.left() + 44.0, rect.top() + 16.0),
        egui::Align2::LEFT_CENTER,
        title,
        FontId::proportional(15.0),
        ink,
    );
    painter.text(
        Pos2::new(rect.left() + 44.0, rect.top() + 34.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        FontId::proportional(11.5),
        Color32::from_rgba_unmultiplied(ink.r(), ink.g(), ink.b(), 195),
    );
    resp
}

pub fn mint_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let btn = egui::Button::new(
        egui::RichText::new(text)
            .color(if enabled { TEXT_DARK } else { TEXT_MUTED })
            .strong()
            .size(13.0),
    )
    .fill(if enabled { ACCENT_MINT } else { BG_CARD_ALT })
    .corner_radius(CornerRadius::same(6))
    .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn)
}

pub fn ghost_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let btn = egui::Button::new(
        egui::RichText::new(text)
            .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED })
            .size(13.0),
    )
    .fill(Color32::from_rgba_unmultiplied(20, 29, 40, 215))
    .stroke(Stroke::new(1.0_f32, BORDER))
    .corner_radius(CornerRadius::same(6))
    .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn)
}

/// Segmented pill selector (e.g. `Borderless | Fullscreen | Windowed`).
pub fn pill_selector(ui: &mut Ui, current: &mut String, options: &[(&str, &str)]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for &(label, value) in options {
            let active = current == value;
            let btn = egui::Button::new(
                egui::RichText::new(label)
                    .size(12.5)
                    .color(if active { ACCENT_MINT } else { TEXT_MUTED }),
            )
            .fill(if active { ACCENT_MINT_BG } else { BG_SIDEBAR })
            .stroke(Stroke::new(1.0_f32, if active { ACCENT_MINT } else { BORDER }))
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(0.0, 28.0));
            if ui.add(btn).clicked() && !active {
                *current = value.to_owned();
                changed = true;
            }
        }
    });
    changed
}

pub fn mint_toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let desired = Vec2::new(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let painter = ui.painter();
    let bg = if *on { ACCENT_MINT } else { Color32::from_rgb(38, 48, 60) };
    painter.rect(rect, CornerRadius::same(11), bg, Stroke::NONE, StrokeKind::Inside);
    let knob_x = if *on { rect.right() - 11.0 } else { rect.left() + 11.0 };
    let knob_color = if *on { TEXT_DARK } else { TEXT_PRIMARY };
    painter.circle_filled(Pos2::new(knob_x, rect.center().y), 7.5, knob_color);
    resp
}

/// Procedural cyber-gradient hero banner backdrop (clean-room: zero binary assets).
pub fn paint_hero_backdrop(painter: &egui::Painter, rect: Rect) {
    painter.rect(
        rect,
        CornerRadius::same(10),
        Color32::from_rgb(16, 22, 33),
        Stroke::new(1.0_f32, BORDER),
        StrokeKind::Inside,
    );
    // Layered geometric accent panels on the right side echoing the neon/Vice aesthetic.
    let accent_rects = [
        (
            Rect::from_min_max(
                Pos2::new(rect.right() - 310.0, rect.top() + 8.0),
                Pos2::new(rect.right() - 165.0, rect.bottom() - 8.0),
            ),
            Color32::from_rgba_unmultiplied(120, 62, 168, 45),
        ),
        (
            Rect::from_min_max(
                Pos2::new(rect.right() - 155.0, rect.top() + 8.0),
                Pos2::new(rect.right() - 10.0, rect.center().y - 4.0),
            ),
            Color32::from_rgba_unmultiplied(232, 128, 172, 42),
        ),
        (
            Rect::from_min_max(
                Pos2::new(rect.right() - 155.0, rect.center().y + 4.0),
                Pos2::new(rect.right() - 10.0, rect.bottom() - 8.0),
            ),
            Color32::from_rgba_unmultiplied(94, 224, 168, 34),
        ),
    ];
    for (r, c) in accent_rects {
        painter.rect_filled(r, CornerRadius::same(6), c);
    }
    // Subtle diagonal neon light lines.
    painter.line_segment(
        [Pos2::new(rect.left() + 280.0, rect.bottom()), Pos2::new(rect.right(), rect.top() + 20.0)],
        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(94, 224, 168, 55)),
    );
    painter.line_segment(
        [Pos2::new(rect.left() + 360.0, rect.bottom()), Pos2::new(rect.right(), rect.top() + 70.0)],
        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(244, 191, 203, 50)),
    );
}

/// Past Runs FPS & 1% Low line chart matching the user's Past Runs mockup.
pub fn fps_history_chart(ui: &mut Ui, runs: &[PastRun]) {
    let desired = Vec2::new(ui.available_width(), 170.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(6), BG_SIDEBAR, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);

    if runs.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No completed play logs yet. Play a session to record FPS & 1% low trends.",
            FontId::proportional(13.0),
            TEXT_MUTED,
        );
        return;
    }

    let plot = rect.shrink2(Vec2::new(42.0, 22.0));
    let max_fps = runs
        .iter()
        .map(|r| r.avg_fps.max(r.low_1pct))
        .fold(25.0_f32, f32::max)
        .ceil()
        .max(25.0);
    let y_steps = 4;
    for i in 0..=y_steps {
        let frac = i as f32 / y_steps as f32;
        let y = plot.bottom() - frac * plot.height();
        let val = frac * max_fps;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(34, 47, 63, 150)),
        );
        painter.text(
            Pos2::new(plot.left() - 8.0, y),
            egui::Align2::RIGHT_CENTER,
            format!("{val:.0}"),
            FontId::proportional(11.0),
            TEXT_MUTED,
        );
    }

    // Plot oldest (left) -> newest (right).
    let n = runs.len();
    let mut avg_pts = Vec::with_capacity(n);
    let mut low_pts = Vec::with_capacity(n);
    for (idx, run) in runs.iter().rev().enumerate() {
        let x = if n == 1 {
            plot.center().x
        } else {
            plot.left() + (idx as f32 / (n - 1) as f32) * plot.width()
        };
        let y_avg = plot.bottom() - (run.avg_fps / max_fps).clamp(0.0, 1.0) * plot.height();
        let y_low = plot.bottom() - (run.low_1pct / max_fps).clamp(0.0, 1.0) * plot.height();
        avg_pts.push(Pos2::new(x, y_avg));
        low_pts.push(Pos2::new(x, y_low));
    }

    if avg_pts.len() >= 2 {
        painter.add(egui::Shape::line(avg_pts.clone(), Stroke::new(2.0_f32, ACCENT_MINT)));
        painter.add(egui::Shape::line(low_pts.clone(), Stroke::new(2.0_f32, ACCENT_AMBER)));
    }
    for p in avg_pts {
        painter.circle_filled(p, 3.5, ACCENT_MINT);
    }
    for p in low_pts {
        painter.circle_filled(p, 3.5, ACCENT_AMBER);
    }
}
