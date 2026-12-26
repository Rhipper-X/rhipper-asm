//! The frames' graphs at the corner of the picture: how fast the run goes and what each frame
//! took, and a bubble for each part of the console.

use egui::epaint::Mesh;
use egui::{Align2, Color32, CornerRadius, FontId, Painter, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
use ra_asm_platform::meter::{Mode, Reading, Row, Summary, summary};
use ra_asm_platform::profile::Part;

use super::{ACCENT, DEEP, DIM, ONLINE, PANEL, RULE, TEXT, WARN};

const WIDTH: f32 = 252.0;
const GAP: f32 = 5.0;
/// The bubble of the frames, less its line of the details; a part's bubble in each mode.
const FRAMES: f32 = 92.0;
const DETAILS: f32 = 30.0;
const SMALL: f32 = 40.0;
const LARGE: f32 = 50.0;

/// The parts of a frame's work on this machine, as the bar of them shows them.
const WORK: [(&str, Color32); 5] = [
    ("program", ACCENT),
    ("draw", Color32::from_rgb(242, 140, 70)),
    ("sound", Color32::from_rgb(150, 110, 220)),
    ("video", Color32::from_rgb(90, 160, 230)),
    ("show", Color32::from_rgb(120, 180, 130)),
];

/// What is drawn: the frames there are, and what the console says of them.
pub(super) struct Meters {
    pub(super) mode: Mode,
    pub(super) readings: Vec<Reading>,
    pub(super) rows: Vec<Row>,
}

impl Meters {
    pub(super) fn size(&self) -> Vec2 {
        let height = match self.mode {
            Mode::None => 0.0,
            Mode::Graphs => FRAMES + self.rows.len().div_ceil(2) as f32 * (SMALL + GAP),
            Mode::Detailed => FRAMES + DETAILS + self.rows.len() as f32 * (LARGE + GAP),
        };
        vec2(WIDTH, height)
    }

    pub(super) fn paint(&self, painter: &Painter) {
        let detailed = self.mode == Mode::Detailed;
        let top = if detailed { FRAMES + DETAILS } else { FRAMES };
        self.frames(painter, Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDTH, top)), detailed);
        for (n, row) in self.rows.iter().enumerate() {
            if detailed {
                let at = pos2(0.0, top + GAP + n as f32 * (LARGE + GAP));
                large(painter, Rect::from_min_size(at, vec2(WIDTH, LARGE)), row);
            } else {
                // The last of an odd number has the row to itself.
                let half = (WIDTH - GAP) / 2.0;
                let width = if n % 2 == 0 && n + 1 == self.rows.len() { WIDTH } else { half };
                let at = pos2((n % 2) as f32 * (half + GAP), top + GAP + (n / 2) as f32 * (SMALL + GAP));
                small(painter, Rect::from_min_size(at, vec2(width, SMALL)), row);
            }
        }
    }

    fn frames(&self, painter: &Painter, card: Rect, detailed: bool) {
        bubble(painter, card);
        let s = summary(&self.readings);
        let (left, right) = (card.left() + 11.0, card.right() - 11.0);
        // Late by more than a hundredth is seen; less is the clocks'.
        let mark = if s.speed < 0.985 { WARN } else { ONLINE };
        let rate =
            painter.text(pos2(left, card.top() + 16.0), Align2::LEFT_CENTER, format!("{:.0}", s.rate), FontId::proportional(21.0), mark);
        text(painter, pos2(rate.right() + 4.0, card.top() + 19.0), Align2::LEFT_CENTER, "fps", 11.0, DIM);
        let mut says = format!("{:.0}% speed", 100.0 * s.speed);
        if s.pictures >= 0.5 {
            says = format!("game {:.0} fps  ·  {says}", s.pictures);
        }
        text(painter, pos2(right, card.top() + 11.0), Align2::RIGHT_CENTER, says, 10.5, TEXT);
        let work = format!("{:.1} of {:.1} ms  ·  worst {:.1}", s.took, s.had, s.worst);
        text(painter, pos2(right, card.top() + 24.0), Align2::RIGHT_CENTER, work, 10.0, DIM);
        self.times(painter, Rect::from_min_max(pos2(left, card.top() + 34.0), pos2(right, card.top() + FRAMES - 9.0)), &s);
        if detailed {
            self.work(painter, Rect::from_min_max(pos2(left, card.top() + FRAMES - 5.0), pos2(right, card.bottom() - 6.0)), &s);
        }
    }

    /// Each frame's time, with a line at the time it had.
    fn times(&self, painter: &Painter, graph: Rect, s: &Summary) {
        painter.rect_filled(graph, CornerRadius::same(3), DEEP.gamma_multiply(0.8));
        let count = graph.width().floor() as usize;
        let last = &self.readings[self.readings.len().saturating_sub(count)..];
        let most = (s.had * 1.6).max(1.0);
        let mut mesh = Mesh::default();
        for (n, reading) in last.iter().enumerate() {
            let x = graph.right() - (last.len() - n) as f32;
            let y = graph.bottom() - graph.height() * (reading.took / most).min(1.0);
            let color = if reading.took > reading.had { WARN } else { ACCENT };
            mesh.add_colored_rect(Rect::from_min_max(pos2(x, y), pos2(x + 1.0, graph.bottom())), color.gamma_multiply(0.55));
            mesh.add_colored_rect(Rect::from_min_max(pos2(x, y), pos2(x + 1.0, (y + 1.5).min(graph.bottom()))), color);
        }
        painter.add(Shape::mesh(mesh));
        let had = graph.bottom() - graph.height() * s.had / most;
        painter.hline(graph.x_range(), had, Stroke::new(1.0, TEXT.gamma_multiply(0.45)));
        text(painter, pos2(graph.left() + 4.0, had - 6.0), Align2::LEFT_CENTER, format!("{:.1} ms", s.had), 8.5, DIM);
    }

    /// Where the work of the last frames went on this machine.
    fn work(&self, painter: &Painter, area: Rect, s: &Summary) {
        let last = &self.readings[self.readings.len().saturating_sub(30)..];
        let mean = |part: Part| last.iter().map(|r| r.parts[part as usize]).sum::<f32>() / last.len().max(1) as f32;
        let [draw, sound, video, show] = [Part::Draw, Part::Sound, Part::Decode, Part::Show].map(mean);
        let program = (s.took - draw - sound - video - show).max(0.0);
        let track = Rect::from_min_size(area.min, vec2(area.width(), 5.0));
        painter.rect_filled(track, CornerRadius::same(2), DEEP);
        let mut x = track.left();
        let mut at = area.left();
        for ((name, color), took) in WORK.into_iter().zip([program, draw, sound, video, show]) {
            let to = (x + track.width() * took / s.had.max(1.0)).min(track.right());
            painter.rect_filled(Rect::from_min_max(pos2(x, track.top()), pos2(to, track.bottom())), CornerRadius::ZERO, color);
            x = to;
            painter.circle_filled(pos2(at + 2.0, area.bottom() - 6.0), 2.0, color);
            at = text(painter, pos2(at + 6.0, area.bottom() - 6.0), Align2::LEFT_CENTER, name, 8.5, DIM).right() + 5.5;
        }
        text(painter, pos2(area.right(), area.bottom() - 6.0), Align2::RIGHT_CENTER, format!("1% low {:.0}", s.low), 8.5, TEXT);
    }
}

fn text(painter: &Painter, at: egui::Pos2, align: Align2, text: impl ToString, size: f32, color: Color32) -> Rect {
    painter.text(at, align, text, FontId::proportional(size), color)
}

fn bubble(painter: &Painter, card: Rect) {
    painter.rect_filled(card, CornerRadius::same(8), PANEL.gamma_multiply(0.86));
    painter.rect_stroke(card, CornerRadius::same(8), Stroke::new(1.0, RULE), StrokeKind::Inside);
}

/// How busy a part was, frame by frame.
fn graph(painter: &Painter, area: Rect, history: &[f32]) {
    painter.rect_filled(area, CornerRadius::same(2), DEEP.gamma_multiply(0.8));
    let step = area.width() / 120.0;
    let mut mesh = Mesh::default();
    for (n, &level) in history.iter().enumerate() {
        let x = area.right() - (history.len() - n) as f32 * step;
        let y = area.bottom() - area.height() * level;
        if level > 0.0 {
            mesh.add_colored_rect(Rect::from_min_max(pos2(x, y), pos2(x + step, area.bottom())), ACCENT.gamma_multiply(0.45));
            mesh.add_colored_rect(Rect::from_min_max(pos2(x, y), pos2(x + step, (y + 1.2).min(area.bottom()))), ACCENT);
        }
    }
    painter.add(Shape::mesh(mesh));
}

fn small(painter: &Painter, card: Rect, row: &Row) {
    bubble(painter, card);
    text(painter, pos2(card.left() + 9.0, card.top() + 11.0), Align2::LEFT_CENTER, row.name, 10.5, DIM);
    text(painter, pos2(card.right() - 9.0, card.top() + 11.0), Align2::RIGHT_CENTER, &row.value, 11.5, TEXT);
    graph(painter, Rect::from_min_max(pos2(card.left() + 8.0, card.top() + 20.0), card.max - vec2(8.0, 7.0)), &row.history);
}

fn large(painter: &Painter, card: Rect, row: &Row) {
    bubble(painter, card);
    text(painter, pos2(card.left() + 10.0, card.top() + 12.0), Align2::LEFT_CENTER, row.name, 11.0, DIM);
    text(painter, pos2(card.left() + 10.0, card.top() + 31.0), Align2::LEFT_CENTER, &row.value, 15.0, TEXT);
    let middle = card.left() + 84.0;
    graph(painter, Rect::from_min_max(pos2(middle, card.top() + 7.0), pos2(card.right() - 9.0, card.top() + 23.0)), &row.history);
    // What there is to say, on two lines under the graph.
    let first = row.details.first().map_or("", String::as_str);
    text(painter, pos2(middle, card.top() + 31.0), Align2::LEFT_CENTER, first, 9.5, TEXT.gamma_multiply(0.85));
    if let Some(rest) = row.details.get(1..).filter(|rest| !rest.is_empty()) {
        text(painter, pos2(middle, card.top() + 42.0), Align2::LEFT_CENTER, rest.join("  ·  "), 9.0, DIM);
    }
}
