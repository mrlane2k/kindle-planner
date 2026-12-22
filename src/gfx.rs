//! Drawing: an RGB canvas, rectangles, anti-aliased round-capped lines (ink) and text.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    pub const WHITE: Color = Color(255, 255, 255);
    pub const BLACK: Color = Color(0, 0, 0);
    pub const fn gray(v: u8) -> Color {
        Color(v, v, v)
    }
    /// This colour mixed toward white: `amount` 0 keeps it, 255 gives white.
    pub fn tint(self, amount: u8) -> Color {
        let m = |c: u8| (c as u32 + (255 - c as u32) * amount as u32 / 255) as u8;
        Color(m(self.0), m(self.1), m(self.2))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn intersect(&self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
    /// The smallest rectangle holding both; an empty one does not count.
    pub fn union(&self, o: Rect) -> Rect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return *self;
        }
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = (self.x + self.w).max(o.x + o.w);
        let y1 = (self.y + self.h).max(o.y + o.h);
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
    pub fn intersects(&self, o: Rect) -> bool {
        !self.intersect(o).is_empty()
    }
}

/// How a pixel takes new colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blend {
    /// Covers what is there (pens).
    Over,
    /// Darkens what is there, as a highlighter does on paper.
    Multiply,
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    /// RGB, row by row.
    pub px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas { w, h, px: vec![255; (w * h * 3) as usize] }
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }
    #[allow(dead_code)] // tests, and handy when debugging
    pub fn pixel(&self, x: i32, y: i32) -> Color {
        let i = ((y * self.w + x) * 3) as usize;
        Color(self.px[i], self.px[i + 1], self.px[i + 2])
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(self.bounds());
        for y in r.y..r.y + r.h {
            let row = ((y * self.w + r.x) * 3) as usize;
            for p in self.px[row..row + (r.w * 3) as usize].chunks_exact_mut(3) {
                p[0] = c.0;
                p[1] = c.1;
                p[2] = c.2;
            }
        }
    }

    /// A filled rectangle with rounded corners.
    pub fn round_rect(&mut self, r: Rect, radius: i32, c: Color) {
        let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
        if rad == 0 {
            self.fill(r, c);
            return;
        }
        self.fill(Rect::new(r.x, r.y + rad, r.w, r.h - 2 * rad), c);
        let rf = rad as f32;
        for i in 0..rad {
            // the row's inset from the rectangle's side, by the corner's circle
            let dy = rf - i as f32 - 0.5;
            let inset = (rf - (rf * rf - dy * dy).max(0.0).sqrt()).round() as i32;
            self.fill(Rect::new(r.x + inset, r.y + i, r.w - 2 * inset, 1), c);
            self.fill(Rect::new(r.x + inset, r.y + r.h - 1 - i, r.w - 2 * inset, 1), c);
        }
    }

    /// Copies `r` of `src` (a canvas of the same size) here.
    pub fn copy_from(&mut self, src: &Canvas, r: Rect) {
        let r = r.intersect(self.bounds());
        for y in r.y..r.y + r.h {
            let a = ((y * self.w + r.x) * 3) as usize;
            let b = a + (r.w * 3) as usize;
            self.px[a..b].copy_from_slice(&src.px[a..b]);
        }
    }

    /// The pixels of `r`, packed RGB, for the screen.
    pub fn extract(&self, r: Rect, out: &mut Vec<u8>) {
        out.clear();
        for y in r.y..r.y + r.h {
            let a = ((y * self.w + r.x) * 3) as usize;
            out.extend_from_slice(&self.px[a..a + (r.w * 3) as usize]);
        }
    }

    #[inline]
    fn blend(&mut self, x: i32, y: i32, c: Color, cov: f32, mode: Blend) {
        let i = ((y * self.w + x) * 3) as usize;
        let src = [c.0, c.1, c.2];
        for k in 0..3 {
            let d = self.px[i + k] as f32;
            let target = match mode {
                Blend::Over => src[k] as f32,
                Blend::Multiply => d * src[k] as f32 / 255.0,
            };
            self.px[i + k] = (d + (target - d) * cov) as u8;
        }
    }

    /// A line with round ends from (x0, y0), `r0` thick at that end, to (x1, y1), `r1` thick
    /// (radii in pixels), drawn inside `clip` only. Returns the pixels it could touch.
    #[allow(clippy::too_many_arguments)]
    pub fn capsule(&mut self, x0: f32, y0: f32, r0: f32, x1: f32, y1: f32, r1: f32, c: Color, mode: Blend, clip: Rect) -> Rect {
        let rmax = r0.max(r1) + 1.0;
        let bx0 = (x0.min(x1) - rmax).floor() as i32;
        let by0 = (y0.min(y1) - rmax).floor() as i32;
        let bx1 = (x0.max(x1) + rmax).ceil() as i32;
        let by1 = (y0.max(y1) + rmax).ceil() as i32;
        let touched = Rect::new(bx0, by0, bx1 - bx0 + 1, by1 - by0 + 1);
        let area = touched.intersect(clip).intersect(self.bounds());
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = dx * dx + dy * dy;
        for y in area.y..area.y + area.h {
            for x in area.x..area.x + area.w {
                let (px, py) = (x as f32 + 0.5 - x0, y as f32 + 0.5 - y0);
                let t = if len2 > 0.0 { ((px * dx + py * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (ex, ey) = (px - t * dx, py - t * dy);
                let dist = (ex * ex + ey * ey).sqrt();
                let cov = (r0 + (r1 - r0) * t + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, c, cov, mode);
                }
            }
        }
        touched
    }

    /// A thin straight line (rules, grid lines that are not axis-aligned).
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, width: f32, c: Color) {
        let clip = self.bounds();
        self.capsule(x0 as f32, y0 as f32, width / 2.0, x1 as f32, y1 as f32, width / 2.0, c, Blend::Over, clip);
    }
}

// ---- text ----

static REGULAR: &[u8] = include_bytes!("../assets/NotoSans-Regular.ttf");
static BOLD: &[u8] = include_bytes!("../assets/NotoSans-Bold.ttf");

struct Glyph {
    xmin: i32,
    ymin: i32,
    w: i32,
    h: i32,
    advance: f32,
    cov: Vec<u8>,
}

struct Fonts {
    faces: [fontdue::Font; 2],
    cache: HashMap<(char, u32, bool), Glyph>,
}

fn fonts() -> &'static Mutex<Fonts> {
    static F: OnceLock<Mutex<Fonts>> = OnceLock::new();
    F.get_or_init(|| {
        let load = |b: &[u8]| fontdue::Font::from_bytes(b, fontdue::FontSettings::default()).expect("embedded font");
        Mutex::new(Fonts { faces: [load(REGULAR), load(BOLD)], cache: HashMap::new() })
    })
}

fn with_glyph<R>(ch: char, size: f32, bold: bool, f: impl FnOnce(&Glyph) -> R) -> R {
    let mut fonts = fonts().lock().unwrap();
    let key = (ch, (size * 4.0) as u32, bold);
    if !fonts.cache.contains_key(&key) {
        // The embedded fonts are a Latin subset: anything else shows as '?'.
        let face = &fonts.faces[bold as usize];
        let ch = if face.lookup_glyph_index(ch) == 0 && !ch.is_whitespace() { '?' } else { ch };
        let (m, cov) = face.rasterize(ch, size);
        let g = Glyph { xmin: m.xmin, ymin: m.ymin, w: m.width as i32, h: m.height as i32, advance: m.advance_width, cov };
        if fonts.cache.len() > 4000 {
            fonts.cache.clear();
        }
        fonts.cache.insert(key, g);
    }
    f(&fonts.cache[&key])
}

pub fn text_width(s: &str, size: f32, bold: bool) -> i32 {
    s.chars().map(|ch| with_glyph(ch, size, bold, |g| g.advance)).sum::<f32>().ceil() as i32
}

/// `s` cut to fit `max_w` pixels, with "..." when it was cut.
pub fn fit_text(s: &str, size: f32, bold: bool, max_w: i32) -> String {
    if text_width(s, size, bold) <= max_w {
        return s.to_string();
    }
    let dots = text_width("...", size, bold);
    let mut out = String::new();
    let mut w = 0.0;
    for ch in s.chars() {
        let a = with_glyph(ch, size, bold, |g| g.advance);
        if (w + a) as i32 + dots > max_w {
            break;
        }
        w += a;
        out.push(ch);
    }
    out.push_str("...");
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Canvas {
    /// Text with its baseline at `baseline`, starting at `x`. Returns the width drawn.
    pub fn text(&mut self, x: i32, baseline: i32, s: &str, size: f32, bold: bool, c: Color) -> i32 {
        let mut pen = x as f32;
        for ch in s.chars() {
            let (cw, chh) = (self.w, self.h);
            let adv = with_glyph(ch, size, bold, |g| {
                let gx = pen.round() as i32 + g.xmin;
                let gy = baseline - g.ymin - g.h;
                for row in 0..g.h {
                    let y = gy + row;
                    if y < 0 || y >= chh {
                        continue;
                    }
                    for col in 0..g.w {
                        let x = gx + col;
                        let a = g.cov[(row * g.w + col) as usize];
                        if a == 0 || x < 0 || x >= cw {
                            continue;
                        }
                        let i = ((y * cw + x) * 3) as usize;
                        let a = a as u32;
                        for (k, v) in [c.0, c.1, c.2].into_iter().enumerate() {
                            let d = self.px[i + k] as u32;
                            self.px[i + k] = ((d * (255 - a) + v as u32 * a) / 255) as u8;
                        }
                    }
                }
                g.advance
            });
            pen += adv;
        }
        pen.ceil() as i32 - x
    }

    /// One line of text inside `r`, vertically centred, cut with "..." if it is too long.
    pub fn text_in(&mut self, r: Rect, s: &str, size: f32, bold: bool, c: Color, align: Align) {
        let s = fit_text(s, size, bold, r.w);
        let w = text_width(&s, size, bold);
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - w) / 2,
            Align::Right => r.x + r.w - w,
        };
        // cap height of Noto Sans is about 0.71 em: centre the capitals in the box
        let baseline = r.y + r.h / 2 + (size * 0.36) as i32;
        self.text(x, baseline, &s, size, bold, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_math() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(a.intersect(Rect::new(5, 5, 10, 10)), Rect::new(5, 5, 5, 5));
        assert!(a.intersect(Rect::new(20, 0, 5, 5)).is_empty());
        assert_eq!(a.union(Rect::new(20, 0, 5, 5)), Rect::new(0, 0, 25, 10));
        assert_eq!(Rect::default().union(a), a);
    }

    #[test]
    fn capsule_stays_in_clip_and_reports_bounds() {
        let mut c = Canvas::new(40, 40);
        let clip = Rect::new(0, 0, 20, 40);
        let touched = c.capsule(5.0, 20.0, 3.0, 35.0, 20.0, 3.0, Color::BLACK, Blend::Over, clip);
        assert_eq!(c.pixel(10, 20), Color::BLACK);
        assert_eq!(c.pixel(30, 20), Color::WHITE, "outside the clip");
        assert!(touched.contains(35, 20) && touched.contains(5, 17));
    }

    #[test]
    fn highlighter_darkens_without_hiding() {
        let mut c = Canvas::new(10, 10);
        c.fill(Rect::new(0, 0, 10, 10), Color::gray(100));
        let b = c.bounds();
        c.capsule(5.0, 5.0, 4.0, 5.0, 5.0, 4.0, Color(255, 255, 0), Blend::Multiply, b);
        assert_eq!(c.pixel(5, 5), Color(100, 100, 0));
    }

    #[test]
    fn text_draws_and_fits() {
        let mut c = Canvas::new(200, 60);
        let w = c.text(5, 40, "Planner", 32.0, true, Color::BLACK);
        assert!(w > 60 && w < 190);
        assert!(c.px.iter().any(|&v| v < 128));
        let cut = fit_text("A very long meeting title indeed", 32.0, false, 150);
        assert!(cut.ends_with("...") && text_width(&cut, 32.0, false) <= 150);
    }
}
