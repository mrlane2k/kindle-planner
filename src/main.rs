//! Planner: a colour day/week/month planner with handwriting for the Kindle Scribe Colorsoft.
//!
//!   planner [--data DIR]                 run on the Kindle (the `kindle` build only)
//!   planner --shots DIR [--size WxH]     write a PNG of every screen, with sample events
//!   planner --icon FILE                  write the Library cover (build.sh puts it in the launcher)
// The host build has no screen and no main loop, so what only the Kindle's loop calls looks unused there.
#![cfg_attr(not(feature = "kindle"), allow(dead_code))]

mod app;
mod date;
mod gfx;
mod holidays;
mod ink;
#[cfg(feature = "kindle")]
mod kindle;
mod platform;
mod store;
mod sync;

use app::{Action, App, Tab, ToolChoice};
use platform::Phase;
use std::path::{Path, PathBuf};

fn save_png(c: &gfx::Canvas, path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), c.w as u32, c.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&c.px).map_err(|e| e.to_string())
}

/// Handwriting for the screenshots: a wavy line from (x, y), `len` pixels long.
fn scribble(app: &mut App, x: i32, y: i32, len: i32, amp: f32) {
    let s = app.w as f32 / 1000.0;
    app.pen(Phase::Down, x, y, 180, false);
    let steps = len / 6;
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let px = x + (t * len as f32) as i32;
        let py = y + ((t * len as f32 / (9.0 * s)).sin() * amp * s) as i32;
        let pressure = 120 + ((t * 20.0).sin() * 90.0) as i32;
        app.pen(if i == steps { Phase::Up } else { Phase::Move }, px, py, pressure.clamp(30, 255) as u8, false);
    }
}

fn shots(out: &Path, w: i32, h: i32) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let data = std::env::temp_dir().join(format!("planner-shots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    sync::init(data.join("private"), false);
    let mut app = App::new(w, h, &data);
    let u = |v: i32| v * w / 1000;
    app.set_events(app::demo_events(app.day));
    app.act(Action::AddTask);
    for ch in ['C', 'a', 'l', 'l', ' ', 'p', 'l', 'u', 'm', 'b', 'e', 'r'] {
        app.act(Action::Key(ch));
    }
    app.render();
    save_png(app.frame(), &out.join("keyboard.png"))?;
    app.act(Action::Next);

    // Notes in three colours and a highlight, beside the schedule.
    for (i, (tool, y)) in [(ToolChoice::Pen(1), 760), (ToolChoice::Pen(2), 822), (ToolChoice::Pen(3), 884)].into_iter().enumerate() {
        app.act(Action::Tool(tool));
        scribble(&mut app, u(640), u(y - 14), u(250 - 40 * i as i32), 9.0);
    }
    app.act(Action::Tool(ToolChoice::Highlighter));
    scribble(&mut app, u(640), u(808), u(150), 0.0);
    app.act(Action::Tool(ToolChoice::Pen(0)));
    scribble(&mut app, u(380), u(560), u(180), 7.0);
    app.settle();
    save_png(app.frame(), &out.join("day.png"))?;

    if let Some((x, y)) = app.find(|a| matches!(a, Action::OpenNote(n) if n.title == "Quarterly planning")) {
        app.touch(Phase::Down, x, y);
        app.touch(Phase::Up, x, y);
        app.act(Action::Tool(ToolChoice::Pen(1)));
        for row in 0..4 {
            scribble(&mut app, u(130), u(276 + row * 62), u(520 - row * 70), 8.0);
        }
        app.act(Action::Tool(ToolChoice::Pen(2)));
        scribble(&mut app, u(130), u(276 + 5 * 62), u(300), 8.0);
        app.settle();
        save_png(app.frame(), &out.join("note.png"))?;
    }
    // The Calendars screen with an account's calendars listed, one of them hidden.
    let mut personal: Vec<sync::Event> = app::demo_events(app.day).into_iter().filter(|e| e.source == sync::PERSONAL).collect();
    for (n, e) in personal.iter_mut().enumerate() {
        let (id, name) = [("c-01", "Home"), ("c-02", "Family"), ("c-03", "US Holidays")][n % 3];
        (e.cal, e.cal_name) = (id.into(), name.into());
    }
    sync::set_cached(sync::PERSONAL, personal);
    sync::toggle_calendar("c-03");
    for (tab, name) in [(Tab::Week, "week.png"), (Tab::Month, "month.png"), (Tab::Calendars, "calendars.png")] {
        app.act(Action::Go(tab));
        save_png(app.frame(), &out.join(name))?;
    }
    let _ = std::fs::remove_dir_all(&data);
    println!("wrote screenshots to {}", out.display());
    Ok(())
}

/// The cover the Kindle's Library shows for the launcher: a small planner page, in the app's colours.
fn icon(path: &Path) -> Result<(), String> {
    use gfx::{Align, Canvas, Color, Rect};
    let (w, h) = (300, 420);
    let mut c = Canvas::new(w, h);
    c.fill(c.bounds(), Color::WHITE);
    // the page, with a dark edge the Library's white background sets off
    c.round_rect(Rect::new(6, 6, w - 12, h - 12), 22, Color::gray(40));
    c.round_rect(Rect::new(11, 11, w - 22, h - 22), 18, Color::WHITE);
    // header band, with the day in a red tile as on a desk calendar
    c.round_rect(Rect::new(11, 11, w - 22, 96), 18, Color(0, 84, 196));
    c.fill(Rect::new(11, 70, w - 22, 37), Color(0, 84, 196));
    c.text_in(Rect::new(28, 22, 190, 74), "Planner", 44.0, true, Color::WHITE, Align::Left);
    // a week strip: today marked
    for i in 0..5 {
        let x = 28 + i * 50;
        let today = i == 1;
        c.round_rect(Rect::new(x, 124, 42, 42), 10, if today { Color(196, 30, 58) } else { Color::gray(225) });
        c.text_in(Rect::new(x, 124, 42, 42), ["M", "T", "W", "T", "F"][i as usize], 22.0, true, if today { Color::WHITE } else { Color::gray(70) }, Align::Center);
    }
    // events in the two calendars' colours
    let rows = [(186, 0, 170), (226, 1, 120), (266, 0, 214), (306, 1, 150)];
    for (y, source, len) in rows {
        let col = app::SOURCE_COLORS[source];
        c.round_rect(Rect::new(28, y, len, 30), 6, col.tint(190));
        c.fill(Rect::new(28, y, 8, 30), col);
    }
    // and a line of handwriting
    let all = c.bounds();
    let mut prev = (34.0f32, 376.0f32);
    for i in 1..=60 {
        let t = i as f32 / 60.0;
        let p = (34.0 + t * 210.0, 376.0 - (t * 22.0).sin() * 9.0 - t * 6.0);
        c.capsule(prev.0, prev.1, 2.2, p.0, p.1, 2.2, Color(120, 40, 170), gfx::Blend::Over, all);
        prev = p;
    }
    save_png(&c, path)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if let Some(out) = value("--icon") {
        if let Err(e) = icon(&PathBuf::from(out)) {
            eprintln!("planner: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(out) = value("--shots") {
        // The Scribe Colorsoft's panel, unless told otherwise.
        let (w, h) = value("--size")
            .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
            .unwrap_or((1986, 2648));
        if let Err(e) = shots(&PathBuf::from(out), w, h) {
            eprintln!("planner: {e}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(feature = "kindle")]
    {
        let data = PathBuf::from(value("--data").unwrap_or_else(|| "/mnt/us/planner".into()));
        if let Err(e) = kindle::run(&data) {
            eprintln!("planner: {e}");
            std::process::exit(1);
        }
    }
    #[cfg(not(feature = "kindle"))]
    {
        eprintln!("This build has no screen: it is for tests and screenshots.\n  planner --shots DIR [--size WxH]");
        std::process::exit(2);
    }
}
