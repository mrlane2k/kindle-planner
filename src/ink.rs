//! Handwriting: strokes kept as points (never as a picture), one small file per page.
//!
//! Points are stored in page units, 10000 across the page's width, so a page reads the same on a
//! screen of another size. A page's file is `ink/<key>.ink` under the data folder, where the key
//! is a day ("day-20261221") or a meeting's key from the calendar, with "-p2" and so on for
//! further pages.
use crate::gfx::{Blend, Canvas, Color, Rect};
use std::path::{Path, PathBuf};

pub const UNITS: f32 = 10000.0;
const MAGIC: &[u8; 4] = b"PINK";
const VERSION: u8 = 1;
const MAX_STROKES: usize = 20000;
const MAX_POINTS: usize = 20000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Pen,
    Highlighter,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Point {
    pub x: u16,
    pub y: u16,
    /// 0..=255
    pub pressure: u8,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Stroke {
    pub tool: Tool,
    pub color: Color,
    /// Full width at full pressure, in page units.
    pub width: u16,
    pub points: Vec<Point>,
}

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Page {
    pub strokes: Vec<Stroke>,
}

/// Maps page units to screen pixels: the page is `scale` pixels per unit, at (ox, oy).
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub ox: f32,
    pub oy: f32,
    pub scale: f32,
}

impl View {
    /// A page as wide as the screen, starting at the screen's top left.
    pub fn full_width(screen_w: i32) -> View {
        View { ox: 0.0, oy: 0.0, scale: screen_w as f32 / UNITS }
    }
    pub fn to_page(&self, x: f32, y: f32, pressure: u8) -> Point {
        let u = |v: f32| (v / self.scale).round().clamp(0.0, 65535.0) as u16;
        Point { x: u(x - self.ox), y: u(y - self.oy), pressure }
    }
    pub fn px(&self, p: Point) -> (f32, f32) {
        (self.ox + p.x as f32 * self.scale, self.oy + p.y as f32 * self.scale)
    }
}

impl Stroke {
    /// The radius in pixels at a point: pens thin out with light pressure, highlighters do not.
    fn radius(&self, p: Point, view: &View) -> f32 {
        let full = self.width as f32 * view.scale / 2.0;
        match self.tool {
            Tool::Highlighter => full,
            Tool::Pen => (full * (0.35 + 0.65 * p.pressure as f32 / 255.0)).max(0.6),
        }
    }
    fn blend(&self) -> Blend {
        match self.tool {
            Tool::Pen => Blend::Over,
            Tool::Highlighter => Blend::Multiply,
        }
    }

    /// Draws the piece of the stroke that ends at point `i` (the dot itself when i is 0).
    /// Returns the pixels touched.
    pub fn draw_segment(&self, c: &mut Canvas, view: &View, i: usize, clip: Rect) -> Rect {
        let b = self.points[i];
        let a = if i == 0 { b } else { self.points[i - 1] };
        let (ax, ay) = view.px(a);
        let (bx, by) = view.px(b);
        c.capsule(ax, ay, self.radius(a, view), bx, by, self.radius(b, view), self.color, self.blend(), clip)
    }

    pub fn draw(&self, c: &mut Canvas, view: &View, clip: Rect) {
        if self.tool == Tool::Pen {
            for i in 0..self.points.len() {
                self.draw_segment(c, view, i, clip);
            }
            return;
        }
        // A highlighter darkens what is under it once, however often the stroke crosses itself:
        // its shape is drawn on a scratch canvas first, and the page takes the colour through it.
        let area = self.bounds(view).intersect(clip).intersect(c.bounds());
        if area.is_empty() {
            return;
        }
        let mut mask = Canvas::new(area.w, area.h);
        let shifted = View { ox: view.ox - area.x as f32, oy: view.oy - area.y as f32, scale: view.scale };
        let solid = Stroke { tool: Tool::Pen, color: Color::BLACK, width: self.width, points: Vec::new() };
        let all = mask.bounds();
        for pair in self.points.windows(2).chain(std::iter::once(&self.points[..1])) {
            let (a, b) = (pair[0], pair[pair.len() - 1]);
            let ((ax, ay), (bx, by)) = (shifted.px(a), shifted.px(b));
            let r = self.radius(a, view);
            mask.capsule(ax, ay, r, bx, by, r, solid.color, Blend::Over, all);
        }
        for y in 0..area.h {
            for x in 0..area.w {
                let cover = 255 - mask.px[((y * area.w + x) * 3) as usize] as u32;
                if cover == 0 {
                    continue;
                }
                let i = (((area.y + y) * c.w + area.x + x) * 3) as usize;
                for (k, v) in [self.color.0, self.color.1, self.color.2].into_iter().enumerate() {
                    let d = c.px[i + k] as u32;
                    c.px[i + k] = (d - d * (255 - v as u32) * cover / (255 * 255)) as u8;
                }
            }
        }
    }

    /// The pixels the stroke covers on screen.
    pub fn bounds(&self, view: &View) -> Rect {
        let mut r = Rect::default();
        for &p in &self.points {
            let (x, y) = view.px(p);
            let rad = self.width as f32 * view.scale / 2.0 + 2.0;
            r = r.union(Rect::new((x - rad).floor() as i32, (y - rad).floor() as i32, (2.0 * rad).ceil() as i32 + 1, (2.0 * rad).ceil() as i32 + 1));
        }
        r
    }

    /// Whether any part of the stroke passes within `radius` page units of (x, y).
    fn near(&self, x: f32, y: f32, radius: f32) -> bool {
        let reach = radius + self.width as f32 / 2.0;
        let mut prev: Option<Point> = None;
        for &p in &self.points {
            let a = prev.unwrap_or(p);
            let (ax, ay, bx, by) = (a.x as f32, a.y as f32, p.x as f32, p.y as f32);
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 { (((x - ax) * dx + (y - ay) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let (ex, ey) = (x - ax - t * dx, y - ay - t * dy);
            if ex * ex + ey * ey <= reach * reach {
                return true;
            }
            prev = Some(p);
        }
        false
    }
}

impl Page {
    /// Highlighter first, so that pen ink stays crisp on top of it.
    pub fn draw(&self, c: &mut Canvas, view: &View, clip: Rect) {
        for tool in [Tool::Highlighter, Tool::Pen] {
            for s in self.strokes.iter().filter(|s| s.tool == tool) {
                if s.bounds(view).intersects(clip) {
                    s.draw(c, view, clip);
                }
            }
        }
    }

    /// Removes every stroke passing within `radius` page units of the point (a stroke eraser).
    /// Returns the screen area that changed.
    pub fn erase_at(&mut self, p: Point, radius: f32, view: &View) -> Rect {
        let mut changed = Rect::default();
        self.strokes.retain(|s| {
            let hit = s.near(p.x as f32, p.y as f32, radius);
            if hit {
                changed = changed.union(s.bounds(view));
            }
            !hit
        });
        changed
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&(self.strokes.len() as u32).to_le_bytes());
        for s in &self.strokes {
            out.push(match s.tool {
                Tool::Pen => 0,
                Tool::Highlighter => 1,
            });
            out.extend_from_slice(&[s.color.0, s.color.1, s.color.2]);
            out.extend_from_slice(&s.width.to_le_bytes());
            out.extend_from_slice(&(s.points.len() as u32).to_le_bytes());
            for p in &s.points {
                out.extend_from_slice(&p.x.to_le_bytes());
                out.extend_from_slice(&p.y.to_le_bytes());
                out.push(p.pressure);
            }
        }
        out
    }

    /// None for anything that is not a whole, sane page file.
    pub fn from_bytes(b: &[u8]) -> Option<Page> {
        let mut r = Reader { b, at: 0 };
        if r.take(4)? != MAGIC || r.u8()? != VERSION {
            return None;
        }
        let n = r.u32()? as usize;
        if n > MAX_STROKES {
            return None;
        }
        let mut strokes = Vec::with_capacity(n);
        for _ in 0..n {
            let tool = match r.u8()? {
                0 => Tool::Pen,
                1 => Tool::Highlighter,
                _ => return None,
            };
            let c = r.take(3)?;
            let color = Color(c[0], c[1], c[2]);
            let width = r.u16()?;
            let count = r.u32()? as usize;
            if count > MAX_POINTS {
                return None;
            }
            let mut points = Vec::with_capacity(count);
            for _ in 0..count {
                points.push(Point { x: r.u16()?, y: r.u16()?, pressure: r.u8()? });
            }
            strokes.push(Stroke { tool, color, width, points });
        }
        (r.at == b.len()).then_some(Page { strokes })
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

// ---- files ----

fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 100 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn page_key(base: &str, page: u32) -> String {
    if page == 0 {
        base.to_string()
    } else {
        format!("{base}-p{}", page + 1)
    }
}

fn path(dir: &Path, key: &str) -> Option<PathBuf> {
    valid_key(key).then(|| dir.join("ink").join(format!("{key}.ink")))
}

/// The page's ink; an empty page when there is none yet (or the file does not read).
pub fn load(dir: &Path, key: &str) -> Page {
    path(dir, key).and_then(|p| std::fs::read(p).ok()).and_then(|b| Page::from_bytes(&b)).unwrap_or_default()
}

#[cfg(test)]
pub fn exists(dir: &Path, key: &str) -> bool {
    path(dir, key).is_some_and(|p| p.exists())
}

/// Writes the page whole, by a temporary file and a rename: a crash leaves the old page or the
/// new one, never half of one. An empty page's file is removed.
pub fn save(dir: &Path, key: &str, page: &Page) -> std::io::Result<()> {
    let Some(p) = path(dir, key) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid page key"));
    };
    if page.strokes.is_empty() {
        return match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    crate::store::write_atomic(&p, &page.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(tool: Tool, pts: &[(u16, u16)]) -> Stroke {
        Stroke { tool, color: Color(200, 30, 30), width: 40, points: pts.iter().map(|&(x, y)| Point { x, y, pressure: 200 }).collect() }
    }

    #[test]
    fn bytes_round_trip_and_reject_damage() {
        let page = Page { strokes: vec![stroke(Tool::Pen, &[(100, 100), (500, 600)]), stroke(Tool::Highlighter, &[(9000, 13000)])] };
        let bytes = page.to_bytes();
        assert_eq!(Page::from_bytes(&bytes), Some(page));
        assert_eq!(Page::from_bytes(&bytes[..bytes.len() - 1]), None, "cut short");
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(Page::from_bytes(&longer), None, "trailing bytes");
        assert_eq!(Page::from_bytes(b"nope"), None);
        // a count that promises more strokes than the file could hold must not allocate for them
        let mut huge = bytes;
        huge[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Page::from_bytes(&huge), None);
    }

    #[test]
    fn draws_in_colour_and_erases_whole_strokes() {
        let view = View::full_width(1000); // 0.1 px per unit
        let mut c = Canvas::new(1000, 1400);
        let mut page = Page { strokes: vec![stroke(Tool::Pen, &[(1000, 1000), (3000, 1000)]), stroke(Tool::Pen, &[(1000, 5000), (3000, 5000)])] };
        let all = c.bounds();
        page.draw(&mut c, &view, all);
        assert_eq!(c.pixel(200, 100), Color(200, 30, 30));
        assert_eq!(c.pixel(200, 300), Color::WHITE);

        // far from both: nothing goes
        assert!(page.erase_at(Point { x: 2000, y: 3000, pressure: 0 }, 100.0, &view).is_empty());
        assert_eq!(page.strokes.len(), 2);
        // on the first stroke's middle, between its two points
        let changed = page.erase_at(Point { x: 2000, y: 1040, pressure: 0 }, 100.0, &view);
        assert_eq!(page.strokes.len(), 1);
        assert!(changed.contains(100, 100) && changed.contains(300, 100) && !changed.contains(200, 500));
    }

    #[test]
    fn files() {
        let dir = std::env::temp_dir().join(format!("planner-ink-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load(&dir, "day-20261221").strokes.is_empty());
        let page = Page { strokes: vec![stroke(Tool::Pen, &[(1, 2), (3, 4)])] };
        save(&dir, "day-20261221", &page).unwrap();
        assert!(exists(&dir, "day-20261221"));
        assert_eq!(load(&dir, "day-20261221"), page);
        assert!(save(&dir, "../escape", &page).is_err());
        save(&dir, "day-20261221", &Page::default()).unwrap();
        assert!(!exists(&dir, "day-20261221"), "an emptied page leaves no file");
        assert_eq!(page_key("ms-ab", 0), "ms-ab");
        assert_eq!(page_key("ms-ab", 2), "ms-ab-p3");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
