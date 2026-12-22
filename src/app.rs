//! The planner itself: its screens, and what a finger and the pen do on them.
//!
//! Two pictures are kept. `base` is the screen without handwriting (the printed page); `screen`
//! is what is shown: base, then the ink, then the keyboard if it is up. Keeping the page apart
//! lets erased or settled ink be repainted from it for a small area, without redrawing a screen.
//!
//! A finger taps and swipes; the pen writes anywhere below the toolbar on the Day and Note
//! screens, and taps like a finger everywhere else.
//!
//! All layout is in units of 1/1000 of the screen's width (`Ui` scales them to pixels).
use crate::gfx::{Align, Canvas, Color, Rect};
use crate::ink::{self, Page, Stroke, Tool};
use crate::platform::{Damage, Phase, Refresh};
use crate::store::{Task, Tasks, Workday, MAX_TITLE};
use crate::sync::{self, Event, HOLIDAYS, PERSONAL, WORK};
use crate::holidays;
use crate::date;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Colours chosen to stay distinct on a colour e-ink panel, which shows them paler than an LCD.
pub const SOURCE_COLORS: [Color; 3] = [Color(0, 84, 196), Color(214, 82, 0), Color(0, 128, 96)]; // work blue, personal orange, holidays green
const ACCENT: Color = Color(196, 30, 58);
const TASK_COLOR: Color = Color(120, 40, 170);
const MARGIN_COLOR: Color = Color(236, 150, 150);
pub const INK_COLORS: [Color; 6] =
    [Color(0, 0, 0), Color(0, 70, 200), Color(210, 30, 40), Color(0, 130, 60), Color(120, 40, 170), Color(230, 110, 0)];
/// Highlighter colours: tapping Highlight again moves to the next.
pub const HIGHLIGHTS: [Color; 4] = [Color(255, 235, 60), Color(150, 235, 130), Color(255, 170, 200), Color(140, 215, 255)];
/// Tip sizes, fine to broad, in page units (26 is about 0.45 mm on the Scribe).
/// Distance between the ruled lines of the writing areas: about 5 mm on the Scribe.
const RULE: i32 = 31;
/// How far one tap of - or + moves a workday line, in minutes.
const WORKDAY_STEP: i32 = 15;
const PEN_WIDTHS: [u16; 3] = [14, 26, 48];
const HIGHLIGHT_WIDTHS: [u16; 3] = [130, 221, 338];
const ERASER_RADIUS: f32 = 60.0;
/// How long the pen rests before live (black) ink is redrawn in its real colour.
const SETTLE_AFTER: Duration = Duration::from_millis(700);

const FIRST_HOUR: i32 = 7;
const HOURS: i32 = 14; // the day grid shows 07:00 to 21:00

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Day,
    Week,
    Month,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolChoice {
    Pen(usize),
    Highlighter,
    Eraser,
}

/// A meeting's handwritten notes, open over the Day tab.
#[derive(Clone, PartialEq, Debug)]
pub struct Note {
    pub key: String,
    pub title: String,
    pub sub: String,
    pub source: usize,
    pub page: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Go(Tab),
    /// Forward or back by the screen's own step: a day, a week or a month.
    Step(i32),
    Today,
    OpenDay(i32),
    OpenNote(Note),
    CloseNote,
    PageStep(i32),
    Tool(ToolChoice),
    /// A tip size: 0 fine, 1 medium, 2 broad.
    Size(usize),
    Undo,
    AddTask,
    ToggleTask(u32),
    RemoveTask(u32),
    Connect(usize),
    Disconnect(usize),
    ToggleHolidays,
    /// The workday lines of the Day screen: all of them on or off, one weekday (0 = Monday)
    /// on or off, and the start (0) or end (1) time moved by so many minutes.
    ToggleWorkday,
    ToggleWorkdayDay(usize),
    WorkdayStep(usize, i32),
    /// Show or hide one of an account's calendars, by its id.
    ToggleCalendar(String),
    SyncNow,
    Exit,
    // the keyboard
    Key(char),
    Shift,
    Symbols,
    Backspace,
    Field(usize),
    Next,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum InputKind {
    Task,
    Microsoft,
    Apple,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Lower,
    Upper,
    Symbols,
}

struct Field {
    label: &'static str,
    value: String,
    max: usize,
}

/// The on-screen keyboard and the fields it fills.
struct Input {
    kind: InputKind,
    title: &'static str,
    fields: Vec<Field>,
    active: usize,
    layer: Layer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PenMode {
    Idle,
    Tap,
    Draw,
    Erase,
}

pub struct App {
    pub w: i32,
    pub h: i32,
    scale: f32,
    dir: PathBuf,
    pub tab: Tab,
    pub note: Option<Note>,
    pub day: i32,
    today: i32,
    tasks: Tasks,
    events: Vec<Event>,
    sync_seen: u64,
    base: Canvas,
    screen: Canvas,
    hits: Vec<(Rect, Action)>,
    press: Option<(i32, i32)>,
    // handwriting
    pub page: Page,
    page_key: String,
    page_dirty: bool,
    ink_view: ink::View,
    ink_area: Rect,
    pub tool: ToolChoice,
    pub size: usize,
    pub highlight: usize,
    /// Whether the pen's side button is held: a stroke begun with it held is a highlight.
    pub pen_button: bool,
    pen_mode: PenMode,
    stroke: Option<Stroke>,
    /// Live ink not yet redrawn in colour.
    unsettled: Rect,
    last_pen: Instant,
    input: Option<Input>,
    pub quit: bool,
    /// Whether public holidays are shown (kept in the data folder's `no-holidays` marker).
    pub show_holidays: bool,
    pub workday: Workday,
}

/// Draws in layout units and records what can be tapped.
struct Ui<'a> {
    c: &'a mut Canvas,
    hits: &'a mut Vec<(Rect, Action)>,
    s: f32,
}

impl Ui<'_> {
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.s).round() as i32
    }
    fn r(&self, x: i32, y: i32, w: i32, h: i32) -> Rect {
        let (x0, y0) = (self.px(x), self.px(y));
        Rect::new(x0, y0, self.px(x + w) - x0, self.px(y + h) - y0)
    }
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        let r = self.r(x, y, w, h);
        self.c.fill(r, c);
    }
    /// A hairline: at least two pixels, so that it survives the panel's colour filter.
    fn hline(&mut self, x: i32, y: i32, w: i32, c: Color) {
        let r = self.r(x, y, w, 0);
        self.c.fill(Rect::new(r.x, r.y, r.w, 2), c);
    }
    fn vline(&mut self, x: i32, y: i32, h: i32, c: Color) {
        let r = self.r(x, y, 0, h);
        self.c.fill(Rect::new(r.x, r.y, 2, r.h), c);
    }
    fn round(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, c: Color) {
        let (r, rad) = (self.r(x, y, w, h), self.px(radius));
        self.c.round_rect(r, rad, c);
    }
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, x: i32, y: i32, w: i32, h: i32, s: &str, size: i32, bold: bool, c: Color, align: Align) {
        let r = self.r(x, y, w, h);
        self.c.text_in(r, s, size as f32 * self.s, bold, c, align);
    }
    fn hit(&mut self, x: i32, y: i32, w: i32, h: i32, a: Action) {
        let r = self.r(x, y, w, h);
        self.hits.push((r, a));
    }
    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, x: i32, y: i32, w: i32, h: i32, label: &str, active: bool, a: Action) {
        if active {
            self.round(x, y, w, h, 10, Color::gray(30));
        } else {
            self.round(x, y, w, h, 10, Color::gray(90));
            self.round(x + 2, y + 2, w - 4, h - 4, 8, Color::WHITE);
        }
        self.text(x + 6, y, w - 12, h, label, 22, true, if active { Color::WHITE } else { Color::BLACK }, Align::Center);
        self.hit(x, y, w, h, a);
    }
    /// An event as a tinted box with a bar in its calendar's colour.
    #[allow(clippy::too_many_arguments)]
    fn chip(&mut self, x: i32, y: i32, w: i32, h: i32, source: usize, bar: i32) {
        let c = SOURCE_COLORS[source];
        self.round(x, y, w, h, 6, c.tint(205));
        self.fill(x, y, bar, h, c);
    }
}

fn day_key(day: i32) -> String {
    let (y, m, d) = date::to_ymd(day);
    format!("day-{y:04}{m:02}{d:02}")
}

fn event_time(e: &Event) -> String {
    if e.all_day() {
        "All day".into()
    } else {
        format!("{} - {}", date::hhmm(e.start), date::hhmm(e.end))
    }
}

impl App {
    pub fn new(w: i32, h: i32, dir: &Path) -> App {
        let today = date::today();
        let mut app = App {
            w,
            h,
            scale: w as f32 / 1000.0,
            dir: dir.to_path_buf(),
            tab: Tab::Day,
            note: None,
            day: today,
            today,
            tasks: Tasks::load(dir),
            events: Vec::new(),
            sync_seen: sync::generation(),
            base: Canvas::new(w, h),
            screen: Canvas::new(w, h),
            hits: Vec::new(),
            press: None,
            page: Page::default(),
            page_key: String::new(),
            page_dirty: false,
            ink_view: ink::View::full_width(w),
            ink_area: Rect::default(),
            tool: ToolChoice::Pen(0),
            size: 1,
            highlight: 0,
            pen_button: false,
            pen_mode: PenMode::Idle,
            stroke: None,
            unsettled: Rect::default(),
            last_pen: Instant::now(),
            input: None,
            quit: false,
            show_holidays: !dir.join("no-holidays").exists(),
            workday: Workday::load(dir),
        };
        // Handwriting may go anywhere below the toolbar.
        let top = app.u(136);
        app.ink_area = Rect::new(0, top, w, h - top);
        app.set_events(sync::events());
        app
    }

    fn u(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    /// The screen's height in layout units.
    fn units_h(&self) -> i32 {
        (self.h as f32 / self.scale) as i32
    }

    /// What is on screen now.
    pub fn frame(&self) -> &Canvas {
        &self.screen
    }

    pub fn full(&self, mode: Refresh) -> Damage {
        Damage { rect: self.screen.bounds(), mode }
    }

    pub fn set_events(&mut self, mut events: Vec<Event>) {
        events.retain(|e| e.source != HOLIDAYS);
        if self.show_holidays {
            events.extend(holidays::events(self.today));
        }
        events.sort_by(|a, b| (a.day, a.start, &a.title).cmp(&(b.day, b.start, &b.title)));
        self.events = events;
    }

    fn has_ink(&self) -> bool {
        self.note.is_some() || self.tab == Tab::Day
    }

    fn ink_key(&self) -> Option<String> {
        match &self.note {
            Some(n) => Some(ink::page_key(&n.key, n.page)),
            None if self.tab == Tab::Day => Some(day_key(self.day)),
            None => None,
        }
    }

    /// Writes the open page if it changed.
    pub fn flush(&mut self) {
        if self.page_dirty && !self.page_key.is_empty() {
            if let Err(e) = ink::save(&self.dir, &self.page_key, &self.page) {
                eprintln!("planner: could not save {}: {e}", self.page_key);
            }
        }
        self.page_dirty = false;
    }

    /// Makes `page` the ink of the screen being shown.
    fn open_page(&mut self) {
        let key = self.ink_key().unwrap_or_default();
        if key != self.page_key {
            self.flush();
            self.page = if key.is_empty() { Page::default() } else { ink::load(&self.dir, &key) };
            self.page_key = key;
        }
    }

    // ---- drawing ----

    /// Redraws everything. The caller says how to show it (`full`).
    pub fn render(&mut self) {
        self.open_page();
        self.hits.clear();
        let bounds = self.base.bounds();
        self.base.fill(bounds, Color::WHITE);
        let hh = self.units_h();
        let mut ui = Ui { c: &mut self.base, hits: &mut self.hits, s: self.scale };
        draw_tabs(&mut ui, self.tab);
        if let Some(n) = &self.note {
            draw_toolbar(&mut ui, self.tool, self.size, self.highlight);
            draw_note(&mut ui, n, hh);
        } else {
            match self.tab {
                Tab::Day => {
                    draw_toolbar(&mut ui, self.tool, self.size, self.highlight);
                    let events: Vec<&Event> = self.events.iter().filter(|e| e.day == self.day).collect();
                    let tasks: Vec<&Task> = self.tasks.for_day(self.day).collect();
                    draw_day(&mut ui, self.day, self.today, &events, &tasks, &self.workday, hh);
                }
                Tab::Week => draw_week(&mut ui, self.day, self.today, &self.events, &self.tasks, hh),
                Tab::Month => draw_month(&mut ui, self.day, self.today, &self.events, &self.tasks, hh),
                Tab::Settings => draw_settings(&mut ui, &sync::calendars(PERSONAL), self.show_holidays, &self.workday, hh),
            }
        }
        self.screen.px.copy_from_slice(&self.base.px);
        if self.has_ink() {
            self.page.draw(&mut self.screen, &self.ink_view, self.ink_area);
        }
        self.unsettled = Rect::default();
        if self.input.is_some() {
            self.draw_input();
        }
    }

    /// The keyboard panel, over the screen's lower part. While it is up nothing else can be tapped.
    fn draw_input(&mut self) -> Rect {
        let Some(input) = &self.input else { return Rect::default() };
        self.hits.clear();
        let hh = self.units_h();
        let rows = 5;
        let panel_h = 96 + input.fields.len() as i32 * 78 + rows * 80 + 16;
        let top = hh - panel_h;
        let mut ui = Ui { c: &mut self.screen, hits: &mut self.hits, s: self.scale };
        ui.fill(0, top, 1000, panel_h + 2, Color::WHITE);
        ui.fill(0, top, 1000, 4, Color::BLACK);
        ui.text(24, top + 16, 700, 56, input.title, 30, true, Color::BLACK, Align::Left);
        ui.button(840, top + 18, 140, 54, "Cancel", false, Action::Cancel);
        let mut y = top + 90;
        for (i, f) in input.fields.iter().enumerate() {
            let active = i == input.active;
            ui.text(24, y, 250, 62, f.label, 20, false, Color::gray(70), Align::Left);
            ui.fill(280, y, 700, 62, if active { Color::BLACK } else { Color::gray(150) });
            ui.fill(283, y + 3, 694, 56, Color::WHITE);
            let shown = if active { format!("{}|", f.value) } else { f.value.clone() };
            ui.text(296, y, 670, 62, &shown, 26, false, Color::BLACK, Align::Left);
            ui.hit(280, y, 700, 62, Action::Field(i));
            y += 78;
        }
        let letters: [&str; 3] = match input.layer {
            Layer::Lower => ["qwertyuiop", "asdfghjkl", "zxcvbnm"],
            Layer::Upper => ["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"],
            Layer::Symbols => ["@.-_!#$%&*", "+=/?:;'\"(", "),<>[]{}~"],
        };
        for row in ["1234567890"].into_iter().chain(letters) {
            let n = row.chars().count() as i32;
            let x0 = 20 + (10 - n) * 48;
            for (i, ch) in row.chars().enumerate() {
                let x = x0 + i as i32 * 96;
                ui.round(x + 2, y + 2, 92, 72, 8, Color::gray(90));
                ui.round(x + 4, y + 4, 88, 68, 6, Color::WHITE);
                ui.text(x, y, 96, 76, &ch.to_string(), 30, false, Color::BLACK, Align::Center);
                ui.hit(x, y, 96, 76, Action::Key(ch));
            }
            y += 80;
        }
        let last = input.active + 1 == input.fields.len();
        ui.button(20, y + 2, 140, 72, "Shift", input.layer == Layer::Upper, Action::Shift);
        ui.button(168, y + 2, 140, 72, "#+=", input.layer == Layer::Symbols, Action::Symbols);
        ui.button(316, y + 2, 300, 72, "space", false, Action::Key(' '));
        ui.button(624, y + 2, 150, 72, "Delete", false, Action::Backspace);
        ui.button(782, y + 2, 198, 72, if last { "Done" } else { "Next" }, true, Action::Next);
        ui.r(0, top, 1000, panel_h + 2).intersect(self.screen.bounds())
    }

    // ---- touch ----

    pub fn touch(&mut self, phase: Phase, x: i32, y: i32) -> Option<Damage> {
        // A hand resting on the screen while writing is not a tap.
        if self.pen_mode != PenMode::Idle {
            self.press = None;
            return None;
        }
        self.tap(phase, x, y)
    }

    /// A tap or a swipe, from a finger or from the pen where it does not write.
    fn tap(&mut self, phase: Phase, x: i32, y: i32) -> Option<Damage> {
        match phase {
            Phase::Down => {
                self.press = Some((x, y));
                None
            }
            Phase::Move => None,
            Phase::Up => {
                let (px, py) = self.press.take()?;
                let (dx, dy) = (x - px, y - py);
                if dx.abs() > self.u(160) && dy.abs() < self.u(110) {
                    if self.input.is_some() || self.note.is_some() || self.tab == Tab::Settings {
                        return None;
                    }
                    return self.act(Action::Step(if dx < 0 { 1 } else { -1 }));
                }
                if dx.abs() > self.u(30) || dy.abs() > self.u(30) {
                    return None;
                }
                // Drawn later is on top: look from the end.
                let action = self.hits.iter().rev().find(|(r, _)| r.contains(px, py)).map(|(_, a)| a.clone())?;
                self.act(action)
            }
        }
    }

    /// Where an action's target is on screen (tests and scripted screenshots tap by action).
    pub fn find(&self, want: impl Fn(&Action) -> bool) -> Option<(i32, i32)> {
        self.hits.iter().rev().find(|(_, a)| want(a)).map(|(r, _)| (r.x + r.w / 2, r.y + r.h / 2))
    }

    fn step(&mut self, n: i32) {
        self.day = match self.tab {
            Tab::Week => self.day + 7 * n,
            Tab::Month => date::add_months(self.day, n),
            _ => self.day + n,
        };
    }

    fn open_input(&mut self, kind: InputKind) {
        let field = |label, max| Field { label, value: String::new(), max };
        let (title, mut fields) = match kind {
            InputKind::Task => ("New task", vec![field("Task", MAX_TITLE)]),
            InputKind::Microsoft => ("Microsoft 365", vec![field("Application (client) ID", 36), field("Tenant ID (optional)", 36)]),
            InputKind::Apple => ("Apple iCloud", vec![field("Apple Account email", 160), field("App-specific password", 128)]),
        };
        if kind == InputKind::Microsoft {
            // The two IDs are long and not secret: a microsoft.txt copied over USB (client ID on
            // its first line, tenant ID on its second) saves typing them on the Kindle.
            if let Ok(s) = std::fs::read_to_string(self.dir.join("microsoft.txt")) {
                for (f, line) in fields.iter_mut().zip(s.lines()) {
                    f.value = line.trim().chars().filter(|c| c.is_ascii_graphic()).take(f.max).collect();
                }
            }
        }
        let layer = if kind == InputKind::Task { Layer::Upper } else { Layer::Lower };
        self.input = Some(Input { kind, title, fields, active: 0, layer });
    }

    fn finish_input(&mut self) {
        let Some(input) = self.input.take() else { return };
        let value = |i: usize| input.fields.get(i).map_or("", |f| f.value.as_str());
        match input.kind {
            InputKind::Task => self.tasks.add(self.day, value(0)),
            InputKind::Microsoft => {
                sync::configure(WORK, value(0), value(1));
            }
            InputKind::Apple => {
                sync::configure(PERSONAL, value(0), value(1));
            }
        }
    }

    /// A keyboard action: only the panel is redrawn, in the quick gray mode.
    fn key(&mut self, a: &Action) -> Option<Damage> {
        let input = self.input.as_mut()?;
        match a {
            Action::Key(ch) => {
                let f = &mut input.fields[input.active];
                if f.value.chars().count() < f.max {
                    f.value.push(*ch);
                }
                // Shift is for one letter, as on a phone.
                if input.layer == Layer::Upper {
                    input.layer = Layer::Lower;
                }
            }
            Action::Backspace => {
                input.fields[input.active].value.pop();
            }
            Action::Shift => input.layer = if input.layer == Layer::Upper { Layer::Lower } else { Layer::Upper },
            Action::Symbols => input.layer = if input.layer == Layer::Symbols { Layer::Lower } else { Layer::Symbols },
            Action::Field(i) => input.active = (*i).min(input.fields.len() - 1),
            Action::Next if input.active + 1 < input.fields.len() => input.active += 1,
            _ => return None,
        }
        let rect = self.draw_input();
        Some(Damage { rect, mode: Refresh::Ui })
    }

    pub fn act(&mut self, a: Action) -> Option<Damage> {
        if let Some(d) = self.key(&a) {
            return Some(d);
        }
        let mut mode = Refresh::Color;
        match a {
            Action::Go(tab) => {
                mode = Refresh::Full;
                self.note = None;
                self.tab = tab;
            }
            Action::Step(n) => self.step(n),
            Action::Today => self.day = self.today,
            Action::OpenDay(day) => {
                mode = Refresh::Full;
                self.day = day;
                self.tab = Tab::Day;
            }
            Action::OpenNote(n) => {
                mode = Refresh::Full;
                self.note = Some(n);
            }
            Action::CloseNote => {
                mode = Refresh::Full;
                self.note = None;
            }
            Action::PageStep(n) => {
                if let Some(note) = &mut self.note {
                    note.page = (note.page as i32 + n).clamp(0, 98) as u32;
                }
            }
            Action::Tool(_) | Action::Size(_) => {
                // Only the toolbar changes.
                match a {
                    // Highlight tapped while it is already chosen: its next colour.
                    Action::Tool(ToolChoice::Highlighter) if self.tool == ToolChoice::Highlighter => {
                        self.highlight = (self.highlight + 1) % HIGHLIGHTS.len();
                    }
                    Action::Tool(t) => self.tool = t,
                    Action::Size(i) => self.size = i.min(PEN_WIDTHS.len() - 1),
                    _ => {}
                }
                self.render();
                let rect = Rect::new(0, self.u(74), self.w, self.u(60));
                return Some(Damage { rect, mode: Refresh::Color });
            }
            Action::Undo => {
                if self.page.strokes.pop().is_some() {
                    self.page_dirty = true;
                }
            }
            Action::AddTask => self.open_input(InputKind::Task),
            Action::ToggleTask(id) => self.tasks.toggle(id),
            Action::RemoveTask(id) => self.tasks.remove(id),
            Action::Connect(WORK) => self.open_input(InputKind::Microsoft),
            Action::Connect(_) => self.open_input(InputKind::Apple),
            Action::Disconnect(i) => {
                sync::disconnect(i);
            }
            Action::ToggleCalendar(id) => {
                sync::toggle_calendar(&id);
                self.sync_seen = sync::generation();
                self.set_events(sync::events());
            }
            Action::ToggleHolidays => {
                self.show_holidays = !self.show_holidays;
                let marker = self.dir.join("no-holidays");
                let saved = if self.show_holidays { std::fs::remove_file(&marker).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) } else { std::fs::write(&marker, b"") };
                if let Err(e) = saved {
                    eprintln!("planner: could not save the holidays setting: {e}");
                }
                let events = std::mem::take(&mut self.events);
                self.set_events(events);
            }
            Action::ToggleWorkday | Action::ToggleWorkdayDay(_) | Action::WorkdayStep(..) => {
                let w = &mut self.workday;
                // The lines stay inside the hours the Day screen shows, start before end.
                let (first, last) = (FIRST_HOUR * 60, (FIRST_HOUR + HOURS) * 60);
                match a {
                    Action::ToggleWorkday => w.on = !w.on,
                    Action::ToggleWorkdayDay(i) if i < 7 => w.days[i] = !w.days[i],
                    Action::WorkdayStep(0, by) => w.start = (w.start + by).clamp(first, w.end - WORKDAY_STEP),
                    Action::WorkdayStep(1, by) => w.end = (w.end + by).clamp(w.start + WORKDAY_STEP, last),
                    _ => {}
                }
                if let Err(e) = self.workday.save(&self.dir) {
                    eprintln!("planner: could not save the workday setting: {e}");
                }
            }
            Action::SyncNow => sync::refresh(),
            Action::Exit => {
                self.flush();
                self.quit = true;
                return None;
            }
            Action::Next => self.finish_input(),
            Action::Cancel => self.input = None,
            Action::Key(_) | Action::Shift | Action::Symbols | Action::Backspace | Action::Field(_) => return None,
        }
        self.render();
        Some(self.full(mode))
    }

    // ---- pen ----

    /// `pressure` is 0..=255; `eraser` is the pen's other end. The side button is `pen_button`.
    /// A stroke is what it began as: pressing or letting go of the button part-way changes nothing.
    pub fn pen(&mut self, phase: Phase, x: i32, y: i32, pressure: u8, eraser: bool) -> Option<Damage> {
        self.last_pen = Instant::now();
        if phase == Phase::Down {
            let writes = self.has_ink() && self.input.is_none() && self.ink_area.contains(x, y);
            self.pen_mode = if !writes {
                PenMode::Tap
            } else if eraser || (self.tool == ToolChoice::Eraser && !self.pen_button) {
                PenMode::Erase
            } else {
                PenMode::Draw
            };
        }
        let mode = self.pen_mode;
        if phase == Phase::Up {
            self.pen_mode = PenMode::Idle;
        }
        match mode {
            PenMode::Idle => None,
            PenMode::Tap => self.tap(phase, x, y),
            PenMode::Draw => self.draw_ink(phase, x, y, pressure),
            PenMode::Erase => {
                let p = self.ink_view.to_page(x as f32, y as f32, 0);
                let changed = self.page.erase_at(p, ERASER_RADIUS, &self.ink_view).intersect(self.ink_area);
                if changed.is_empty() {
                    return None;
                }
                self.page_dirty = true;
                self.repaint(changed);
                Some(Damage { rect: changed, mode: Refresh::Color })
            }
        }
    }

    fn draw_ink(&mut self, phase: Phase, x: i32, y: i32, pressure: u8) -> Option<Damage> {
        // Stay inside the writing area: a stroke running off under the toolbar stops at its edge.
        let a = self.ink_area;
        let (x, y) = (x.clamp(a.x, a.x + a.w - 1), y.clamp(a.y, a.y + a.h - 1));
        let point = self.ink_view.to_page(x as f32, y as f32, pressure.max(1));
        if phase == Phase::Down {
            // The side button highlights, whatever tool the toolbar shows.
            let choice = if self.pen_button { ToolChoice::Highlighter } else { self.tool };
            let (tool, color, width) = match choice {
                ToolChoice::Highlighter => (Tool::Highlighter, HIGHLIGHTS[self.highlight], HIGHLIGHT_WIDTHS[self.size]),
                ToolChoice::Pen(i) => (Tool::Pen, INK_COLORS[i.min(INK_COLORS.len() - 1)], PEN_WIDTHS[self.size]),
                ToolChoice::Eraser => return None,
            };
            self.stroke = Some(Stroke { tool, color, width, points: Vec::new() });
        }
        let stroke = self.stroke.as_mut()?;
        let mut damage = Rect::default();
        let moved = stroke.points.last().is_none_or(|l| (l.x, l.y) != (point.x, point.y));
        if moved && stroke.points.len() < 20000 {
            stroke.points.push(point);
            // Live ink is black whatever the pen's colour: the screen's fast mode shows only
            // black and white. The colour (and a highlighter's full width) comes when it settles.
            let n = stroke.points.len();
            let live = Stroke {
                tool: Tool::Pen,
                color: Color::BLACK,
                width: if stroke.tool == Tool::Highlighter { 14 } else { stroke.width },
                points: stroke.points[n.saturating_sub(2)..].to_vec(),
            };
            damage = live.draw_segment(&mut self.screen, &self.ink_view, live.points.len() - 1, self.ink_area);
        }
        if phase == Phase::Up {
            if let Some(s) = self.stroke.take() {
                self.unsettled = self.unsettled.union(s.bounds(&self.ink_view));
                self.page.strokes.push(s);
                self.page_dirty = true;
            }
        }
        let rect = damage.intersect(self.ink_area);
        (!rect.is_empty()).then_some(Damage { rect, mode: Refresh::Ink })
    }

    /// Repaints an area of the writing surface from the page: the printed page, then the ink.
    fn repaint(&mut self, area: Rect) {
        let area = area.intersect(self.ink_area);
        self.screen.copy_from(&self.base, area);
        self.page.draw(&mut self.screen, &self.ink_view, area);
    }

    /// Redraws live ink in its real colours and saves the page.
    pub fn settle(&mut self) -> Option<Damage> {
        let rect = std::mem::take(&mut self.unsettled).intersect(self.ink_area);
        self.flush();
        if rect.is_empty() {
            return None;
        }
        self.repaint(rect);
        Some(Damage { rect, mode: Refresh::Color })
    }

    /// Called a few times a second: work that waits for the pen to rest.
    pub fn tick(&mut self) -> Option<Damage> {
        if self.pen_mode != PenMode::Idle || self.last_pen.elapsed() < SETTLE_AFTER {
            return None;
        }
        if !self.unsettled.is_empty() || self.page_dirty {
            return self.settle();
        }
        let today = date::today();
        let synced = sync::generation();
        if synced == self.sync_seen && today == self.today {
            return None;
        }
        if today != self.today && self.day == self.today {
            self.day = today;
        }
        self.today = today;
        self.sync_seen = synced;
        self.set_events(sync::events());
        // Not under someone typing: the new events show when the keyboard closes.
        if self.input.is_some() {
            return None;
        }
        self.render();
        Some(self.full(Refresh::Color))
    }
}

// ---- the screens ----

fn draw_tabs(ui: &mut Ui, tab: Tab) {
    for (i, (t, label, w)) in [(Tab::Day, "Day", 150), (Tab::Week, "Week", 150), (Tab::Month, "Month", 150), (Tab::Settings, "Settings", 190)].into_iter().enumerate()
    {
        ui.button(20 + i as i32 * 160, 12, w, 54, label, t == tab, Action::Go(t));
    }
    ui.button(860, 12, 120, 54, "Exit", false, Action::Exit);
    ui.hline(0, 72, 1000, Color::gray(120));
}

fn draw_toolbar(ui: &mut Ui, tool: ToolChoice, size: usize, highlight: usize) {
    for (i, &c) in INK_COLORS.iter().enumerate() {
        let x = 20 + i as i32 * 58;
        if tool == ToolChoice::Pen(i) {
            ui.round(x, 78, 52, 52, 26, Color::BLACK);
            ui.round(x + 4, 82, 44, 44, 22, Color::WHITE);
        }
        ui.round(x + 8, 86, 36, 36, 18, c);
        ui.hit(x, 78, 56, 52, Action::Tool(ToolChoice::Pen(i)));
    }
    let hl = tool == ToolChoice::Highlighter;
    ui.round(374, 78, 136, 52, 10, if hl { Color::BLACK } else { Color::gray(90) });
    ui.round(if hl { 378 } else { 376 }, if hl { 82 } else { 80 }, if hl { 128 } else { 132 }, if hl { 44 } else { 48 }, 8, HIGHLIGHTS[highlight]);
    ui.text(374, 78, 136, 52, "Highlight", 22, true, Color::BLACK, Align::Center);
    ui.hit(374, 78, 136, 52, Action::Tool(ToolChoice::Highlighter));
    ui.button(518, 78, 106, 52, "Eraser", tool == ToolChoice::Eraser, Action::Tool(ToolChoice::Eraser));
    ui.button(632, 78, 92, 52, "Undo", false, Action::Undo);
    // Tip sizes: a dot of each, the chosen one ringed.
    for (i, d) in [8, 16, 28].into_iter().enumerate() {
        let x = 740 + i as i32 * 60;
        ui.round(x, 78, 54, 52, 10, if size == i { Color::BLACK } else { Color::gray(150) });
        let edge = if size == i { 4 } else { 2 };
        ui.round(x + edge, 78 + edge, 54 - 2 * edge, 52 - 2 * edge, 8, Color::WHITE);
        ui.round(x + 27 - d / 2, 104 - d / 2, d, d, d / 2, Color::BLACK);
        ui.hit(x, 78, 58, 52, Action::Size(i));
    }
}

/// "<", ">", a title and Today: the row under the tabs (or under the toolbar).
fn draw_stepper(ui: &mut Ui, y: i32, title: &str, highlight: bool, show_today: bool) {
    ui.button(20, y, 70, 56, "<", false, Action::Step(-1));
    ui.button(100, y, 70, 56, ">", false, Action::Step(1));
    ui.text(194, y, 630, 56, title, 34, true, if highlight { ACCENT } else { Color::BLACK }, Align::Left);
    if show_today {
        ui.button(840, y, 140, 56, "Today", false, Action::Today);
    }
}

fn note_for(e: &Event) -> Note {
    Note { key: e.key.clone(), title: e.title.clone(), sub: format!("{}  |  {}", date::long(e.day), event_time(e)), source: e.source, page: 0 }
}

fn draw_day(ui: &mut Ui, day: i32, today: i32, events: &[&Event], tasks: &[&Task], workday: &Workday, hh: i32) {
    draw_stepper(ui, 142, &date::long(day), day == today, day != today);
    let y0 = 218;

    // Left: all-day events, then the hours.
    let mut y = y0;
    for e in events.iter().filter(|e| e.all_day()).take(3) {
        ui.chip(20, y, 580, 40, e.source, 8);
        ui.text(38, y, 552, 40, &e.title, 21, true, Color::BLACK, Align::Left);
        ui.hit(20, y, 580, 40, Action::OpenNote(note_for(e)));
        y += 46;
    }
    let grid_top = y + 8;
    let hour_h = (hh - 16 - grid_top) / HOURS;
    for i in 0..=HOURS {
        let gy = grid_top + i * hour_h;
        ui.hline(90, gy, 510, Color::gray(190));
        if i < HOURS {
            ui.text(14, gy + 2, 68, 30, &date::hour_label(FIRST_HOUR + i), 17, false, Color::gray(100), Align::Right);
            ui.hline(90, gy + hour_h / 2, 510, Color::gray(228));
        }
    }
    // Working days: a dark line where the working day starts and ends.
    if workday.on && workday.days[date::weekday(day).rem_euclid(7) as usize] {
        for minute in [workday.start, workday.end] {
            let offset = minute - FIRST_HOUR * 60;
            if (0..=HOURS * 60).contains(&offset) {
                ui.fill(90, grid_top + offset * hour_h / 60 - 1, 510, 4, Color::gray(40));
            }
        }
    }
    // Events that overlap share the width, each in a lane of its own.
    let (first, last) = (FIRST_HOUR * 60, (FIRST_HOUR + HOURS) * 60);
    let timed: Vec<(&Event, i32, i32)> = events
        .iter()
        .filter(|e| !e.all_day())
        .map(|e| {
            let start = e.start.clamp(first, last - 30);
            (*e, start, e.end.clamp(start + 30, last))
        })
        .collect();
    let mut lane_ends: Vec<i32> = Vec::new();
    let mut lanes = Vec::new();
    for &(_, start, end) in &timed {
        let lane = lane_ends.iter().position(|&l| l <= start).unwrap_or(lane_ends.len());
        if lane == lane_ends.len() {
            lane_ends.push(end);
        } else {
            lane_ends[lane] = end;
        }
        lanes.push(lane as i32);
    }
    let lane_w = 505 / lane_ends.len().max(1) as i32;
    for (&(e, start, end), &lane) in timed.iter().zip(&lanes) {
        let x = 95 + lane * lane_w;
        let by = grid_top + (start - first) * hour_h / 60;
        let bh = (end - start) * hour_h / 60 - 3;
        ui.chip(x, by + 1, lane_w - 6, bh, e.source, 8);
        ui.text(x + 16, by + 2, lane_w - 28, 30, &format!("{} {}", date::hhmm(e.start), e.title), 20, true, Color::BLACK, Align::Left);
        if bh >= 62 {
            ui.text(x + 16, by + 32, lane_w - 28, 26, &format!("until {}", date::hhmm(e.end)), 17, false, Color::gray(70), Align::Left);
        }
        ui.hit(x, by, lane_w - 6, bh, Action::OpenNote(note_for(e)));
    }

    // Right: tasks, then ruled space to write in.
    ui.text(630, y0, 200, 40, "Tasks", 26, true, TASK_COLOR, Align::Left);
    let mut y = y0 + 48;
    for t in tasks.iter().take(8) {
        ui.fill(630, y + 9, 34, 34, if t.done { TASK_COLOR } else { Color::gray(60) });
        if !t.done {
            ui.fill(633, y + 12, 28, 28, Color::WHITE);
        } else {
            let (a, b, c) = (ui.r(637, y + 26, 0, 0), ui.r(645, y + 35, 0, 0), ui.r(659, y + 16, 0, 0));
            let w = 3.0 * ui.s;
            ui.c.line(a.x, a.y, b.x, b.y, w, Color::WHITE);
            ui.c.line(b.x, b.y, c.x, c.y, w, Color::WHITE);
        }
        ui.text(676, y, 250, 52, &t.title, 22, false, if t.done { Color::gray(130) } else { Color::BLACK }, Align::Left);
        ui.hit(630, y, 300, 52, Action::ToggleTask(t.id));
        ui.text(934, y, 46, 52, "x", 22, true, Color::gray(120), Align::Center);
        ui.hit(934, y, 46, 52, Action::RemoveTask(t.id));
        y += 52;
    }
    ui.button(630, y + 6, 190, 50, "+ Add task", false, Action::AddTask);
    y += 84;
    ui.text(630, y, 200, 40, "Notes", 26, true, Color::gray(60), Align::Left);
    let mut ry = y + 100 - RULE;
    while ry < hh - 20 {
        ui.hline(630, ry, 350, Color::gray(205));
        ry += RULE;
    }
    ui.vline(614, y0, hh - 16 - y0, Color::gray(190));
}

fn draw_week(ui: &mut Ui, day: i32, today: i32, events: &[Event], tasks: &Tasks, hh: i32) {
    let monday = date::monday_of(day);
    let (_, m, d) = date::to_ymd(monday);
    let (y, _, _) = date::to_ymd(monday);
    let this_week = date::monday_of(today) == monday;
    draw_stepper(ui, 80, &format!("Week of {} {}, {}", date::MONTHS[(m - 1) as usize], d, y), false, !this_week);
    let (y0, col) = (156, 137);
    for i in 0..7 {
        let (dnum, x) = (monday + i, 20 + i * col);
        if i > 0 {
            ui.vline(x - 2, y0, hh - 16 - y0, Color::gray(200));
        }
        ui.text(x, y0, col - 6, 30, date::WEEKDAYS[i as usize], 20, false, Color::gray(90), Align::Center);
        if dnum == today {
            ui.round(x + col / 2 - 33, y0 + 32, 60, 48, 24, ACCENT);
        }
        let num = date::to_ymd(dnum).2.to_string();
        ui.text(x, y0 + 32, col - 6, 48, &num, 30, true, if dnum == today { Color::WHITE } else { Color::BLACK }, Align::Center);
        let open = tasks.for_day(dnum).filter(|t| !t.done).count();
        if open > 0 {
            ui.text(x, y0 + 82, col - 6, 26, &format!("{open} task{}", if open == 1 { "" } else { "s" }), 16, true, TASK_COLOR, Align::Center);
        }
        let list: Vec<&Event> = events.iter().filter(|e| e.day == dnum).collect();
        let room = ((hh - 50 - (y0 + 114)) / 66).max(1) as usize;
        let mut cy = y0 + 114;
        for e in list.iter().take(room) {
            ui.chip(x + 2, cy, col - 10, 60, e.source, 6);
            let time = if e.all_day() { "All day".to_string() } else { date::hhmm(e.start) };
            ui.text(x + 14, cy + 3, col - 26, 24, &time, 16, false, Color::gray(50), Align::Left);
            ui.text(x + 14, cy + 27, col - 26, 30, &e.title, 18, true, Color::BLACK, Align::Left);
            cy += 66;
        }
        if list.len() > room {
            ui.text(x, cy, col - 6, 30, &format!("+{} more", list.len() - room), 17, false, Color::gray(80), Align::Center);
        }
        ui.hit(x, y0, col - 4, hh - 16 - y0, Action::OpenDay(dnum));
    }
}

fn draw_month(ui: &mut Ui, day: i32, today: i32, events: &[Event], tasks: &Tasks, hh: i32) {
    let (y, m, _) = date::to_ymd(day);
    let (ty, tm, _) = date::to_ymd(today);
    draw_stepper(ui, 80, &format!("{} {}", date::MONTHS[(m - 1) as usize], y), false, (y, m) != (ty, tm));
    let (col, top) = (137, 196);
    for (i, name) in date::WEEKDAYS.iter().enumerate() {
        ui.text(20 + i as i32 * col, 152, col, 36, name, 20, true, if i >= 5 { Color::gray(120) } else { Color::gray(60) }, Align::Center);
    }
    let cell_h = (hh - 16 - top) / 6;
    let start = date::monday_of(date::from_ymd(y, m, 1));
    for i in 0..42 {
        let dnum = start + i;
        let (x, cy) = (20 + (i % 7) * col, top + (i / 7) * cell_h);
        let in_month = date::to_ymd(dnum).1 == m;
        ui.fill(x, cy, col, cell_h, Color::gray(190));
        ui.fill(x + 1, cy + 1, col - 2, cell_h - 2, if in_month { Color::WHITE } else { Color::gray(243) });
        let num = date::to_ymd(dnum).2.to_string();
        if dnum == today {
            ui.round(x + 6, cy + 6, 50, 40, 20, ACCENT);
            ui.text(x + 6, cy + 6, 50, 40, &num, 22, true, Color::WHITE, Align::Center);
        } else {
            ui.text(x + 12, cy + 6, 50, 40, &num, 22, in_month, if in_month { Color::BLACK } else { Color::gray(150) }, Align::Left);
        }
        if tasks.for_day(dnum).any(|t| !t.done) {
            ui.round(x + col - 26, cy + 16, 16, 16, 8, TASK_COLOR);
        }
        let list: Vec<&Event> = events.iter().filter(|e| e.day == dnum).collect();
        let room = ((cell_h - 54) / 32).max(0) as usize;
        // When they do not all fit, the last line says how many more there are.
        let shown = if list.len() > room { room.saturating_sub(1) } else { list.len() };
        let mut ey = cy + 50;
        for e in list.iter().take(shown) {
            ui.chip(x + 4, ey, col - 8, 28, e.source, 5);
            ui.text(x + 13, ey, col - 20, 28, &e.title, 15, false, Color::BLACK, Align::Left);
            ey += 32;
        }
        if list.len() > shown {
            ui.text(x + 8, ey, col - 16, 28, &format!("+{} more", list.len() - shown), 15, false, Color::gray(80), Align::Left);
        }
        ui.hit(x, cy, col, cell_h, Action::OpenDay(dnum));
    }
}

fn draw_note(ui: &mut Ui, n: &Note, hh: i32) {
    if n.page > 0 {
        ui.button(772, 146, 56, 52, "<", false, Action::PageStep(-1));
    }
    ui.text(830, 146, 90, 52, &format!("Page {}", n.page + 1), 20, false, Color::gray(60), Align::Center);
    ui.button(924, 146, 56, 52, ">", false, Action::PageStep(1));

    ui.button(20, 142, 130, 60, "< Back", false, Action::CloseNote);
    ui.fill(166, 142, 10, 60, SOURCE_COLORS[n.source]);
    ui.text(190, 140, 570, 36, &n.title, 30, true, Color::BLACK, Align::Left);
    ui.text(190, 176, 570, 28, &n.sub, 19, false, Color::gray(70), Align::Left);
    ui.hline(20, 214, 960, SOURCE_COLORS[n.source]);
    let mut y = 290;
    while y < hh - 30 {
        ui.hline(40, y, 920, Color::gray(205));
        y += RULE;
    }
    ui.vline(112, 228, hh - 258, MARGIN_COLOR);
}

/// A ticked or empty box, as the tasks and the calendar lists use.
fn checkbox(ui: &mut Ui, x: i32, y: i32, on: bool, c: Color) {
    ui.fill(x, y, 34, 34, if on { c } else { Color::gray(60) });
    if on {
        let (a, b, d) = (ui.r(x + 7, y + 17, 0, 0), ui.r(x + 15, y + 26, 0, 0), ui.r(x + 29, y + 7, 0, 0));
        let w = 3.0 * ui.s;
        ui.c.line(a.x, a.y, b.x, b.y, w, Color::WHITE);
        ui.c.line(b.x, b.y, d.x, d.y, w, Color::WHITE);
    } else {
        ui.fill(x + 3, y + 3, 28, 28, Color::WHITE);
    }
}

fn draw_settings(ui: &mut Ui, personal: &[sync::CalendarInfo], show_holidays: bool, workday: &Workday, hh: i32) {
    ui.text(24, 84, 700, 56, "Settings", 34, true, Color::BLACK, Align::Left);
    ui.button(780, 86, 200, 54, "Sync now", false, Action::SyncNow);
    for i in [WORK, PERSONAL] {
        let y = 164 + i as i32 * 220;
        ui.fill(20, y, 960, 200, Color::gray(170));
        ui.fill(22, y + 2, 956, 196, Color::WHITE);
        ui.fill(20, y, 14, 200, SOURCE_COLORS[i]);
        let label = if i == WORK { "Work" } else { "Personal" };
        ui.text(56, y + 10, 600, 44, &format!("{label}: {}", sync::PROVIDER_NAMES[i]), 28, true, SOURCE_COLORS[i], Align::Left);
        ui.text(56, y + 58, 900, 44, &sync::status(i), 24, false, Color::BLACK, Align::Left);
        let connected = sync::connected(i);
        ui.button(56, y + 122, 220, 58, if connected { "Reconnect" } else { "Connect" }, !connected, Action::Connect(i));
        if connected {
            ui.button(292, y + 122, 220, 58, "Disconnect", false, Action::Disconnect(i));
        }
    }
    // Holidays need no account: they are worked out on the Kindle.
    checkbox(ui, 24, 621, show_holidays, SOURCE_COLORS[HOLIDAYS]);
    ui.text(70, 612, 700, 52, "US holidays", 26, true, SOURCE_COLORS[HOLIDAYS], Align::Left);
    ui.hit(24, 612, 700, 54, Action::ToggleHolidays);
    // The Day screen's workday lines: on or off, which days, and from when to when.
    let wy = 668;
    checkbox(ui, 24, wy + 9, workday.on, Color::gray(40));
    ui.text(70, wy, 130, 52, "Workday", 26, true, Color::gray(40), Align::Left);
    ui.hit(24, wy, 170, 54, Action::ToggleWorkday);
    for (i, letter) in ["M", "T", "W", "T", "F", "S", "S"].into_iter().enumerate() {
        ui.button(204 + i as i32 * 46, wy + 4, 42, 46, letter, workday.days[i], Action::ToggleWorkdayDay(i));
    }
    for (which, x, minutes) in [(0, 540, workday.start), (1, 766, workday.end)] {
        ui.button(x, wy + 4, 42, 46, "-", false, Action::WorkdayStep(which, -WORKDAY_STEP));
        ui.text(x + 44, wy, 126, 52, &date::hhmm(minutes), 20, false, Color::BLACK, Align::Center);
        ui.button(x + 172, wy + 4, 42, 46, "+", false, Action::WorkdayStep(which, WORKDAY_STEP));
    }
    // The iCloud account's calendars: tap one to hide it or show it again.
    let mut y = 736;
    if !personal.is_empty() {
        ui.text(24, y, 956, 44, "iCloud calendars shown (tap to change)", 26, true, SOURCE_COLORS[PERSONAL], Align::Left);
        y += 52;
        let rows = ((hh - 250 - y) / 56).max(1) as usize;
        for (n, c) in personal.iter().take(rows * 2).enumerate() {
            let (x, cy) = (24 + (n / rows) as i32 * 480, y + (n % rows) as i32 * 56);
            checkbox(ui, x, cy + 9, c.shown, SOURCE_COLORS[PERSONAL]);
            ui.text(x + 46, cy, 330, 52, &c.name, 22, false, if c.shown { Color::BLACK } else { Color::gray(120) }, Align::Left);
            ui.text(x + 380, cy, 80, 52, &c.events.to_string(), 20, false, Color::gray(100), Align::Right);
            ui.hit(x, cy, 470, 54, Action::ToggleCalendar(c.id.clone()));
        }
        y += rows.min(personal.len()) as i32 * 56 + 20;
    }
    let help = [
        "Both calendars are read-only: the planner never changes or deletes an event.",
        "Work: register an Entra app (public client, delegated Calendars.Read) and enter its",
        "application ID here. Then sign in on your phone with the code this screen shows.",
        "Personal: create an app-specific password at account.apple.com and enter it here.",
        "Sign-in details stay on this Kindle, outside the storage a computer sees over USB.",
        "Disconnect removes them from the Kindle. It does not revoke them at Microsoft or Apple.",
    ];
    for (i, line) in help.iter().enumerate() {
        ui.text(24, y.max(hh - 244) + i as i32 * 38, 956, 36, line, 20, false, Color::gray(70), Align::Left);
    }
}

/// Sample events around `today`, for screenshots and for trying the app before connecting.
pub fn demo_events(today: i32) -> Vec<Event> {
    let e = |d: i32, start: i32, end: i32, title: &str, source: usize| Event {
        key: format!("demo-{}-{}-{}", d + 100, start.max(0), source),
        day: today + d,
        start,
        end,
        title: title.into(),
        source,
        cal: String::new(),
        cal_name: String::new(),
    };
    vec![
        e(0, 9 * 60, 9 * 60 + 30, "Stand-up", WORK),
        e(0, 10 * 60, 11 * 60 + 30, "Quarterly planning", WORK),
        e(0, 11 * 60, 12 * 60, "Vendor call", WORK),
        e(0, 12 * 60 + 30, 13 * 60 + 30, "Lunch with Sam", PERSONAL),
        e(0, 15 * 60, 16 * 60, "Design review", WORK),
        e(0, 18 * 60, 19 * 60, "Gym", PERSONAL),
        e(0, -1, -1, "Rent due", PERSONAL),
        e(1, 9 * 60, 9 * 60 + 30, "Stand-up", WORK),
        e(1, 14 * 60, 15 * 60, "1:1 with manager", WORK),
        e(1, 17 * 60 + 30, 18 * 60 + 30, "Dentist", PERSONAL),
        e(2, 9 * 60, 9 * 60 + 30, "Stand-up", WORK),
        e(2, 13 * 60, 16 * 60, "Customer workshop", WORK),
        e(3, 19 * 60, 21 * 60, "Dinner at Ana's", PERSONAL),
        e(4, -1, -1, "Company holiday", WORK),
        e(5, 10 * 60, 11 * 60, "Farmers market", PERSONAL),
        e(-2, 16 * 60, 17 * 60, "Budget review", WORK),
        e(9, 8 * 60, 9 * 60, "Flight to Denver", PERSONAL),
        e(9, -1, -1, "Conference", WORK),
        e(10, -1, -1, "Conference", WORK),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> (App, PathBuf) {
        let dir = std::env::temp_dir().join(format!("planner-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut a = App::new(1000, 1334, &dir);
        a.today = date::from_ymd(2026, 12, 21);
        a.day = a.today;
        a.set_events(demo_events(a.today));
        a.render();
        (a, dir)
    }

    fn tap(a: &mut App, want: impl Fn(&Action) -> bool) -> Option<Damage> {
        let (x, y) = a.find(want).expect("something to tap");
        a.touch(Phase::Down, x, y);
        a.touch(Phase::Up, x, y)
    }

    fn write(a: &mut App, from: (i32, i32), to: (i32, i32)) {
        a.pen(Phase::Down, from.0, from.1, 200, false);
        a.pen(Phase::Move, (from.0 + to.0) / 2, (from.1 + to.1) / 2, 200, false);
        a.pen(Phase::Up, to.0, to.1, 200, false);
    }

    #[test]
    fn tabs_and_stepping() {
        let (mut a, dir) = app("tabs");
        assert_eq!(tap(&mut a, |x| *x == Action::Go(Tab::Month)).unwrap().mode, Refresh::Full);
        assert_eq!(a.tab, Tab::Month);
        tap(&mut a, |x| *x == Action::Step(1));
        assert_eq!(date::to_ymd(a.day), (2027, 1, 21));
        tap(&mut a, |x| *x == Action::Today);
        assert_eq!(a.day, a.today);
        // a date in the grid opens that day
        let target = date::from_ymd(2026, 12, 24);
        tap(&mut a, |x| *x == Action::OpenDay(target));
        assert_eq!((a.tab, a.day), (Tab::Day, target));
        // a swipe to the left is the next day
        a.touch(Phase::Down, 700, 900);
        a.touch(Phase::Up, 300, 910);
        assert_eq!(a.day, target + 1);
        a.act(Action::Go(Tab::Week));
        a.act(Action::Step(-1));
        assert_eq!(a.day, target + 1 - 7);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ink_is_black_live_then_coloured_and_kept() {
        let (mut a, dir) = app("ink");
        a.act(Action::Tool(ToolChoice::Pen(2)));
        let d = a.pen(Phase::Down, 700, 1000, 200, false).unwrap();
        assert_eq!(d.mode, Refresh::Ink);
        a.pen(Phase::Move, 760, 1000, 200, false);
        let d = a.pen(Phase::Up, 820, 1000, 200, false).unwrap();
        assert!(d.rect.w < 200 && d.rect.h < 60, "only the new piece is refreshed: {:?}", d.rect);
        assert_eq!(a.frame().pixel(760, 1000), Color::BLACK, "live ink");
        assert_eq!(a.page.strokes.len(), 1);

        let d = a.settle().unwrap();
        assert_eq!(d.mode, Refresh::Color);
        assert!(d.rect.contains(700, 1000) && d.rect.contains(820, 1000));
        assert_eq!(a.frame().pixel(760, 1000), INK_COLORS[2], "settled in the pen's colour");
        assert!(ink::exists(&dir, "day-20261221"), "saved when it settles");

        // Another day has its own page; coming back brings the ink back.
        a.act(Action::Step(1));
        assert!(a.page.strokes.is_empty());
        assert_ne!(a.frame().pixel(760, 1000), INK_COLORS[2]);
        a.act(Action::Step(-1));
        assert_eq!(a.page.strokes.len(), 1);
        assert_eq!(a.frame().pixel(760, 1000), INK_COLORS[2]);

        // The eraser takes the whole stroke and gives the page back.
        let before = a.base.pixel(760, 1000);
        a.act(Action::Tool(ToolChoice::Eraser));
        let d = a.pen(Phase::Down, 790, 1002, 100, false).unwrap();
        a.pen(Phase::Up, 790, 1002, 0, false);
        assert!(d.rect.contains(760, 1000));
        assert!(a.page.strokes.is_empty());
        assert_eq!(a.frame().pixel(760, 1000), before);
        a.settle();
        assert!(!ink::exists(&dir, "day-20261221"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pen_writes_only_below_the_toolbar_and_taps_above_it() {
        let (mut a, dir) = app("penarea");
        // the pen on a tab is a tap
        let (x, y) = a.find(|x| *x == Action::Go(Tab::Week)).unwrap();
        a.pen(Phase::Down, x, y, 200, false);
        a.pen(Phase::Up, x, y, 0, false);
        assert_eq!(a.tab, Tab::Week);
        // and the week has no writing surface
        write(&mut a, (300, 800), (400, 800));
        assert!(a.page.strokes.is_empty());
        // the pen's eraser end erases whatever tool is chosen
        a.act(Action::Go(Tab::Day));
        write(&mut a, (700, 1000), (800, 1000));
        assert_eq!(a.page.strokes.len(), 1);
        a.pen(Phase::Down, 750, 1000, 100, true);
        a.pen(Phase::Up, 750, 1000, 0, true);
        assert!(a.page.strokes.is_empty());
        // the pen's side button highlights whatever tool is chosen, the eraser included
        for choice in [ToolChoice::Pen(2), ToolChoice::Eraser] {
            a.tool = choice;
            a.pen_button = true;
            write(&mut a, (700, 1000), (800, 1000));
            a.pen_button = false;
            let s = a.page.strokes.last().unwrap();
            assert_eq!((s.tool, s.color, s.width), (Tool::Highlighter, HIGHLIGHTS[a.highlight], HIGHLIGHT_WIDTHS[a.size]));
            assert_eq!(a.tool, choice, "the toolbar's choice is untouched");
        }
        assert_eq!(a.page.strokes.len(), 2);
        // and with the button let go the chosen tool is back
        a.tool = ToolChoice::Pen(2);
        write(&mut a, (700, 1200), (800, 1200));
        assert_eq!(a.page.strokes.last().unwrap().tool, Tool::Pen);
        a.settle();
        a.page.strokes.clear();
        // a resting hand does nothing while the pen is down
        a.pen(Phase::Down, 700, 1000, 200, false);
        let (x, y) = a.find(|x| *x == Action::Go(Tab::Month)).unwrap();
        a.touch(Phase::Down, x, y);
        assert!(a.touch(Phase::Up, x, y).is_none());
        assert_eq!(a.tab, Tab::Day);
        a.pen(Phase::Up, 720, 1000, 0, false);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn meeting_notes_have_their_own_pages() {
        let (mut a, dir) = app("notes");
        tap(&mut a, |x| matches!(x, Action::OpenNote(n) if n.title == "Design review"));
        let note = a.note.clone().unwrap();
        assert_eq!(note.source, WORK);
        assert!(note.sub.contains("3:00 PM - 4:00 PM"), "{}", note.sub);
        write(&mut a, (300, 600), (500, 620));
        tap(&mut a, |x| *x == Action::PageStep(1));
        assert_eq!(a.note.as_ref().unwrap().page, 1);
        assert!(a.page.strokes.is_empty(), "page 2 starts empty");
        assert!(ink::exists(&dir, &note.key), "page 1 was saved on leaving it");
        write(&mut a, (300, 600), (500, 620));
        write(&mut a, (300, 700), (500, 720));
        tap(&mut a, |x| *x == Action::Undo);
        assert_eq!(a.page.strokes.len(), 1);
        tap(&mut a, |x| *x == Action::CloseNote);
        assert!(a.note.is_none());
        assert!(ink::exists(&dir, &format!("{}-p2", note.key)));
        assert_eq!(ink::load(&dir, &format!("{}-p2", note.key)).strokes.len(), 1);
        // the day's own page is untouched by the meeting's notes
        assert!(a.page.strokes.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn typing_a_task() {
        let (mut a, dir) = app("task");
        tap(&mut a, |x| *x == Action::AddTask);
        assert!(a.find(|x| *x == Action::Go(Tab::Week)).is_none(), "nothing behind the keyboard can be tapped");
        for ch in "Buy milk".chars() {
            if ch.is_ascii_uppercase() {
                // the task field starts with Shift on; later capitals need it tapped
                if a.find(|x| *x == Action::Key(ch)).is_none() {
                    tap(&mut a, |x| *x == Action::Shift);
                }
            }
            let d = tap(&mut a, |x| *x == Action::Key(ch)).unwrap();
            assert_eq!(d.mode, Refresh::Ui);
            assert!(d.rect.h < a.h, "only the keyboard is refreshed");
        }
        tap(&mut a, |x| *x == Action::Symbols);
        tap(&mut a, |x| *x == Action::Key('!'));
        tap(&mut a, |x| *x == Action::Backspace);
        tap(&mut a, |x| *x == Action::Next);
        let t: Vec<Task> = a.tasks.for_day(a.day).cloned().collect();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].title, "Buy milk");
        let id = t[0].id;
        tap(&mut a, |x| *x == Action::ToggleTask(id));
        assert!(a.tasks.items[0].done);
        tap(&mut a, |x| *x == Action::RemoveTask(id));
        assert!(a.tasks.items.is_empty());
        // Cancel adds nothing
        tap(&mut a, |x| *x == Action::AddTask);
        tap(&mut a, |x| *x == Action::Key('Z'));
        tap(&mut a, |x| *x == Action::Cancel);
        assert!(a.tasks.items.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tip_sizes_and_highlight_colours() {
        let (mut a, dir) = app("sizes");
        let width_at = |a: &App, x: i32, y: i32| (y - 30..y + 30).filter(|&yy| a.frame().pixel(x, yy) != a.base.pixel(x, yy)).count();
        let d = tap(&mut a, |x| *x == Action::Size(0)).unwrap();
        assert!(d.rect.h < a.h / 8, "only the toolbar is refreshed");
        write(&mut a, (660, 900), (760, 900));
        tap(&mut a, |x| *x == Action::Size(2));
        write(&mut a, (660, 1000), (760, 1000));
        a.settle();
        let (fine, broad) = (width_at(&a, 710, 900), width_at(&a, 710, 1000));
        assert!(fine >= 1 && broad >= fine + 2, "fine {fine} px, broad {broad} px");
        assert!(a.page.strokes[0].width < a.page.strokes[1].width);

        // Highlight: the first tap chooses it, each further tap changes its colour.
        tap(&mut a, |x| *x == Action::Tool(ToolChoice::Highlighter));
        assert_eq!((a.tool, a.highlight), (ToolChoice::Highlighter, 0));
        tap(&mut a, |x| *x == Action::Tool(ToolChoice::Highlighter));
        assert_eq!(a.highlight, 1);
        write(&mut a, (660, 1100), (760, 1100));
        a.settle();
        let s = a.page.strokes.last().unwrap();
        assert_eq!((s.tool, s.color, s.width), (Tool::Highlighter, HIGHLIGHTS[1], HIGHLIGHT_WIDTHS[2]));
        assert_eq!(a.frame().pixel(710, 1100), HIGHLIGHTS[1], "over white paper the highlight is its own colour");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn workday_lines_are_configurable() {
        let (mut a, dir) = app("workday");
        // The dark line is 4 units tall; a plain hour line is one pixel.
        let dark_rows = |a: &App| (a.h / 5..a.h).filter(|&y| a.base.pixel(a.w * 300 / 1000, y) == Color::gray(40)).count();
        a.day = date::from_ymd(2026, 12, 23); // a Wednesday with nothing at 8:00 or 4:30
        a.set_events(Vec::new());
        a.show_holidays = false;
        a.set_events(Vec::new());
        a.act(Action::Go(Tab::Day));
        let both = dark_rows(&a);
        assert!(both >= 6, "two lines: {both} rows");
        // off for Wednesdays only
        a.act(Action::Go(Tab::Settings));
        tap(&mut a, |x| *x == Action::ToggleWorkdayDay(2));
        a.act(Action::Go(Tab::Day));
        assert_eq!(dark_rows(&a), 0);
        a.act(Action::Step(1));
        assert_eq!(dark_rows(&a), both, "Thursday still has them");
        // times move in steps, stay in order and inside the hours shown
        a.act(Action::Go(Tab::Settings));
        tap(&mut a, |x| *x == Action::WorkdayStep(0, WORKDAY_STEP));
        tap(&mut a, |x| *x == Action::WorkdayStep(1, -WORKDAY_STEP));
        assert_eq!((a.workday.start, a.workday.end), (8 * 60 + 15, 16 * 60 + 15));
        for _ in 0..60 {
            a.act(Action::WorkdayStep(0, WORKDAY_STEP));
        }
        assert_eq!(a.workday.start, a.workday.end - WORKDAY_STEP);
        for _ in 0..60 {
            a.act(Action::WorkdayStep(1, WORKDAY_STEP));
            a.act(Action::WorkdayStep(0, -WORKDAY_STEP));
        }
        assert_eq!((a.workday.start, a.workday.end), (FIRST_HOUR * 60, (FIRST_HOUR + HOURS) * 60));
        // all off, and remembered by a new start
        tap(&mut a, |x| *x == Action::ToggleWorkday);
        a.act(Action::Go(Tab::Day));
        assert_eq!(dark_rows(&a), 0);
        let again = App::new(1000, 1334, &dir);
        assert_eq!(again.workday, a.workday);
        assert!(!again.workday.on && !again.workday.days[2]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn holidays_show_and_can_be_turned_off() {
        let (mut a, dir) = app("holidays");
        let christmas = date::from_ymd(2026, 12, 25);
        let has = |a: &App| a.events.iter().any(|e| e.day == christmas && e.title == "Christmas Day" && e.source == HOLIDAYS);
        assert!(has(&a), "on by default");
        a.act(Action::Go(Tab::Settings));
        tap(&mut a, |x| *x == Action::ToggleHolidays);
        assert!(!has(&a) && !a.show_holidays);
        assert!(a.events.iter().any(|e| e.source == WORK), "the other calendars stay");
        // remembered by a new start
        assert!(!App::new(1000, 1334, &dir).show_holidays);
        tap(&mut a, |x| *x == Action::ToggleHolidays);
        assert!(has(&a));
        assert!(App::new(1000, 1334, &dir).show_holidays);
        // a synced refresh neither doubles nor drops them
        let events = a.events.clone();
        a.set_events(events);
        assert_eq!(a.events.iter().filter(|e| e.day == christmas && e.source == HOLIDAYS).count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn screens_use_the_calendars_colours() {
        let (mut a, dir) = app("colours");
        let count = |a: &App, c: Color| a.frame().px.chunks_exact(3).filter(|p| p[0] == c.0 && p[1] == c.1 && p[2] == c.2).count();
        for tab in [Tab::Day, Tab::Week, Tab::Month] {
            a.act(Action::Go(tab));
            assert!(count(&a, SOURCE_COLORS[WORK]) > 50, "{tab:?}: work");
            assert!(count(&a, SOURCE_COLORS[PERSONAL]) > 50, "{tab:?}: personal");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
