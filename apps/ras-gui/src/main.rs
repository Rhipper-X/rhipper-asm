//! The Rhipper Asm window: a title (a Windows program, a PS1 disc, program or BIOS, another
//! console's program) opened, described, run from its IR and recompiled into a program of this
//! machine. The work is `ras`'s, a child process each time (see [`engine`]); the look is the
//! Rhipper Agent's.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cover;
mod engine;
mod fonts;
mod log;
mod settings;
mod theme;
mod title;
mod widgets;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{Align, Color32, FontId, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, TextStyle, Ui};

use crate::engine::{From, Job, State};
use crate::settings::{PS2_SCALES, SCALES, Settings};
use crate::title::{Function, Kind, Port, Title};

/// The frames a preview runs: enough for a program to draw its first picture.
const PREVIEW_FRAMES: u32 = 90;
/// The same through a BIOS ROM, whose own opening comes first.
const PREVIEW_BIOS_FRAMES: u32 = 600;

fn main() -> eframe::Result<()> {
    let icon = image::load_from_memory(include_bytes!("../assets/icon.png")).ok().map(|img| {
        let rgba = img.to_rgba8();
        egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
    });
    let mut viewport =
        egui::ViewportBuilder::default().with_inner_size([1320.0, 860.0]).with_min_inner_size([900.0, 580.0]).with_title("Rhipper Asm");
    if let Some(icon) = icon {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let given = std::env::args_os().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Rhipper Asm", options, Box::new(move |cc| Ok(Box::new(App::new(cc, given)))))
}

/// An answer with the number of the title it is of.
type Numbered = (u64, Answer);

/// What a thread of the window found. Each answer names the title it is of, by the count of the
/// titles opened: an answer that comes after another title was opened is dropped.
enum Answer {
    Title(Result<Title, String>),
    Functions(Result<Vec<Function>, String>),
    Code(String, Result<String, String>),
    Cover(Option<egui::ColorImage>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Functions,
    Imports,
    Sections,
}

/// What the running job is, which decides what its end means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    Run,
    Recompile,
    RunPort,
    Export,
}

/// A list that is asked for once and comes later.
enum Late<T> {
    Unasked,
    Asked,
    Here(T),
    Failed(String),
}

struct App {
    ras: Option<PathBuf>,
    settings: Settings,
    ports: PathBuf,
    answers: (Sender<Numbered>, Receiver<Numbered>),
    /// How many titles were opened: the name of the one that is open.
    serial: u64,
    /// The title being read, or open.
    path: Option<PathBuf>,
    title: Late<Title>,
    functions: Late<Vec<Function>>,
    picture: Option<egui::TextureHandle>,
    /// The cover of a disc's box.
    cover: Late<egui::TextureHandle>,
    preview: Option<Preview>,
    /// The function shown at the right, by address, and its code.
    code: Option<(String, Late<String>)>,
    tab: Tab,
    filter: String,
    job: Option<(Work, Port, Job)>,
    /// Whether the job's end was acted on.
    ended: bool,
    /// Whether the console shows the engine's lines too, or the title's and its BIOS's alone.
    engine_lines: bool,
    /// Whether the open title has a recompiled program that is current.
    built: bool,
    /// Whether that program was made before there was a resolution to choose.
    fixed_scale: bool,
    /// What the page says of the open title's runs of its port: how much of the last was compiled.
    runs: Option<String>,
    /// What went wrong outside a job, shown until the next thing done.
    fault: Option<String>,
}

/// The color a kind of title wears.
fn kind_color(kind: Kind) -> Color32 {
    theme::lane(match kind {
        Kind::Ps1Disc => 0,
        Kind::Ps1Program => 1,
        Kind::Ps1Bios | Kind::Ps2Bios => 2,
        Kind::Ps2Disc => 3,
        Kind::Console => 4,
        Kind::Windows => 6,
        Kind::Library => 7,
        Kind::Other => 8,
    })
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// Opens a directory in the system's file browser.
fn browse(dir: &Path) -> std::io::Result<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(dir).spawn().map(drop)
}

/// The title's first frames, run without a window: the picture card shows the newest while it goes.
struct Preview {
    job: Job,
    /// Where the run writes its frames. Each is deleted once a newer one was read.
    dir: PathBuf,
    read: Instant,
    /// Whether the last frame of an ended run was read.
    ended: bool,
}

impl Preview {
    /// The newest frame that is whole, a few times a second; `None` when there is no new one.
    fn newest(&mut self) -> Option<egui::ColorImage> {
        if self.ended || self.read.elapsed() < Duration::from_millis(200) {
            return None;
        }
        self.read = Instant::now();
        self.ended = self.job.state() != State::Running;
        let mut frames: Vec<PathBuf> = std::fs::read_dir(&self.dir).ok()?.flatten().map(|f| f.path()).collect();
        frames.sort();
        // the last one may still be being written
        let keep = usize::from(!self.ended);
        let older = frames.len().checked_sub(keep + 1)?;
        let picture = image::open(&frames[older]).ok().map(|picture| {
            let rgba = picture.to_rgba8();
            egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
        });
        for frame in &frames[..=older] {
            let _ = std::fs::remove_file(frame);
        }
        picture
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.job.end();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, given: Option<PathBuf>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        fonts::install(&cc.egui_ctx);
        let settings = Settings::load();
        theme::set(theme::by_name(&settings.theme).unwrap_or(theme::BLOOD_MOON));
        cc.egui_ctx.all_styles_mut(|style| {
            style.visuals = theme::visuals();
            style.text_styles.insert(TextStyle::Body, FontId::proportional(14.5));
            style.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
            style.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
            style.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
            style.text_styles.insert(TextStyle::Heading, FontId::proportional(24.0));
            style.spacing.item_spacing = egui::vec2(8.0, 5.0);
            style.spacing.button_padding = egui::vec2(10.0, 4.0);
        });
        let mut app = Self {
            ras: engine::find(),
            settings,
            ports: settings::ports(),
            answers: channel(),
            serial: 0,
            path: None,
            title: Late::Unasked,
            functions: Late::Unasked,
            picture: None,
            cover: Late::Unasked,
            preview: None,
            code: None,
            tab: Tab::Overview,
            filter: String::new(),
            job: None,
            ended: true,
            engine_lines: false,
            built: false,
            fixed_scale: false,
            runs: None,
            fault: None,
        };
        if let Some(path) = given {
            app.open(&cc.egui_ctx, &path);
        }
        app
    }

    /// Runs `work` on a thread; its answer comes back to the title that is open now.
    fn ask(&self, ctx: &egui::Context, work: impl FnOnce() -> Answer + Send + 'static) {
        let (answers, serial, ctx) = (self.answers.0.clone(), self.serial, ctx.clone());
        std::thread::spawn(move || {
            let _ = answers.send((serial, work()));
            ctx.request_repaint();
        });
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save() {
            self.fault = Some(format!("the window's settings were not kept: {e}"));
        }
    }

    /// Whether a job is at work: another cannot start, and its title stays open.
    fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|(.., job)| job.state() == State::Running)
    }

    fn open(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(ras) = self.ras.clone() else { return };
        if self.busy() {
            self.fault = Some("stop the running job before you open another title".to_owned());
            return;
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        self.serial += 1;
        self.path = Some(path.clone());
        self.title = Late::Asked;
        self.functions = Late::Unasked;
        self.picture = None;
        self.cover = Late::Unasked;
        self.preview = None;
        self.code = None;
        self.job = None;
        self.built = false;
        self.fixed_scale = false;
        self.runs = None;
        self.fault = None;
        self.filter.clear();
        self.tab = Tab::Overview;
        self.ask(ctx, move || Answer::Title(Title::read(&ras, &path).map_err(|e| format!("{e:#}"))));
    }

    fn pick(&mut self, ctx: &egui::Context) {
        let titles = ["exe", "dll", "bin", "cue", "chd", "iso", "img", "elf", "prx", "z64", "n64", "rom", "xbe"];
        let dialog = rfd::FileDialog::new().set_title("Open a title").add_filter("Programs, BIOS ROMs and discs", &titles);
        if let Some(path) = dialog.add_filter("Every file", &["*"]).pick_file() {
            self.open(ctx, &path);
        }
    }

    /// Whether the title open is a PS2's, whose BIOS is another.
    fn is_ps2(&self) -> bool {
        matches!(&self.title, Late::Here(title) if title.kind.is_ps2())
    }

    fn pick_bios(&mut self) {
        let title = if self.is_ps2() { "The PS2 BIOS ROM" } else { "The PS1 BIOS ROM" };
        let dialog = rfd::FileDialog::new().set_title(title).add_filter("BIOS ROMs", &["bin", "rom"]);
        if let Some(path) = dialog.pick_file() {
            self.set_bios(path);
        }
    }

    /// Has the titles of the open one's console boot through the ROM at `path`.
    fn set_bios(&mut self, path: PathBuf) {
        if self.is_ps2() {
            self.settings.ps2_bios = Some(path);
        } else {
            self.settings.bios = Some(path);
            self.settings.use_bios = true;
        }
        self.preview = None;
        self.save();
    }

    /// The BIOS the open title boots through: the PS1's when one is chosen and on, the PS2's when
    /// one is chosen.
    fn bios(&self) -> Option<PathBuf> {
        if self.is_ps2() {
            return self.settings.ps2_bios.clone();
        }
        self.settings.bios.clone().filter(|_| self.settings.use_bios)
    }

    fn hear(&mut self, ctx: &egui::Context) {
        while let Ok((serial, answer)) = self.answers.1.try_recv() {
            if serial != self.serial {
                continue;
            }
            match answer {
                Answer::Title(Ok(title)) => {
                    self.settings.opened(&title.path);
                    self.save();
                    let port = title.port(&self.ports);
                    self.built = port.is_built(&title);
                    let name = if title.kind.is_ps2() { ra_asm_platform::ps2::SCALE } else { ra_asm_platform::psx::SCALE };
                    self.fixed_scale = self.built && title.kind.has_scale() && !port.knows(name);
                    self.runs = port.runs();
                    if let Some(serial) = title.serial.clone() {
                        let second = title.kind.is_ps2();
                        self.cover = Late::Asked;
                        self.ask(ctx, move || Answer::Cover(cover::of(&serial, second)));
                    }
                    self.title = Late::Here(title);
                }
                Answer::Cover(Some(cover)) => {
                    self.cover = Late::Here(ctx.load_texture("cover", cover, egui::TextureOptions::LINEAR));
                }
                Answer::Cover(None) => self.cover = Late::Failed("No cover found".to_owned()),
                Answer::Title(Err(e)) => self.title = Late::Failed(e),
                Answer::Functions(found) => self.functions = found.map_or_else(Late::Failed, Late::Here),
                Answer::Code(address, found) => {
                    if let Some((shown, code)) = &mut self.code
                        && *shown == address
                    {
                        *code = found.map_or_else(Late::Failed, Late::Here);
                    }
                }
            }
        }
        if let Some(picture) = self.preview.as_mut().and_then(Preview::newest) {
            self.picture = Some(ctx.load_texture("preview", picture, egui::TextureOptions::NEAREST));
        }
        // a recompile counts once it ended well
        if !self.ended
            && let Some((work, port, job)) = &self.job
            && job.state() != State::Running
        {
            self.ended = true;
            if *work == Work::Recompile && job.state() == State::Done {
                match port.finish() {
                    Ok(()) => (self.built, self.fixed_scale) = (true, false),
                    Err(e) => self.fault = Some(format!("{e:#}")),
                }
            }
            if *work == Work::Export
                && job.state() == State::Done
                && let Err(e) = browse(&port.exported(&self.ports))
            {
                self.fault = Some(format!("cannot open the export: {e}"));
            }
            // what a run of the port found is kept for the next recompile
            if *work == Work::RunPort {
                let said = job.lines(|lines| lines.iter().rev().find_map(|(_, line)| title::compiled_line(line).map(str::to_owned)));
                if let Err(e) = port.keep_run(said.as_deref()) {
                    self.fault = Some(format!("{e:#}"));
                }
                self.runs = port.runs();
            }
        }
    }

    fn start(&mut self, work: Work) {
        let (Some(ras), Late::Here(title)) = (&self.ras, &self.title) else { return };
        let bios = self.bios();
        let port = title.port(&self.ports);
        let (name, steps) = match work {
            Work::Run => ("Run from IR", vec![title.run(ras, bios.as_deref())]),
            Work::Recompile => {
                // a run whose end the window did not see still counts
                if let Err(e) = port.prepare(title).and_then(|()| port.keep_run(None)) {
                    self.fault = Some(format!("{e:#}"));
                    return;
                }
                self.built = false;
                ("Recompile", title.recompile(ras, bios.as_deref(), &port))
            }
            Work::RunPort => ("Run recompiled", vec![title.run_port(ras, &port)]),
            Work::Export => ("Export", vec![title.export(ras, bios.as_deref(), &port, &port.exported(&self.ports))]),
        };
        let runs = matches!(work, Work::Run | Work::RunPort) && title.kind.has_scale();
        let environment = if runs { self.settings.options(&title.path).environment(title.kind.is_ps2()) } else { Vec::new() };
        self.fault = None;
        self.ended = false;
        self.job = Some((work, port, Job::start_in(name, steps, environment)));
    }

    fn start_preview(&mut self) {
        let (Some(ras), Late::Here(title)) = (&self.ras, &self.title) else { return };
        let bios = self.bios().filter(|_| title.kind.takes_bios());
        let frames =
            if bios.is_some() || title.kind == Kind::Ps1Bios || title.kind.is_ps2() { PREVIEW_BIOS_FRAMES } else { PREVIEW_FRAMES };
        // the last preview ends, and its directory goes, before this one's is made
        self.preview = None;
        let dir = std::env::temp_dir().join(format!("rhipper-asm-preview-{}", std::process::id()));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.fault = Some(format!("cannot make {}: {e}", dir.display()));
            return;
        }
        let job = Job::start("Preview", vec![title.preview(ras, bios.as_deref(), frames, &dir)]);
        self.picture = None;
        self.preview = Some(Preview { job, dir, read: Instant::now(), ended: false });
    }

    /// The strip across the top: the name, what opens a title, the BIOS and the theme.
    fn top(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Rhipper").size(19.0).strong().color(theme::current().splash[0]));
            ui.label(RichText::new("ASM").size(12.0).strong().color(theme::accent()));
            ui.add_space(10.0);
            if ui
                .add_enabled(self.ras.is_some(), egui::Button::new("Open…"))
                .on_hover_text("Ctrl+O, or drop a file on the window")
                .clicked()
            {
                self.pick(&ui.ctx().clone());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let next = theme::ALL.iter().cycle().skip_while(|t| **t != theme::current()).nth(1).copied();
                if let Some(next) = next
                    && ui.button(if theme::current().dark { "☀" } else { "☾" }).on_hover_text(format!("the {} theme", next.name)).clicked()
                {
                    theme::set(next);
                    ui.ctx().all_styles_mut(|style| style.visuals = theme::visuals());
                    next.name.clone_into(&mut self.settings.theme);
                    self.save();
                }
                self.bios_choice(ui);
            });
        });
    }

    fn bios_choice(&mut self, ui: &mut Ui) {
        if self.is_ps2() {
            let label =
                self.settings.ps2_bios.as_ref().map_or("Choose a PS2 BIOS…".to_owned(), |bios| format!("PS2 BIOS: {}", file_name(bios)));
            if ui.button(label).on_hover_text("PS2 discs start from this ROM").clicked() {
                self.pick_bios();
            }
            return;
        }
        let Some(bios) = self.settings.bios.clone() else {
            if ui.button("Choose a PS1 BIOS…").on_hover_text("PS1 titles run without one, on the engine's own BIOS calls").clicked() {
                self.pick_bios();
            }
            return;
        };
        if ui.button("Change…").clicked() {
            self.pick_bios();
        }
        let mut on = self.settings.use_bios;
        let label = format!("PS1 BIOS: {}", file_name(&bios));
        if ui
            .checkbox(&mut on, label)
            .on_hover_text(format!("{}\nPS1 titles boot through this ROM while it is on", bios.display()))
            .changed()
        {
            self.settings.use_bios = on;
            self.preview = None;
            self.save();
        }
    }

    /// The titles opened before, the newest first.
    fn library(&mut self, ui: &mut Ui) {
        widgets::heading(ui, "Library", theme::dim());
        ui.add_space(4.0);
        if self.settings.titles.is_empty() {
            ui.label(RichText::new("The titles you open are listed here.").color(theme::dim()));
        }
        let (mut open, mut forget) = (None, None);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for path in &self.settings.titles {
                let on = self.path.as_ref() == Some(path);
                let color = match &self.title {
                    Late::Here(title) if on => kind_color(title.kind),
                    _ if on => theme::accent(),
                    _ => theme::rule(),
                };
                let shown = widgets::card(ui, color, on, |ui| {
                    ui.set_width(ui.available_width());
                    let name = RichText::new(file_name(path)).strong().color(if on { theme::text() } else { theme::dim() });
                    ui.add(egui::Label::new(name).truncate().selectable(false));
                    let dir = path.parent().unwrap_or(path).display().to_string();
                    ui.add(egui::Label::new(RichText::new(dir).small().color(theme::dim())).truncate().selectable(false));
                });
                let response = shown.response.interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                if response.clicked() && !on {
                    open = Some(path.clone());
                }
                response.context_menu(|ui| {
                    if ui.button("Remove from the library").clicked() {
                        forget = Some(path.clone());
                        ui.close();
                    }
                });
                ui.add_space(4.0);
            }
        });
        if let Some(path) = forget {
            self.settings.titles.retain(|t| *t != path);
            self.save();
        }
        if let Some(path) = open {
            self.open(&ui.ctx().clone(), &path);
        }
    }

    /// The picture and the words of a window with no title open.
    fn welcome(&mut self, ui: &mut Ui) {
        let room = ui.available_rect_before_wrap();
        let scale = (room.width() / 640.0).min(room.height() / 400.0);
        let rect = egui::Rect::from_center_size(room.center(), egui::vec2(640.0, 400.0) * scale);
        egui::Image::new(egui::include_image!("../assets/splash.svg")).paint_at(ui, rect);
        let [title, small, note] = theme::current().splash;
        let left = |up: f32| rect.left_bottom() + egui::vec2(40.0, -up) * scale;
        let painter = ui.painter();
        painter.text(left(34.0), egui::Align2::LEFT_BOTTOM, "Rhipper", FontId::proportional(44.0 * scale), title);
        painter.text(left(14.0), egui::Align2::LEFT_BOTTOM, "A  S  M", FontId::proportional(12.5 * scale), small);
        let right = rect.right_bottom() + egui::vec2(-32.0, -20.0) * scale;
        let words = "Drop a program, a BIOS or a disc here, or click to open one";
        painter.text(right, egui::Align2::RIGHT_BOTTOM, words, FontId::proportional(11.0 * scale), note);
        let clicked =
            ui.interact(rect, ui.scope_id().with("welcome"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        if clicked {
            self.pick(&ui.ctx().clone());
        }
    }

    fn center(&mut self, ui: &mut Ui) {
        if self.ras.is_none() {
            ui.heading("The engine is missing");
            ui.label("`ras` is not beside this window, nor on the PATH. Build it with `cargo build --release -p ras -p ra-asm-port`.");
            return;
        }
        if let Some(fault) = &self.fault {
            ui.label(RichText::new(fault).color(theme::error_text()));
        }
        match &self.title {
            Late::Unasked => self.welcome(ui),
            Late::Asked => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Reading {}", self.path.as_deref().map(file_name).unwrap_or_default()));
                });
            }
            Late::Failed(e) => {
                ui.heading(self.path.as_deref().map(file_name).unwrap_or_default());
                ui.label(RichText::new(e).color(theme::error_text()));
            }
            Late::Here(_) => self.title_view(ui),
        }
    }

    fn title_view(&mut self, ui: &mut Ui) {
        ui.horizontal_top(|ui| {
            self.cover_view(ui);
            ui.vertical(|ui| {
                let Late::Here(title) = &self.title else { return };
                let color = kind_color(title.kind);
                ui.add(egui::Label::new(RichText::new(&title.name).heading().strong()).truncate());
                ui.horizontal(|ui| {
                    widgets::badge(ui, title.kind.name(), color);
                    if let Some(region) = title.region {
                        widgets::badge(ui, region, theme::trace());
                    }
                    if let Some(serial) = &title.serial {
                        widgets::badge(ui, serial, theme::dim());
                    }
                    if self.built {
                        widgets::badge(ui, "recompiled", theme::online());
                    }
                });
                ui.add(egui::Label::new(RichText::new(title.path.display().to_string()).small().color(theme::dim())).truncate());
                ui.add_space(6.0);
                self.actions(ui);
                ui.add_space(4.0);
                self.options(ui);
            });
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let Late::Here(title) = &self.title else { return };
            let (imports, sections) = (format!("Imports {}", title.imports.len()), format!("Sections {}", title.sections.len()));
            let functions = match &self.functions {
                Late::Here(found) => format!("Functions {}", found.len()),
                _ => "Functions".to_owned(),
            };
            let tabs = [(Tab::Overview, "Overview"), (Tab::Functions, &functions), (Tab::Imports, &imports), (Tab::Sections, &sections)];
            for (tab, name) in tabs {
                if widgets::tab(ui, name, self.tab == tab) && self.tab != tab {
                    self.tab = tab;
                    self.filter.clear();
                }
            }
        });
        ui.add_space(8.0);
        match self.tab {
            Tab::Overview => self.overview(ui),
            Tab::Functions => self.functions_view(ui),
            Tab::Imports => self.imports_view(ui),
            Tab::Sections => self.sections_view(ui),
        }
    }

    /// The cover of a disc's box, or a box its size while there is none.
    fn cover_view(&self, ui: &mut Ui) {
        const HEIGHT: f32 = 196.0;
        let none = match &self.cover {
            Late::Unasked => return,
            Late::Here(cover) => {
                let image = egui::Image::new(cover).max_size(egui::vec2(HEIGHT * 1.2, HEIGHT)).corner_radius(6);
                let rect = ui.add(image).rect;
                ui.painter().rect_stroke(rect, 6, Stroke::new(1.0, theme::rule()), egui::StrokeKind::Inside);
                ui.add_space(8.0);
                return;
            }
            Late::Asked => None,
            Late::Failed(why) => Some(why),
        };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(HEIGHT, HEIGHT), Sense::hover());
        ui.painter().rect(rect, 6, theme::panel(), Stroke::new(1.0, theme::rule()), egui::StrokeKind::Inside);
        if let Some(why) = none {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, why, FontId::proportional(12.0), theme::dim());
        } else {
            ui.put(rect, egui::Spinner::new());
        }
        ui.add_space(8.0);
    }

    /// The bubble of what can be chosen for the title: a row a setting.
    fn options(&mut self, ui: &mut Ui) {
        let Late::Here(title) = &self.title else { return };
        if !title.kind.has_scale() {
            return;
        }
        let path = title.path.clone();
        let ps2 = title.kind.is_ps2();
        let scales: &[u8] = if ps2 { &PS2_SCALES } else { &SCALES };
        let mut options = self.settings.options(&path);
        let chosen = options.scale(ps2);
        let on = scales.iter().position(|&scale| scale == chosen).unwrap_or(0);
        let note = if self.fixed_scale {
            "Recompile again first: this copy was made before it could change"
        } else {
            match chosen {
                1 => "As the console draws it. Used from the next start",
                4.. if ps2 => "Needs a fast graphics card. Used from the next start",
                6.. => "Needs a fast graphics card. Used from the next start",
                _ => "Sharper 3D. Used from the next start",
            }
        };
        let names: Vec<String> = scales.iter().map(|scale| format!("{scale}×")).collect();
        if let Some(n) = widgets::setting(ui, "Resolution", &names, on, note) {
            options.scale = Some(scales[n]);
            self.settings.choose(&path, options);
            self.save();
        }
    }

    /// The buttons that run and recompile the title.
    fn actions(&mut self, ui: &mut Ui) {
        let Late::Here(title) = &self.title else { return };
        let (runs, busy, dir) = (title.kind.runs(), self.busy(), title.port(&self.ports).dir);
        if !runs {
            let why = if title.kind == Kind::Library {
                "A library runs in the program that loads it: open that program."
            } else {
                "This window has no way to run or recompile this kind of file yet."
            };
            ui.label(RichText::new(why).color(theme::warn_text()));
            return;
        }
        if title.kind == Kind::Ps2Disc && self.settings.ps2_bios.is_none() {
            ui.label(
                RichText::new("A PS2 disc starts from the console's BIOS: choose its ROM at the top right.").color(theme::warn_text()),
            );
            return;
        }
        let mut work = None;
        ui.horizontal(|ui| {
            if widgets::action(ui, "▶  Run from IR", theme::debug(), !busy)
                .on_hover_text("Interpreted: starts at once, runs slower")
                .clicked()
            {
                work = Some(Work::Run);
            }
            let again = if self.built { "Recompile again" } else { "Recompile" };
            let hover = format!("Compiled into a program of this PC, in\n{}", dir.display());
            if widgets::action(ui, again, theme::accent(), !busy).on_hover_text(hover).clicked() {
                work = Some(Work::Recompile);
            }
            if widgets::action(ui, "▶  Run recompiled", theme::online(), !busy && self.built).clicked() {
                work = Some(Work::RunPort);
            }
            if title.exports() {
                let out = title.port(&self.ports).exported(&self.ports);
                let hover = format!(
                    "A folder that runs by itself, with the game's data in it: no disc needed.\n\
                     The C of the game and the BIOS, and a report of how much is C, go along. In\n{}",
                    out.display()
                );
                if widgets::action(ui, "Export", theme::accent(), !busy && self.built).on_hover_text(hover).clicked() {
                    work = Some(Work::Export);
                }
            }
            if busy
                && widgets::action(ui, "■  Stop", theme::warn(), true).clicked()
                && let Some((.., job)) = &self.job
            {
                job.stop();
            }
            if dir.is_dir()
                && ui.button("Open folder").on_hover_text(dir.display().to_string()).clicked()
                && let Err(e) = browse(&dir)
            {
                self.fault = Some(format!("cannot open {}: {e}", dir.display()));
            }
        });
        if let Some(runs) = &self.runs {
            ui.label(RichText::new(runs).color(theme::dim()));
        }
        if let Some(work) = work {
            self.start(work);
        }
    }

    fn overview(&mut self, ui: &mut Ui) {
        let Late::Here(title) = &self.title else { return };
        let color = kind_color(title.kind);
        let (mut shoot, mut bios) = (None, None);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let console = title.kind.is_console();
                let width = if console { (ui.available_width() * 0.5).min(520.0) } else { ui.available_width().min(760.0) };
                ui.vertical(|ui| {
                    ui.set_width(width);
                    for (name, rows) in &title.facts {
                        widgets::card(ui, color, false, |ui| {
                            ui.set_width(ui.available_width());
                            widgets::heading(ui, name, color);
                            for (name, value) in rows {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(egui::vec2(96.0, 18.0), Sense::hover());
                                    let at = rect.left_center();
                                    ui.painter().text(at, egui::Align2::LEFT_CENTER, name, FontId::proportional(13.0), theme::dim());
                                    ui.add(egui::Label::new(value).truncate());
                                });
                            }
                        });
                        ui.add_space(8.0);
                    }
                    for warning in &title.warnings {
                        ui.label(RichText::new(warning).color(theme::warn_text()));
                    }
                    if title.kind == Kind::Ps1Bios && self.settings.bios.as_ref() != Some(&title.path) {
                        let hover = "PS1 discs and programs then boot through this ROM";
                        if ui.button("Use this BIOS for PS1 titles").on_hover_text(hover).clicked() {
                            bios = Some(title.path.clone());
                        }
                    }
                    if title.kind == Kind::Ps2Bios
                        && self.settings.ps2_bios.as_ref() != Some(&title.path)
                        && ui.button("Use this BIOS for PS2 discs").on_hover_text("PS2 discs then start from this ROM").clicked()
                    {
                        bios = Some(title.path.clone());
                    }
                });
                if console {
                    ui.add_space(8.0);
                    ui.vertical(|ui| shoot = self.picture_card(ui, color));
                }
            });
        });
        match shoot {
            Some(true) => self.start_preview(),
            Some(false) => {
                if let Some(preview) = &self.preview {
                    preview.job.stop();
                }
            }
            None => {}
        }
        if let Some(path) = bios {
            self.set_bios(path);
        }
    }

    /// The title's picture over its first frames; says whether to start them or to stop them.
    fn picture_card(&self, ui: &mut Ui, color: Color32) -> Option<bool> {
        let mut shoot = None;
        widgets::card(ui, color, false, |ui| {
            let width = ui.available_width().min(560.0);
            ui.set_width(width);
            widgets::heading(ui, "Picture", color);
            if let Some(picture) = &self.picture {
                // a console's picture fills a 4:3 screen whatever its own size
                ui.add(egui::Image::new(picture).fit_to_exact_size(egui::vec2(width, width * 0.75)).maintain_aspect_ratio(false));
            }
            let state = self.preview.as_ref().map(|p| p.job.state());
            if state == Some(State::Running) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Running its first frames");
                    if ui.button("Stop").clicked() {
                        shoot = Some(false);
                    }
                });
                return;
            }
            if let (Some(State::Failed(_)), Some(preview)) = (state, &self.preview) {
                let said = preview.job.lines(|lines| lines.back().map(|(_, line)| line.clone()));
                ui.label(RichText::new(said.unwrap_or_default()).color(theme::error_text()));
            }
            let hover = "Runs the title's first frames with no window, and shows them here";
            if ui.button("Preview").on_hover_text(hover).clicked() {
                shoot = Some(true);
            }
        });
        shoot
    }

    /// The rows of a table, each drawn only while it is in view.
    fn table(ui: &mut Ui, count: usize, mut row: impl FnMut(&mut Ui, usize)) {
        ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 20.0, count, |ui, range| {
            for i in range {
                ui.push_id(i, |ui| ui.horizontal(|ui| row(ui, i)));
            }
        });
    }

    /// A cell of a table, `width` wide, its text cut to it.
    fn cell(ui: &mut Ui, width: f32, text: &str, color: Color32) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 20.0), Sense::hover());
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.text(rect.left_center(), egui::Align2::LEFT_CENTER, text, FontId::monospace(13.0), color);
    }

    fn functions_view(&mut self, ui: &mut Ui) {
        let (Some(ras), Some(path)) = (self.ras.clone(), self.path.clone()) else { return };
        if matches!(self.functions, Late::Unasked) {
            self.functions = Late::Asked;
            let (ras, path) = (ras.clone(), path.clone());
            self.ask(ui.ctx(), move || Answer::Functions(Title::functions(&ras, &path).map_err(|e| format!("{e:#}"))));
        }
        let mut chosen = None;
        match &self.functions {
            Late::Here(functions) => {
                widgets::filter(ui, &mut self.filter, "a name or an address");
                let needle = self.filter.trim().to_lowercase();
                let shown: Vec<_> =
                    functions.iter().filter(|f| f.name.to_lowercase().contains(&needle) || f.address.contains(&needle)).collect();
                Self::table(ui, shown.len(), |ui, i| {
                    let function = shown[i];
                    let on = self.code.as_ref().is_some_and(|(address, _)| *address == function.address);
                    let row = ui.available_rect_before_wrap();
                    let row = egui::Rect::from_min_size(row.min, egui::vec2(row.width(), 20.0));
                    let response =
                        ui.interact(row, ui.scope_id().with("row"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if on || response.hovered() {
                        widgets::fade(ui.painter(), row, theme::accent(), if on { 90 } else { 40 });
                    }
                    Self::cell(ui, 150.0, &function.address, theme::debug());
                    Self::cell(ui, 340.0, &function.name, theme::text());
                    Self::cell(ui, 110.0, &format!("{} instrs", function.instructions), theme::dim());
                    Self::cell(ui, 100.0, &format!("{} bytes", function.bytes), theme::dim());
                    Self::cell(ui, 80.0, &format!("{} calls", function.calls), theme::dim());
                    if response.clicked() {
                        chosen = Some(function.address.clone());
                    }
                });
            }
            Late::Failed(e) => {
                ui.label(RichText::new(e).color(theme::error_text()));
            }
            Late::Unasked | Late::Asked => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Finding the functions");
                });
            }
        }
        if let Some(address) = chosen {
            self.code = Some((address.clone(), Late::Asked));
            self.ask(ui.ctx(), move || {
                let args = [std::ffi::OsString::from("disasm"), path.into(), address.clone().into()];
                Answer::Code(address, engine::ask(&ras, &args).map_err(|e| format!("{e:#}")))
            });
        }
    }

    fn imports_view(&mut self, ui: &mut Ui) {
        let Late::Here(title) = &self.title else { return };
        if title.imports.is_empty() {
            ui.label(RichText::new("It imports nothing.").color(theme::dim()));
            return;
        }
        widgets::filter(ui, &mut self.filter, "a library or a function");
        let needle = self.filter.trim().to_lowercase();
        let holds = |text: &str| text.to_lowercase().contains(&needle);
        let shown: Vec<_> = title.imports.iter().filter(|i| holds(&i.dll) || holds(&i.name)).collect();
        Self::table(ui, shown.len(), |ui, i| {
            Self::cell(ui, 220.0, &shown[i].dll, theme::debug());
            Self::cell(ui, 380.0, &shown[i].name, theme::text());
            Self::cell(ui, 150.0, &shown[i].slot, theme::dim());
        });
    }

    fn sections_view(&self, ui: &mut Ui) {
        let Late::Here(title) = &self.title else { return };
        Self::table(ui, title.sections.len(), |ui, i| {
            let section = &title.sections[i];
            Self::cell(ui, 160.0, &section.name, theme::text());
            Self::cell(ui, 160.0, &section.address, theme::debug());
            Self::cell(ui, 110.0, &title::size(section.size), theme::dim());
            Self::cell(ui, 80.0, &section.flags, theme::dim());
        });
    }

    /// The code of the function chosen in the list; says whether to close it.
    fn code_view(&self, ui: &mut Ui) -> bool {
        let Some((address, code)) = &self.code else { return false };
        let mut close = false;
        ui.horizontal(|ui| {
            widgets::heading(ui, &format!("Function {address}"), theme::debug());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| close = ui.button("×").clicked());
        });
        match code {
            Late::Here(code) => {
                let lines: Vec<&str> = code.lines().collect();
                let height = ui.text_style_height(&TextStyle::Monospace);
                ScrollArea::both().auto_shrink([false, false]).show_rows(ui, height, lines.len(), |ui, range| {
                    for line in &lines[range] {
                        ui.add(egui::Label::new(RichText::new(*line).monospace()).extend());
                    }
                });
            }
            Late::Failed(e) => {
                ui.label(RichText::new(e).color(theme::error_text()));
            }
            Late::Unasked | Late::Asked => {
                ui.spinner();
            }
        }
        close
    }

    /// What the job prints, and how it stands. A run shows what the title and its BIOS say, and
    /// over it why the BIOS stopped, when it did.
    fn console(&mut self, ui: &mut Ui) {
        let Some((work, _, job)) = &self.job else { return };
        let run = matches!(work, Work::Run | Work::RunPort);
        let engine = &mut self.engine_lines;
        ui.horizontal(|ui| {
            widgets::heading(ui, &job.name, theme::dim());
            let (words, color) = match job.state() {
                State::Running => ("running".to_owned(), theme::warn_text()),
                State::Done => ("done".to_owned(), theme::online()),
                State::Stopped => ("stopped".to_owned(), theme::warn()),
                State::Failed(Some(code)) => (format!("ended with code {code}"), theme::error_text()),
                State::Failed(None) => ("failed".to_owned(), theme::error_text()),
            };
            widgets::badge(ui, &words, color);
            ui.label(RichText::new(format!("{:.1} s", job.elapsed().as_secs_f32())).small().color(theme::dim()));
            if run {
                ui.checkbox(engine, "Engine messages")
                    .on_hover_text("Show what the engine says of the run too, not only the game and the BIOS");
            }
        });
        job.lines(|lines| {
            if run && let Some(why) = lines.iter().rev().find_map(|(from, line)| log::failure(*from, line)) {
                ui.label(RichText::new(format!("The BIOS stopped: {why}")).strong().color(theme::error_text()));
            }
            let shown: Vec<_> = lines.iter().filter(|(from, line)| !run || *engine || log::is_titles(*from, line)).collect();
            let height = ui.text_style_height(&TextStyle::Monospace);
            ScrollArea::both().auto_shrink([false, false]).stick_to_bottom(true).show_rows(ui, height, shown.len(), |ui, range| {
                for (from, line) in &shown[range] {
                    let color = match from {
                        From::Err if log::failure(*from, line).is_some() => theme::error_text(),
                        From::Err if log::is_titles(*from, line) => theme::online(),
                        From::Out if log::complains(line) => theme::warn_text(),
                        From::Job => theme::trace(),
                        From::Out => theme::text(),
                        From::Err => theme::warn_text(),
                    };
                    ui.add(egui::Label::new(RichText::new(line).monospace().color(color)).extend());
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        self.hear(&ctx);
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()));
        if let Some(path) = dropped {
            self.open(&ctx, &path);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            self.pick(&ctx);
        }
        let edge = Stroke::new(1.0, theme::rule());
        egui::Panel::top("top")
            .frame(Frame::new().fill(theme::panel()).inner_margin(Margin::symmetric(12, 8)))
            .show(root, |ui| self.top(ui));
        egui::Panel::left("library")
            .resizable(true)
            .default_size(270.0)
            .min_size(180.0)
            .max_size(460.0)
            .frame(Frame::new().fill(theme::bg()).inner_margin(Margin::symmetric(12, 10)).stroke(edge))
            .show(root, |ui| self.library(ui));
        if self.job.is_some() {
            egui::Panel::bottom("console")
                .resizable(true)
                .default_size(210.0)
                .min_size(90.0)
                .frame(Frame::new().fill(theme::panel()).inner_margin(Margin::symmetric(12, 8)).stroke(edge))
                .show(root, |ui| self.console(ui));
        }
        if self.code.is_some() && self.tab == Tab::Functions {
            let close = egui::Panel::right("code")
                .resizable(true)
                .default_size(420.0)
                .min_size(220.0)
                .frame(Frame::new().fill(theme::panel()).inner_margin(Margin::symmetric(12, 10)).stroke(edge))
                .show(root, |ui| self.code_view(ui))
                .inner;
            if close {
                self.code = None;
            }
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::bg()).inner_margin(Margin::symmetric(18, 12)))
            .show(root, |ui| self.center(ui));
        if self.busy() || !self.ended || self.preview.as_ref().is_some_and(|p| !p.ended) {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}
