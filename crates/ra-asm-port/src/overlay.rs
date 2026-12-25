//! The bar over the top of a port's window that says code was found and is being compiled, and
//! how far along that is. It is a window of its own, layered over the game's and moved with it,
//! which takes no click and no key: egui lays it out and tessellates it on a thread behind the
//! run, and the triangles are drawn here into the picture Windows composes, so nothing of the
//! game's own drawing waits.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use egui::epaint::{Mesh, Primitive};
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect, Stroke, Vec2, pos2, vec2};

use crate::late::News;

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

/// What the bar says.
#[derive(Default)]
struct Card {
    /// The finds with the compiler or waiting for it.
    waiting: usize,
    /// The functions to compile since the bar came, and those that are.
    functions: usize,
    compiled: usize,
    /// The last find did not compile.
    failed: bool,
    /// How much of the bar is filled, which follows the count smoothly.
    filled: f32,
}

impl Card {
    fn hear(&mut self, news: News) {
        match news {
            News::Found => self.waiting += 1,
            News::Functions(functions) => self.functions += functions,
            News::Compiled(functions) => self.compiled += functions,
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
        let to = if self.functions == 0 { 0.0 } else { self.compiled as f32 / self.functions as f32 };
        self.filled += (to - self.filled) * 0.22;
    }

    /// What is going on, how far along it is, and the color of both.
    fn words(&self) -> (&'static str, String, Color32) {
        let count = format!("{} / {}", grouped(self.compiled), grouped(self.functions));
        if self.waiting > 0 {
            ("Compiling new code", count, ACCENT)
        } else if self.failed {
            ("Not compiled, still interpreted", count, WARN)
        } else {
            ("New code runs natively", count, ONLINE)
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
        let to = track.left() + track.width() * self.filled.clamp(0.0, 1.0);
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

/// The bar's picture: premultiplied `0xAARRGGBB`, a row after the other from the top.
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
            for y in across(bounds.top().floor(), self.height)..across(bounds.bottom().ceil(), self.height) {
                for x in across(bounds.left().floor(), self.width)..across(bounds.right().ceil(), self.width) {
                    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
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
                    let mix = |of: [f32; 3]| w[0] * of[0] + w[1] * of[1] + w[2] * of[2];
                    let texel = sample(font, mix(v.map(|v| v.uv.x)), mix(v.map(|v| v.uv.y)));
                    let color: [f32; 4] = std::array::from_fn(|n| mix(v.map(|v| f32::from(v.color[n]))) * texel[n] / 255.0);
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

    fn picture(&mut self, card: &Card, opacity: f32, time: f32, scale: f32) -> Picture {
        self.context.set_pixels_per_point(scale);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)), ..egui::RawInput::default() };
        let mut output = self.context.run_ui(input, |ui| {
            let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("card"));
            card.paint(&ui.ctx().layer_painter(layer), opacity, time);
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
        let mut picture = Picture::new((SIZE.x * scale).round() as usize, (SIZE.y * scale).round() as usize);
        for shape in self.context.tessellate(output.shapes, output.pixels_per_point) {
            if let Primitive::Mesh(mesh) = &shape.primitive {
                picture.mesh(mesh, shape.clip_rect, scale, &self.font);
            }
        }
        picture
    }
}

/// Shows what `news` brings over the port's window, on a thread of its own, until the run ends.
pub(crate) fn start(news: Receiver<News>) -> std::io::Result<()> {
    std::thread::Builder::new().name("overlay".into()).spawn(move || run(&news)).map(|_| ())
}

fn run(news: &Receiver<News>) {
    let started = Instant::now();
    let mut painter = Painter::new();
    // Nothing is on screen between two bars, and the thread sleeps.
    while let Ok(first) = news.recv() {
        let mut card = Card::default();
        card.hear(first);
        let Some(window) = system::Layer::open() else { continue };
        let (mut shown, mut idle) = (0.0f32, Instant::now());
        loop {
            match news.recv_timeout(FRAME) {
                Ok(more) => {
                    card.hear(more);
                    idle = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // It stays as long as there is anything to compile.
            if card.waiting > 0 {
                idle = Instant::now();
            }
            if !card.speaks() {
                if card.waiting == 0 {
                    break;
                }
                continue;
            }
            card.step();
            let step = FRAME.as_secs_f32() / FADES;
            shown = if idle.elapsed() < STAYS { (shown + step).min(1.0) } else { shown - step };
            if shown <= 0.0 {
                break;
            }
            let Some(place) = window.place() else { break };
            let picture = painter.picture(&card, shown, started.elapsed().as_secs_f32(), place.scale);
            window.show(&place, &picture.words(), picture.width, picture.height);
        }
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

    /// Where the card goes on the screen: over the game's picture, at its top and middle.
    pub(super) struct Place {
        middle: i32,
        top: i32,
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

        /// Where the bar goes now; `None` once the game's window is gone.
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
                Some(Place { middle: corner.x + area.right / 2, top: corner.y + 6, minimized: IsIconic(self.game) != 0, scale })
            }
        }

        /// Shows `pixels`, premultiplied, `width` by `height`.
        pub(super) fn show(&self, place: &Place, pixels: &[u32], width: usize, height: usize) {
            let header = BitmapHeader {
                size: size_of::<BitmapHeader>() as u32,
                width: width as i32,
                height: -(height as i32),
                planes: 1,
                bits: 32,
                ..BitmapHeader::default()
            };
            let at = Point { x: place.middle - width as i32 / 2, y: place.top };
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
    use super::{Card, News, Painter, SIZE};

    /// The bar is drawn: its middle covers the game, its corners leave it, more of it is filled as
    /// more is compiled, and one that has not come yet draws nothing. With `RA_CARD=<file>` its
    /// pictures are written there.
    #[test]
    fn the_bar_covers_its_middle_and_fills_as_functions_are_compiled() {
        let mut painter = Painter::new();
        let mut card = Card::default();
        card.hear(News::Found);
        card.hear(News::Functions(1938));
        card.hear(News::Compiled(612));
        let mut picture = |card: &mut Card, opacity: f32| {
            (0..60).for_each(|_| card.step());
            painter.picture(card, opacity, 1.5, 2.0)
        };
        let first = picture(&mut card, 1.0);
        assert_eq!((first.width, first.height), ((SIZE.x * 2.0) as usize, (SIZE.y * 2.0) as usize));
        let words = first.words();
        let alpha = |x: usize, y: usize| words[y * first.width + x] >> 24;
        assert!(alpha(first.width / 2, first.height / 2) > 230);
        assert_eq!(alpha(0, 0), 0);
        assert!(words.iter().any(|w| (w >> 8) & 0xff > 180), "no text was drawn");
        let red = |words: &[u32]| words.iter().filter(|&&w| (w >> 16) & 0xff > 200 && (w >> 8) & 0xff < 80).count();
        card.hear(News::Compiled(1200));
        let more = picture(&mut card, 1.0).words();
        assert!(red(&more) > red(&words), "the bar did not fill");
        card.hear(News::Compiled(126));
        card.hear(News::Over);
        let after = picture(&mut card, 1.0).words();
        if let Some(path) = std::env::var_os("RA_CARD") {
            let bytes: Vec<u8> = words.iter().chain(&more).chain(&after).flat_map(|w| w.to_le_bytes()).collect();
            std::fs::write(path, bytes).unwrap();
        }
        assert!(picture(&mut card, 0.0).words().iter().all(|w| w >> 24 == 0));
    }

    #[test]
    fn the_bar_counts_what_is_compiled_until_nothing_is_left() {
        let mut card = Card::default();
        card.hear(News::Found);
        assert!(!card.speaks(), "it is not known yet whether the run has it");
        card.hear(News::Functions(1500));
        card.hear(News::Found);
        card.hear(News::Compiled(1000));
        assert_eq!((card.words().0, card.words().1.as_str()), ("Compiling new code", "1,000 / 1,500"));
        card.hear(News::Compiled(500));
        card.hear(News::Over);
        assert_eq!(card.words().0, "Compiling new code", "the second is not over");
        card.hear(News::Over);
        assert_eq!((card.words().0, card.words().1.as_str()), ("New code runs natively", "1,500 / 1,500"));
    }
}
