//! What the planner keeps on the Kindle's storage besides ink: the typed tasks.
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Writes a file whole: to a temporary name, flushed, then renamed over the old one.
/// The dark lines that mark the working day on the Day screen. Times are minutes past midnight.
/// Kept in `<data>/workday.conf`, which can also be edited by hand:
///
/// ```text
/// lines on
/// days mon tue wed thu fri
/// start 8:00
/// end 16:30
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Workday {
    pub on: bool,
    /// Monday first.
    pub days: [bool; 7],
    pub start: i32,
    pub end: i32,
}

const DAY_WORDS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

impl Default for Workday {
    fn default() -> Self {
        Workday { on: true, days: [true, true, true, true, true, false, false], start: 8 * 60, end: 16 * 60 + 30 }
    }
}

impl Workday {
    /// Reads the settings text. Anything missing or not understood keeps its default.
    pub fn parse(text: &str) -> Workday {
        let mut w = Workday::default();
        let time = |s: &str| -> Option<i32> {
            let (h, m) = s.split_once(':').unwrap_or((s, "0"));
            let (h, m) = (h.trim().parse::<i32>().ok()?, m.trim().parse::<i32>().ok()?);
            ((0..=24).contains(&h) && (0..60).contains(&m) && h * 60 + m <= 24 * 60).then_some(h * 60 + m)
        };
        for line in text.lines() {
            let line = line.trim().to_ascii_lowercase();
            let (key, value) = line.split_once(char::is_whitespace).unwrap_or((line.as_str(), ""));
            let value = value.trim();
            match key {
                "lines" => w.on = value != "off",
                "days" => w.days = std::array::from_fn(|i| value.split([' ', ',']).any(|d| d == DAY_WORDS[i])),
                "start" => w.start = time(value).unwrap_or(w.start),
                "end" => w.end = time(value).unwrap_or(w.end),
                _ => {}
            }
        }
        if w.start >= w.end {
            (w.start, w.end) = (Workday::default().start, Workday::default().end);
        }
        w
    }

    pub fn to_text(&self) -> String {
        let days: Vec<&str> = (0..7).filter(|&i| self.days[i]).map(|i| DAY_WORDS[i]).collect();
        format!("lines {}\ndays {}\nstart {}:{:02}\nend {}:{:02}\n", if self.on { "on" } else { "off" }, days.join(" "), self.start / 60, self.start % 60, self.end / 60, self.end % 60)
    }

    pub fn load(dir: &Path) -> Workday {
        std::fs::read_to_string(dir.join("workday.conf")).map(|t| Workday::parse(&t)).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        write_atomic(&dir.join("workday.conf"), self.to_text().as_bytes())
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: u32,
    pub day: i32,
    pub title: String,
    pub done: bool,
}

pub struct Tasks {
    path: PathBuf,
    pub items: Vec<Task>,
    next_id: u32,
}

const MAX_TASKS: usize = 5000;
pub const MAX_TITLE: usize = 80;

impl Tasks {
    pub fn load(dir: &Path) -> Tasks {
        let path = dir.join("tasks.json");
        let mut items = Vec::new();
        if let Some(v) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            for t in v["tasks"].as_array().map(Vec::as_slice).unwrap_or_default().iter().take(MAX_TASKS) {
                if let (Some(id), Some(day), Some(title)) = (t["id"].as_u64(), t["day"].as_i64(), t["title"].as_str()) {
                    let title: String = title.chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect();
                    items.push(Task { id: id as u32, day: day as i32, title, done: t["done"].as_bool().unwrap_or(false) });
                }
            }
        }
        let next_id = items.iter().map(|t| t.id).max().map_or(1, |m| m + 1);
        Tasks { path, items, next_id }
    }

    fn save(&self) {
        let tasks: Vec<Value> = self.items.iter().map(|t| json!({"id": t.id, "day": t.day, "title": t.title, "done": t.done})).collect();
        if let Err(e) = write_atomic(&self.path, json!({"tasks": tasks}).to_string().as_bytes()) {
            eprintln!("planner: could not save tasks: {e}");
        }
    }

    pub fn for_day(&self, day: i32) -> impl Iterator<Item = &Task> {
        self.items.iter().filter(move |t| t.day == day)
    }

    pub fn add(&mut self, day: i32, title: &str) {
        let title = title.trim();
        if title.is_empty() || self.items.len() >= MAX_TASKS {
            return;
        }
        self.items.push(Task { id: self.next_id, day, title: title.chars().take(MAX_TITLE).collect(), done: false });
        self.next_id += 1;
        self.save();
    }

    pub fn toggle(&mut self, id: u32) {
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            t.done = !t.done;
            self.save();
        }
    }

    pub fn remove(&mut self, id: u32) {
        self.items.retain(|t| t.id != id);
        self.save();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn workday_settings() {
        use super::Workday;
        let d = Workday::default();
        assert_eq!((d.on, d.start, d.end, d.days), (true, 480, 990, [true, true, true, true, true, false, false]));
        assert_eq!(Workday::parse(&d.to_text()), d);
        let w = Workday::parse("Lines off\r\ndays mon, wed sat\nstart 9\nend 17:45\nnonsense\n");
        assert_eq!((w.on, w.start, w.end), (false, 540, 1065));
        assert_eq!(w.days, [true, false, true, false, false, true, false]);
        assert_eq!(Workday::parse(&w.to_text()), w);
        // times that make no sense fall back to the usual day
        assert_eq!(Workday::parse("start 18:00\nend 9:00\n"), d);
        assert_eq!(Workday::parse("start 25:00\nend banana\n"), d);
        assert_eq!(Workday::parse(""), d);
    }

    use super::*;

    #[test]
    fn tasks_persist() {
        let dir = std::env::temp_dir().join(format!("planner-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut t = Tasks::load(&dir);
        t.add(100, "  Call the bank ");
        t.add(100, "");
        t.add(101, "Other day");
        let id = t.items[0].id;
        t.toggle(id);
        let t = Tasks::load(&dir);
        assert_eq!(t.for_day(100).count(), 1);
        assert_eq!(t.items[0], Task { id, day: 100, title: "Call the bank".into(), done: true });
        let mut t = t;
        t.remove(id);
        t.add(100, "New");
        assert_ne!(t.items.last().unwrap().id, id, "ids are not reused within a session");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
