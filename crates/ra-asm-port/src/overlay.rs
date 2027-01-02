//! What is shown over a run's window, a port's or a whole console's: the bar at its top that says
//! code was found and is being compiled, and how much of the program is (or of a console's
//! shaders, in the words of [`Says`]); and at its corner the graphs of the frames and of the
//! console's parts ([`meters`]), which F9 goes through. Each is a window of its own, layered over
//! the game's and moved with it, which takes no click and no key: egui lays it out and tessellates
//! it on a thread behind the run, and the triangles are drawn here into the picture Windows
//! composes, so nothing of the game's own drawing waits.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use egui::epaint::{Mesh, Primitive};
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect, Stroke, Vec2, pos2, vec2};

use ra_asm_platform::meter::{self, Mode};

use ra_asm_platform::notice::News;

mod meters;

/// The Blood Moon theme's colors, the window's of the engine (`ras-gui`).
const PANEL: Color32 = Color32::from_rgb(38, 14, 18);
const DEEP: Color32 = Color32::from_rgb(16, 5, 7);
const RULE: Color32 = Color32::from_rgb(75, 34, 40);
const ACCENT: Color32 = Color32::from_rgb(230, 57, 53);
const TEXT: Color32 = Color32::from_rgb(233, 213, 211);
const DIM: Color32 = Color32::from_rgb(170, 118, 124);
const ONLINE: Color32 = Color32::from_rgb(63, 185, 80);
const WARN: Color32 = Color32::from_rgb(242, 204, 96);

/// The bar with room around it for its shadow, in points.
const SIZE: Vec2 = vec2(328.0, 52.0);
const MARGIN: f32 = 9.0;
/// How long the bar stays once there is nothing left to compile, and how long it takes to come
/// and to go.
const STAYS: Duration = Duration::from_millis(1100);
const FADES: f32 = 0.28;
const FRAME: Duration = Duration::from_millis(33);
/// How often the graphs are drawn, and their place from the picture's corner, in points.
const GRAPHS: Duration = Duration::from_millis(66);
const CORNER: f32 = 8.0;

/// The bar's words for what a run compiles: while some of it is with the compiler, when the last
/// did not compile, and when all there was is compiled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Says {
    pub busy: &'static str,
    pub failed: &'static str,
    pub done: &'static str,
}

/// Of a port, whose compiler makes functions of the programs the run finds loaded.
pub const CODE: Says = Says { busy: "Compiling new code", failed: "Not compiled, still interpreted", done: "New code runs natively" };
/// Of a console whose graphics chip's programs are made into shaders of the host's as it draws.
pub const SHADERS: Says = Says { busy: "Compiling shaders", failed: "A shader did not compile", done: "Shaders compiled" };

impl Default for Says {
    fn default() -> Self {
        CODE
    }
}

/// What the bar says.
#[derive(Default)]
struct Card {
    says: Says,
    /// The finds with the compiler or waiting for it.
    waiting: usize,
    /// The functions known of the program being compiled, and those that are compiled.
    functions: usize,
    compiled: usize,
    /// The last find did not compile.
    failed: bool,
    /// How much of the bar is filled, which follows the count smoothly from the first.
    filled: Option<f32>,
}

impl Card {
    fn hear(&mut self, news: News) {
        match news {
            News::Found => self.waiting += 1,
            News::Program { compiled, all } => (self.compiled, self.functions) = (compiled, all),
            News::Over | News::Failed => {
                self.waiting = self.waiting.saturating_sub(1);
                self.failed = news == News::Failed;
            }
        }
    }

    /// Whether there is anything to say: code the run turned out to have is none.
    fn speaks(&self) -> bool {
        self.functions > 0 || self.failed
    }

    fn step(&mut self) {
        if self.functions > 0 {
            let to = self.compiled as f32 / self.functions as f32;
            let from = self.filled.unwrap_or(to);
            self.filled = Some(from + (to - from) * 0.22);
        }
    }

    /// What is going on, how far along it is, and the color of both.
    fn words(&self) -> (&'static str, String, Color32) {
        let count = format!("{} / {}", grouped(self.compiled), grouped(self.functions));
        if self.waiting > 0 {
            (self.says.busy, count, ACCENT)
        } else if self.failed {
            (self.says.failed, count, WARN)
        } else {
            (self.says.done, count, ONLINE)
        }
    }

    /// The bar at `opacity`, `time` seconds into the thread's run.
    fn paint(&self, painter: &egui::Painter, opacity: f32, time: f32) {
        let (head, count, mark) = self.words();
        let fade = |color: Color32| color.gamma_multiply(opacity);
        let card = Rect::from_min_size(pos2(MARGIN, MARGIN), SIZE - Vec2::splat(2.0 * MARGIN));
        for ring in 1..=5u8 {
            let grown = card.expand(f32::from(ring) * 1.4).translate(vec2(0.0, 1.5));
            painter.rect_filled(grown, CornerRadius::same(9 + ring), fade(Color32::from_black_alpha(20)));
        }
        painter.rect_filled(card, CornerRadius::same(9), fade(PANEL.gamma_multiply(0.95)));
        painter.rect_stroke(card, CornerRadius::same(9), Stroke::new(1.0, fade(RULE)), egui::StrokeKind::Inside);
        // The moon: a disc with its shadow drawn over it.
        let moon = pos2(card.left() + 18.0, card.top() + 13.5);
        painter.circle_filled(moon, 6.5, fade(mark));
        painter.circle_filled(moon + vec2(2.8, -2.0), 5.4, fade(DEEP.gamma_multiply(0.6)));
        let line = card.top() + 13.0;
        painter.text(pos2(card.left() + 32.0, line), egui::Align2::LEFT_CENTER, head, FontId::proportional(12.5), fade(TEXT));
        if self.functions > 0 {
            painter.text(pos2(card.right() - 13.0, line), egui::Align2::RIGHT_CENTER, count, FontId::proportional(12.5), fade(DIM));
        }
        let track = Rect::from_min_max(pos2(card.left() + 12.0, card.bottom() - 8.0), pos2(card.right() - 12.0, card.bottom() - 5.0));
        painter.rect_filled(track, CornerRadius::same(2), fade(DEEP));
        let to = track.left() + track.width() * self.filled.unwrap_or(0.0).clamp(0.0, 1.0);
        if to > track.left() + 1.0 {
            painter.rect_filled(track.with_max_x(to), CornerRadius::same(2), fade(mark));
        }
        // A light that runs along the track says the compiler works between two steps of the count.
        if self.waiting > 0 {
            let middle = track.left() + track.width() * (time * 0.55).fract();
            for (half, alpha) in [(22.0, 26), (14.0, 40), (7.0, 60)] {
                let light = Rect::from_min_max(
                    pos2((middle - half).max(track.left()), track.top()),
                    pos2((middle + half).min(track.right()), track.bottom()),
                );
                painter.rect_filled(light, CornerRadius::same(2), fade(Color32::from_rgba_unmultiplied(255, 150, 140, alpha)));
            }
        }
    }
}

/// `n` with its thousands apart.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A picture over the game's: premultiplied `0xAARRGGBB`, a row after the other from the top.
struct Picture {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 4]>,
}

impl Picture {
    fn new(width: usize, height: usize) -> Self {
        Self { width, height, pixels: vec![[0.0; 4]; width * height] }
    }

    /// Draws a mesh of egui's over the picture, each corner's color and its place in the font's
    /// texture blended across the triangle.
    fn mesh(&mut self, mesh: &Mesh, clip: Rect, scale: f32, font: &egui::ColorImage) {
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let v = triangle.map(|n| mesh.vertices[n as usize]);
            let p = v.map(|v| v.pos * scale);
            let edge = |a: Pos2, b: Pos2, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
            let area = edge(p[0], p[1], p[2].x, p[2].y);
            if area == 0.0 {
                continue;
            }
            let bounds = Rect::from_points(&p).intersect(clip * scale);
            let across = |v: f32, most: usize| (v.max(0.0) as usize).min(most);
            // One color all over is worked out once.
            let same = (v[0].color == v[1].color && v[1].color == v[2].color && v[0].uv == v[1].uv && v[1].uv == v[2].uv).then(|| {
                let texel = sample(font, v[0].uv.x, v[0].uv.y);
                std::array::from_fn::<f32, 4, _>(|n| f32::from(v[0].color[n]) * texel[n] / 255.0)
            });
            for y in across(bounds.top().floor(), self.height)..across(bounds.bottom().ceil(), self.height) {
                let cy = y as f32 + 0.5;
                // The part of the row between the edges, a pixel more at each end.
                let (mut from, mut to) = (bounds.left(), bounds.right());
                for n in 0..3 {
                    let (a, b) = (p[(n + 1) % 3], p[(n + 2) % 3]);
                    let (at, by) = (edge(a, b, 0.0, cy) / area, (a.y - b.y) / area);
                    if by > 0.0 {
                        from = from.max(-at / by - 1.5);
                    } else if by < 0.0 {
                        to = to.min(-at / by + 1.5);
                    }
                }
                for x in across(from.floor(), self.width)..across(to.ceil(), self.width) {
                    let cx = x as f32 + 0.5;
                    let w = [edge(p[1], p[2], cx, cy) / area, edge(p[2], p[0], cx, cy) / area, edge(p[0], p[1], cx, cy) / area];
                    // An edge two triangles share is the one's it is the top or the left of.
                    let inside = (0..3).all(|n| {
                        let (a, b) = (p[(n + 1) % 3], p[(n + 2) % 3]);
                        let (dx, dy) = if area > 0.0 { (b.x - a.x, b.y - a.y) } else { (a.x - b.x, a.y - b.y) };
                        w[n] > 0.0 || (w[n] == 0.0 && (dy < 0.0 || (dy == 0.0 && dx > 0.0)))
                    });
                    if !inside {
                        continue;
                    }
                    let color = same.unwrap_or_else(|| {
                        let mix = |of: [f32; 3]| w[0] * of[0] + w[1] * of[1] + w[2] * of[2];
                        let texel = sample(font, mix(v.map(|v| v.uv.x)), mix(v.map(|v| v.uv.y)));
                        std::array::from_fn(|n| mix(v.map(|v| f32::from(v.color[n]))) * texel[n] / 255.0)
                    });
                    let under = &mut self.pixels[y * self.width + x];
                    *under = std::array::from_fn(|n| color[n] + under[n] * (1.0 - color[3]));
                }
            }
        }
    }

    fn words(&self) -> Vec<u32> {
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        self.pixels.iter().map(|&[r, g, b, a]| byte(a) << 24 | byte(r) << 16 | byte(g) << 8 | byte(b)).collect()
    }
}

/// The font's texture at `u`, `v`, between the four texels around it.
fn sample(font: &egui::ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = font.size;
    let (x, y) = ((u * width as f32 - 0.5).max(0.0), (v * height as f32 - 0.5).max(0.0));
    let (fx, fy) = (x.fract(), y.fract());
    let at = |dx: usize, dy: usize| {
        let (x, y) = ((x as usize + dx).min(width - 1), (y as usize + dy).min(height - 1));
        font.pixels[y * width + x].to_array().map(|c| f32::from(c) / 255.0)
    };
    let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
    std::array::from_fn(|n| (a[n] * (1.0 - fx) + b[n] * fx) * (1.0 - fy) + (c[n] * (1.0 - fx) + d[n] * fx) * fy)
}

/// egui with the engine's text font, and the font's texture as it is so far.
struct Painter {
    context: egui::Context,
    font: egui::ColorImage,
}

impl Painter {
    fn new() -> Self {
        let context = egui::Context::default();
        let mut fonts = FontDefinitions::default();
        if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
            fonts.font_data.insert("segoe".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".to_owned());
        }
        context.set_fonts(fonts);
        Self { context, font: egui::ColorImage::new([1, 1], vec![Color32::WHITE]) }
    }

    /// What `paint` draws on `size` points, `scale` pixels each.
    fn picture(&mut self, size: Vec2, scale: f32, mut paint: impl FnMut(&egui::Painter)) -> Picture {
        self.context.set_pixels_per_point(scale);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..egui::RawInput::default() };
        let mut output = self.context.run_ui(input, |ui| {
            let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("card"));
            paint(&ui.ctx().layer_painter(layer));
        });
        for delta in output.textures_delta.set.values().flatten() {
            let egui::ImageData::Color(image) = &delta.image;
            match delta.pos {
                None => self.font = image.as_ref().clone(),
                Some([left, top]) => {
                    for (row, from) in image.pixels.chunks_exact(image.size[0]).enumerate() {
                        let at = (top + row) * self.font.size[0] + left;
                        self.font.pixels[at..at + from.len()].copy_from_slice(from);
                    }
                }
            }
        }
        output.textures_delta.clear();
        let mut picture = Picture::new((size.x * scale).round() as usize, (size.y * scale).round() as usize);
        for shape in self.context.tessellate(output.shapes, output.pixels_per_point) {
            if let Primitive::Mesh(mesh) = &shape.primitive {
                picture.mesh(mesh, shape.clip_rect, scale, &self.font);
            }
        }
        picture
    }
}

/// Shows what each of `news` brings over the run's window, in the words beside it, on a thread of
/// its own until the run ends: a port has its compiler's, a console that also makes shaders has
/// those with their own words.
pub fn start(news: Vec<(Receiver<News>, Says)>) -> std::io::Result<()> {
    meter::watch();
    // One channel brings all of it, so the thread waits on one: each piece of news comes with
    // the number of who sent it.
    let (to, all) = std::sync::mpsc::channel();
    let mut says = Vec::new();
    for (number, (news, words)) in news.into_iter().enumerate() {
        says.push(words);
        let to = to.clone();
        std::thread::Builder::new().name("overlay news".into()).spawn(move || {
            for news in news {
                if to.send((number, news)).is_err() {
                    break;
                }
            }
        })?;
    }
    std::thread::Builder::new().name("overlay".into()).spawn(move || run(&all, &says)).map(|_| ())
}

fn run(news: &Receiver<(usize, News)>, says: &[Says]) {
    let (mut bar, mut graphs) = (Bar::new(says), Graphs::new());
    let mut compiles = true;
    loop {
        // A run that compiles nothing has only the graphs.
        if compiles {
            match news.recv_timeout(FRAME) {
                Ok(first) => std::iter::once(first).chain(news.try_iter()).for_each(|(from, news)| bar.hear(from, news)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => compiles = false,
            }
        } else {
            std::thread::sleep(FRAME);
        }
        bar.step();
        graphs.step();
    }
}

/// The bar while it is there: from the first find to a moment after the last is done with.
struct Bar {
    /// What it says of each who sends news, and which of them it says now: the one heard last
    /// that still has something with its compiler.
    cards: Vec<Card>,
    says: usize,
    painter: Painter,
    began: Instant,
    stepped: Instant,
    /// When there was last something to compile, and how much the bar is there.
    idle: Instant,
    shown: f32,
    on: Option<system::Layer>,
}

impl Bar {
    fn new(says: &[Says]) -> Self {
        let now = Instant::now();
        let cards = says.iter().map(|&says| Card { says, ..Card::default() }).collect();
        Self { cards, says: 0, painter: Painter::new(), began: now, stepped: now, idle: now, shown: 0.0, on: None }
    }

    fn hear(&mut self, from: usize, news: News) {
        if self.on.is_none() {
            self.shown = 0.0;
            self.on = system::Layer::open();
            for card in &mut self.cards {
                *card = Card { says: card.says, ..Card::default() };
            }
        }
        if self.on.is_some() {
            self.cards[from].hear(news);
            self.says = from;
            self.idle = Instant::now();
        }
    }

    fn step(&mut self) {
        // News may come faster than the bar is drawn.
        if self.stepped.elapsed() < FRAME / 2 {
            return;
        }
        let step = self.stepped.elapsed().min(FRAME * 2).as_secs_f32() / FADES;
        self.stepped = Instant::now();
        let Some(layer) = &mut self.on else { return };
        // One that is done gives the bar to another that is not.
        if self.cards[self.says].waiting == 0 {
            self.says = self.cards.iter().position(|card| card.waiting > 0).unwrap_or(self.says);
        }
        let card = &mut self.cards[self.says];
        // It stays as long as there is anything to compile.
        if card.waiting > 0 {
            self.idle = Instant::now();
        }
        let mut gone = !card.speaks() && card.waiting == 0;
        if card.speaks() {
            card.step();
            self.shown = if self.idle.elapsed() < STAYS { (self.shown + step).min(1.0) } else { self.shown - step };
            let place = layer.place().filter(|_| self.shown > 0.0);
            gone = place.is_none();
            if let Some(place) = place {
                let time = self.began.elapsed().as_secs_f32();
                let picture = self.painter.picture(SIZE, place.scale, |painter| card.paint(painter, self.shown, time));
                let left = (place.width - picture.width as i32) / 2;
                layer.show(&place, (left, 6), &picture.words(), picture.width, picture.height);
            }
        }
        if gone {
            self.on = None;
        }
    }
}

/// The graphs at the picture's corner.
struct Graphs {
    painter: Painter,
    drawn: Instant,
    layer: Option<system::Layer>,
}

impl Graphs {
    fn new() -> Self {
        Self { painter: Painter::new(), drawn: Instant::now(), layer: None }
    }

    fn step(&mut self) {
        let mode = meter::mode();
        if mode == Mode::None {
            self.layer = None;
            return;
        }
        if self.drawn.elapsed() < GRAPHS {
            return;
        }
        self.drawn = Instant::now();
        let readings = meter::readings();
        if readings.is_empty() {
            return;
        }
        if self.layer.is_none() {
            self.layer = system::Layer::open();
        }
        let Some(layer) = &self.layer else { return };
        let Some(place) = layer.place() else {
            self.layer = None;
            return;
        };
        if place.width <= 0 || place.height <= 0 {
            return;
        }
        let rows = meter::shown().map_or_else(Vec::new, |console| (console.rows)(&readings));
        let meters = meters::Meters { mode, readings, rows };
        let size = meters.size();
        // Beside the bar where there is room for both, else under it.
        let (width, height) = (place.width as f32 / place.scale, place.height as f32 / place.scale);
        let top = if width < SIZE.x + 2.0 * (size.x + CORNER) { SIZE.y + CORNER } else { CORNER };
        // A small window has them smaller, to a size that can still be read.
        let fits = ((height - top - CORNER) / size.y).clamp(0.55, 1.0);
        let picture = self.painter.picture(size, place.scale * fits, |painter| meters.paint(painter));
        let at = ((CORNER * place.scale) as i32, (top * place.scale) as i32);
        layer.show(&place, at, &picture.words(), picture.width, picture.height);
    }
}

/// The layered window, on the system's own calls.
mod system {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Area {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct Blend {
        operation: u8,
        flags: u8,
        alpha: u8,
        format: u8,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Message {
        window: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        point: Point,
        private: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct BitmapHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bits: u16,
        compression: u32,
        image_size: u32,
        x_per_meter: i32,
        y_per_meter: i32,
        colours_used: u32,
        colours_important: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateWindowExW(
            ex_style: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            parameter: *const c_void,
        ) -> isize;
        fn DestroyWindow(window: isize) -> i32;
        fn ShowWindow(window: isize, command: i32) -> i32;
        fn GetClientRect(window: isize, area: *mut Area) -> i32;
        fn ClientToScreen(window: isize, point: *mut Point) -> i32;
        fn IsIconic(window: isize) -> i32;
        fn GetDpiForWindow(window: isize) -> u32;
        fn PeekMessageW(message: *mut Message, window: isize, min: u32, max: u32, remove: u32) -> i32;
        fn DispatchMessageW(message: *const Message) -> isize;
        fn UpdateLayeredWindow(
            window: isize,
            screen: isize,
            place: *const Point,
            size: *const Point,
            source: isize,
            from: *const Point,
            key: u32,
            blend: *const Blend,
            flags: u32,
        ) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(context: isize) -> isize;
        fn DeleteDC(context: isize) -> i32;
        fn CreateDIBSection(
            context: isize,
            header: *const BitmapHeader,
            usage: u32,
            bits: *mut *mut u32,
            section: isize,
            offset: u32,
        ) -> isize;
        fn SelectObject(context: isize, object: isize) -> isize;
        fn DeleteObject(object: isize) -> i32;
    }

    const LAYERED: u32 = 0x0008_0000;
    const TRANSPARENT: u32 = 0x20;
    const TOOL: u32 = 0x80;
    const NO_ACTIVATE: u32 = 0x0800_0000;
    const POPUP: u32 = 0x8000_0000;

    /// Where the game's picture is on the screen, in pixels, `scale` of them a point.
    pub(super) struct Place {
        pub(super) left: i32,
        pub(super) top: i32,
        pub(super) width: i32,
        pub(super) height: i32,
        minimized: bool,
        pub(super) scale: f32,
    }

    pub(super) struct Layer {
        window: isize,
        game: isize,
    }

    impl Layer {
        /// A layered window the game's owns, which keeps it above the game's and closes it with it.
        pub(super) fn open() -> Option<Self> {
            let game = ra_asm_platform::window::handle()?;
            let class: Vec<u16> = "Static\0".encode_utf16().collect();
            // SAFETY: the class is the system's own, and its name outlives the call.
            let window = unsafe {
                CreateWindowExW(
                    LAYERED | TRANSPARENT | TOOL | NO_ACTIVATE,
                    class.as_ptr(),
                    std::ptr::null(),
                    POPUP,
                    0,
                    0,
                    1,
                    1,
                    game,
                    0,
                    0,
                    std::ptr::null(),
                )
            };
            (window != 0).then_some(Self { window, game })
        }

        /// Where the game's picture is now; `None` once its window is gone.
        pub(super) fn place(&self) -> Option<Place> {
            let mut message = Message::default();
            let mut area = Area::default();
            let mut corner = Point::default();
            // SAFETY: the calls fill locals.
            unsafe {
                while PeekMessageW(&raw mut message, self.window, 0, 0, 1) != 0 {
                    DispatchMessageW(&raw const message);
                }
                if GetClientRect(self.game, &raw mut area) == 0 || ClientToScreen(self.game, &raw mut corner) == 0 {
                    return None;
                }
                let scale = (GetDpiForWindow(self.game).max(96) as f32 / 96.0).clamp(1.0, 4.0);
                Some(Place {
                    left: corner.x,
                    top: corner.y,
                    width: area.right,
                    height: area.bottom,
                    minimized: IsIconic(self.game) != 0,
                    scale,
                })
            }
        }

        /// Shows `pixels`, premultiplied, `width` by `height`, with their corner at `left`, `top`
        /// of the game's picture.
        pub(super) fn show(&self, place: &Place, (left, top): (i32, i32), pixels: &[u32], width: usize, height: usize) {
            let header = BitmapHeader {
                size: size_of::<BitmapHeader>() as u32,
                width: width as i32,
                height: -(height as i32),
                planes: 1,
                bits: 32,
                ..BitmapHeader::default()
            };
            let at = Point { x: place.left + left, y: place.top + top };
            let size = Point { x: width as i32, y: height as i32 };
            let blend = Blend { operation: 0, flags: 0, alpha: 255, format: 1 };
            // SAFETY: the section holds `width * height` words, as its header says, and each object
            // made here is deleted here.
            unsafe {
                let context = CreateCompatibleDC(0);
                let mut bits = std::ptr::null_mut();
                let bitmap = CreateDIBSection(context, &raw const header, 0, &raw mut bits, 0, 0);
                if bitmap != 0 && !bits.is_null() {
                    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits, pixels.len().min(width * height));
                    let before = SelectObject(context, bitmap);
                    let origin = Point::default();
                    UpdateLayeredWindow(self.window, 0, &raw const at, &raw const size, context, &raw const origin, 0, &raw const blend, 2);
                    SelectObject(context, before);
                }
                DeleteObject(bitmap);
                DeleteDC(context);
                // Shown without the focus, or hidden while the game is.
                ShowWindow(self.window, if place.minimized { 0 } else { 8 });
            }
        }
    }

    impl Drop for Layer {
        fn drop(&mut self) {
            // SAFETY: the window is this value's own, made on this thread.
            unsafe {
                DestroyWindow(self.window);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ra_asm_platform::meter::{Mode, Reading, Row};

    use super::meters::Meters;
    use super::{Card, News, Painter, Picture, SHADERS, SIZE};

    /// With `var=<file>` in the environment, the pictures' words are written there.
    fn keep(var: &str, pictures: &[&[u32]]) {
        if let Some(path) = std::env::var_os(var) {
            let bytes: Vec<u8> = pictures.iter().flat_map(|words| words.iter()).flat_map(|w| w.to_le_bytes()).collect();
            std::fs::write(path, bytes).unwrap();
        }
    }

    /// The bar is drawn: its middle covers the game, its corners leave it, more of it is filled as
    /// more is compiled, and one that has not come yet draws nothing.
    #[test]
    fn the_bar_covers_its_middle_and_fills_as_functions_are_compiled() {
        let mut painter = Painter::new();
        let mut card = Card::default();
        card.hear(News::Found);
        card.hear(News::Program { compiled: 612, all: 1938 });
        let mut picture = |card: &mut Card, opacity: f32| -> Picture {
            (0..60).for_each(|_| card.step());
            painter.picture(SIZE, 2.0, |painter| card.paint(painter, opacity, 1.5))
        };
        let first = picture(&mut card, 1.0);
        assert_eq!((first.width, first.height), ((SIZE.x * 2.0) as usize, (SIZE.y * 2.0) as usize));
        let words = first.words();
        let alpha = |x: usize, y: usize| words[y * first.width + x] >> 24;
        assert!(alpha(first.width / 2, first.height / 2) > 230);
        assert_eq!(alpha(0, 0), 0);
        assert!(words.iter().any(|w| (w >> 8) & 0xff > 180), "no text was drawn");
        let red = |words: &[u32]| words.iter().filter(|&&w| (w >> 16) & 0xff > 200 && (w >> 8) & 0xff < 80).count();
        card.hear(News::Program { compiled: 1812, all: 1938 });
        let more = picture(&mut card, 1.0).words();
        assert!(red(&more) > red(&words), "the bar did not fill");
        card.hear(News::Program { compiled: 1938, all: 1938 });
        card.hear(News::Over);
        let after = picture(&mut card, 1.0).words();
        keep("RA_CARD", &[&words, &more, &after]);
        assert!(picture(&mut card, 0.0).words().iter().all(|w| w >> 24 == 0));
    }

    /// A few functions more of a program the run has most of: the bar counts them all.
    #[test]
    fn the_bar_counts_the_whole_program_until_nothing_is_left() {
        let mut card = Card::default();
        card.hear(News::Found);
        assert!(!card.speaks(), "it is not known yet whether the run has it");
        card.hear(News::Program { compiled: 2059, all: 2064 });
        card.hear(News::Found);
        assert_eq!((card.words().0, card.words().1.as_str()), ("Compiling new code", "2,059 / 2,064"));
        card.step();
        assert!(card.filled.is_some_and(|filled| filled > 0.99), "it starts at what the run had");
        card.hear(News::Program { compiled: 2064, all: 2064 });
        card.hear(News::Over);
        assert_eq!(card.words().0, "Compiling new code", "the second is not over");
        card.hear(News::Over);
        assert_eq!((card.words().0, card.words().1.as_str()), ("New code runs natively", "2,064 / 2,064"));
    }

    /// A console that compiles shaders as it draws has the bar in its own words, with the count of
    /// those made in the run, and its parts' rows under the frames' graph.
    #[test]
    fn a_console_that_makes_shaders_has_the_bar_in_its_words_and_its_parts_graphed() {
        use ra_asm_platform::ps3::meters;
        let mut card = Card { says: SHADERS, ..Card::default() };
        card.hear(News::Found);
        assert!(!card.speaks(), "nothing is counted yet");
        card.hear(News::Program { compiled: 4, all: 5 });
        assert!(card.speaks());
        assert_eq!((card.words().0, card.words().1.as_str()), ("Compiling shaders", "4 / 5"));
        card.hear(News::Program { compiled: 5, all: 5 });
        card.hear(News::Over);
        assert_eq!((card.words().0, card.words().1.as_str()), ("Shaders compiled", "5 / 5"));
        card.hear(News::Found);
        card.hear(News::Failed);
        assert_eq!(card.words().0, "A shader did not compile");
        let mut painter = Painter::new();
        card.step();
        let bar = painter.picture(SIZE, 1.0, |painter| card.paint(painter, 1.0, 0.5));
        let (middle, bar) = (bar.height / 2 * bar.width + bar.width / 2, bar.words());
        assert!(bar[middle] >> 24 > 230 && bar.iter().any(|w| (w >> 8) & 0xff > 180), "the bar or its text is not drawn");

        let mut reading = Reading { every: 16.7, took: 12.0, had: 16.7, flipped: true, ..Reading::default() };
        (reading.counts[meters::ROOM], reading.counts[meters::PPU_RAN]) = (8_333_333, 5_000_000);
        (reading.counts[meters::TRIANGLES], reading.counts[meters::PERIODS]) = (12_400, 6);
        let readings = vec![reading; 200];
        let rows = (meters::CONSOLE.rows)(&readings);
        assert_eq!(rows.iter().map(|row| row.name).collect::<Vec<_>>(), ["PPU", "RSX", "SPU", "Sound"]);
        let mut sizes = Vec::new();
        for mode in [Mode::Graphs, Mode::Detailed] {
            let graphs = Meters { mode, readings: readings.clone(), rows: rows.clone() };
            let size = graphs.size();
            let picture = painter.picture(size, 1.0, |painter| graphs.paint(painter));
            assert_eq!((picture.width, picture.height), (size.x as usize, size.y as usize));
            let words = picture.words();
            assert!(words.iter().filter(|&&w| w >> 24 > 200).count() > words.len() * 3 / 4, "{mode:?}");
            // The main processor's graph is at three fifths, in the accent's red.
            assert!(words.iter().filter(|&&w| (w >> 16) & 0xff > 200 && (w >> 8) & 0xff < 80).count() > 100, "{mode:?}");
            sizes.push(size.y);
        }
        assert!(sizes[0] < sizes[1], "the details take more room: {sizes:?}");
    }

    /// The graphs in both modes: they fill the size they say, and a late frame stands out.
    #[test]
    fn the_graphs_are_drawn_in_both_modes_with_a_late_frame_marked() {
        let mut painter = Painter::new();
        let readings: Vec<Reading> = (0..600u16)
            .map(|n| {
                let took = 7.0 + 2.0 * (f32::from(n) / 9.0).sin();
                Reading { every: 16.7, took, had: 16.7, parts: [2.1, 0.8, 9.9, 0.2], flipped: n % 2 == 0, ..Reading::default() }
            })
            .collect();
        let row = |name| Row {
            name,
            value: "71%".to_owned(),
            details: vec!["~402k / 564k cycles".to_owned(), "5.1 ms here".to_owned(), "9.1k interpreted".to_owned()],
            history: (0..120u8).map(|n| 0.5 + 0.4 * (f32::from(n) / 7.0).sin()).collect(),
        };
        let rows: Vec<Row> = ["CPU", "GPU", "GTE", "SPU", "MDEC", "CD-ROM", "DMA"].map(row).to_vec();
        let mut late = readings.clone();
        late[590].took = 25.0;
        let yellow = |words: &[u32]| words.iter().filter(|&&w| (w >> 16) & 0xff > 200 && (w >> 8) & 0xff > 170 && w & 0xff < 130).count();
        for (mode, name) in [(Mode::Graphs, "RA_GRAPHS"), (Mode::Detailed, "RA_DETAILS")] {
            let mut draw = |readings: &[Reading]| {
                let meters = Meters { mode, readings: readings.to_vec(), rows: rows.clone() };
                let size = meters.size();
                let picture = painter.picture(size, 2.0, |painter| meters.paint(painter));
                assert_eq!((picture.width, picture.height), ((size.x * 2.0) as usize, (size.y * 2.0) as usize));
                picture.words()
            };
            let (steady, one_late) = (draw(&readings), draw(&late));
            assert!(steady.iter().filter(|&&w| w >> 24 > 200).count() > steady.len() * 3 / 4, "{mode:?}");
            assert!(yellow(&one_late) > yellow(&steady), "{mode:?}");
            keep(name, &[&one_late]);
        }
    }
}
