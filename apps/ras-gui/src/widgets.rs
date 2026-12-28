//! The visual vocabulary of the window, the Rhipper Agent's: glowing cards, badges, section
//! headers and tabs. Everything takes a color, so a kind of title keeps its color wherever it
//! shows.

use egui::epaint::{Mesh, RectShape, Vertex, WHITE_UV};
use egui::{Color32, CornerRadius, CursorIcon, Frame, InnerResponse, Margin, Painter, Rect, Response, RichText, Sense, Stroke, Ui};

use crate::theme;

/// A color with another alpha.
pub(crate) fn alpha(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// A mesh over `rect` with a color a corner: left top, right top, right bottom, left bottom.
fn gradient(rect: Rect, colors: [Color32; 4]) -> Mesh {
    let mut mesh = Mesh::default();
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    mesh.vertices.extend(corners.into_iter().zip(colors).map(|(pos, color)| Vertex { pos, uv: WHITE_UV, color }));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    mesh
}

/// A sheen across the top of `rect`: a band of light that fades down, the gradient of a raised
/// surface, kept inside the rounded corners.
fn sheen(painter: &Painter, rect: Rect, strength: u8) {
    let end = egui::pos2(rect.right() - 10.0, rect.top() + rect.height().min(80.0) * 0.45);
    let (top, bottom) = (alpha(theme::light(), strength), alpha(theme::light(), 0));
    painter.add(gradient(Rect::from_min_max(rect.left_top() + egui::vec2(10.0, 1.0), end), [top, top, bottom, bottom]));
}

/// A horizontal fade across `rect`: `strength` of `color` at its left, nothing at its right.
pub(crate) fn fade(painter: &Painter, rect: Rect, color: Color32, strength: u8) {
    let (bright, gone) = (alpha(color, strength), alpha(color, 0));
    painter.add(gradient(rect, [bright, gone, gone, bright]));
}

/// A card: a raised panel with a glow and a stroke in `color`, a sheen across its top, and
/// `contents` inside. `lit` makes the glow strong, for the selected card.
pub(crate) fn card<R>(ui: &mut Ui, color: Color32, lit: bool, contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let frame = Frame::new()
        .fill(theme::panel())
        .stroke(Stroke::new(1.0, alpha(color, if lit { 220 } else { 110 })))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10));
    // the glow goes under the frame: a slot is taken before the frame paints and filled once
    // the rect is known; the sheen goes over it, as light does
    let painter = ui.painter().clone();
    let slot = painter.add(egui::Shape::Noop);
    let response = frame.show(ui, contents);
    let rect = response.response.rect;
    let spread = if lit { 10.0 } else { 6.0 };
    let glow = RectShape::filled(rect.expand(spread * 0.5), CornerRadius::same(12), alpha(color, if lit { 90 } else { 40 }));
    painter.set(slot, glow.with_blur_width(spread * 2.0));
    sheen(&painter, rect, 10);
    response
}

/// A badge: a small pill with `text` in `color` on a tinted field.
pub(crate) fn badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    Frame::new()
        .fill(alpha(color, 28))
        .stroke(Stroke::new(1.0, alpha(color, 160)))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| ui.label(RichText::new(text).color(color).small().strong()))
        .response
}

/// The heading of a panel or of a card's group: small, strong capitals.
pub(crate) fn heading(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text.to_uppercase()).small().strong().color(color));
}

/// The button of the thing to do: filled with `color`, glowing while it can be pressed.
pub(crate) fn action(ui: &mut Ui, text: &str, color: Color32, enabled: bool) -> Response {
    let slot = ui.painter().add(egui::Shape::Noop);
    let label = RichText::new(text).strong().size(14.5).color(if enabled { theme::text() } else { theme::dim() });
    let button = egui::Button::new(label)
        .fill(alpha(color, if enabled { 70 } else { 14 }))
        .stroke(Stroke::new(1.0, alpha(color, if enabled { 200 } else { 60 })))
        .min_size(egui::vec2(0.0, 34.0));
    let response = ui.add_enabled(enabled, button);
    if enabled {
        let strength = if response.hovered() { 110 } else { 45 };
        let glow = RectShape::filled(response.rect.expand(3.0), CornerRadius::same(10), alpha(color, strength));
        ui.painter().set(slot, glow.with_blur_width(12.0));
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A tab of a row of tabs; says whether it was clicked.
pub(crate) fn tab(ui: &mut Ui, text: &str, on: bool) -> bool {
    let color = if on { theme::text() } else { theme::dim() };
    let label = RichText::new(text).size(13.5).color(color);
    let response = ui.add(egui::Label::new(if on { label.strong() } else { label }).selectable(false).sense(Sense::click()));
    if on {
        let under = Rect::from_min_size(response.rect.left_bottom() + egui::vec2(0.0, 3.0), egui::vec2(response.rect.width(), 2.0));
        ui.painter().rect_filled(under, CornerRadius::same(1), theme::accent());
    }
    ui.add_space(8.0);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A setting, as the overlay over a game has a part of the console: its name over its value, large,
/// and at the right what can be chosen, with a line under it. Says what was clicked.
pub(crate) fn setting(ui: &mut Ui, name: &str, choices: &[String], on: usize, note: &str) -> Option<usize> {
    let mut chosen = None;
    let frame = Frame::new()
        .fill(theme::panel())
        .stroke(Stroke::new(1.0, theme::rule()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(74.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(name).size(11.0).color(theme::dim()));
                ui.label(RichText::new(choices.get(on).map_or("", String::as_str)).size(17.0).color(theme::text()));
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                ui.horizontal(|ui| {
                    for (n, choice) in choices.iter().enumerate() {
                        let (fill, edge, color) = if n == on {
                            (alpha(theme::accent(), 80), theme::accent(), theme::text())
                        } else {
                            (theme::bg(), theme::rule(), theme::dim())
                        };
                        let button = egui::Button::new(RichText::new(choice).size(12.0).color(color))
                            .fill(fill)
                            .stroke(Stroke::new(1.0, edge))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(egui::vec2(38.0, 20.0));
                        if ui.add(button).on_hover_cursor(CursorIcon::PointingHand).clicked() && n != on {
                            chosen = Some(n);
                        }
                    }
                });
                ui.label(RichText::new(note).size(10.5).color(theme::dim()));
            });
        });
    });
    chosen
}

/// A field for a filter, dark, with a `hint`.
pub(crate) fn filter(ui: &mut Ui, text: &mut String, hint: &str) {
    ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(260.0));
}
