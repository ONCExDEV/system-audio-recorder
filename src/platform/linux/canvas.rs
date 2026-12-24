//! Drawing in memory. X11 only gets the finished picture, so this looks the
//! same on every desktop and needs no graphics driver.

use std::collections::HashMap;
use std::process::Command;

use ab_glyph::{Font as _, FontVec, GlyphId, PxScale, ScaleFont, VariableFont};

use crate::ui::canvas::{Align, Canvas, Color, Font, Rect};

/// One drawn letter: position relative to the pen, size and coverage.
struct Bitmap {
    x: i32,
    y: i32,
    w: usize,
    cover: Vec<u8>,
}

type GlyphKey = (usize, u16, u32, u8);

pub struct Gfx {
    /// Regular, semibold, then fonts for characters those don't have.
    faces: Vec<FontVec>,
    chosen: HashMap<(bool, char), (usize, GlyphId)>,
    bitmaps: HashMap<GlyphKey, Bitmap>,
    pub scale: f32,
    pub w: usize,
    pub h: usize,
    /// Blue, green, red, unused: the order X11 wants.
    pub px: Vec<u8>,
}

/// Asks fontconfig for a font file that fits.
fn find_font(pattern: &str) -> Option<FontVec> {
    let out = Command::new("fc-match").args(["-f", "%{file}\n%{index}", pattern]).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (file, index) = text.split_once('\n')?;
    // The upper half names a style inside a variable font.
    let index = index.trim().parse::<u32>().unwrap_or(0) & 0xFFFF;
    FontVec::try_from_vec_and_index(std::fs::read(file).ok()?, index).ok()
}

fn load(bold: bool) -> Option<FontVec> {
    let weight = if bold { "semibold" } else { "regular" };
    let mut f = find_font(&format!("Inter,Cantarell,Noto Sans,Ubuntu,DejaVu Sans,sans-serif:{weight}")).or_else(|| {
        let name = if bold { "DejaVuSans-Bold.ttf" } else { "DejaVuSans.ttf" };
        ["/usr/share/fonts/truetype/dejavu/", "/usr/share/fonts/TTF/", "/usr/share/fonts/dejavu-sans-fonts/"]
            .iter()
            .find_map(|d| FontVec::try_from_vec(std::fs::read(format!("{d}{name}")).ok()?).ok())
    })?;
    f.set_variation(b"wght", if bold { 600.0 } else { 400.0 });
    Some(f)
}

impl Gfx {
    pub fn new(scale: f32) -> Result<Gfx, String> {
        match (load(false), load(true)) {
            (Some(r), Some(b)) => Ok(Gfx::with_fonts(scale, r, b)),
            _ => Err("No usable font found. Install fontconfig and a font such as DejaVu Sans.".into()),
        }
    }

    pub fn with_fonts(scale: f32, regular: FontVec, bold: FontVec) -> Gfx {
        Gfx { faces: vec![regular, bold], chosen: HashMap::new(), bitmaps: HashMap::new(), scale, w: 0, h: 0, px: Vec::new() }
    }

    pub fn resize(&mut self, w: usize, h: usize) {
        (self.w, self.h) = (w, h);
        self.px.clear();
        self.px.resize(w * h * 4, 0);
    }

    /// A painter that only touches `part` (layout units).
    pub fn painter(&mut self, part: Rect) -> Painter<'_> {
        let limit = self.area(part);
        Painter { g: self, limit, clip: limit }
    }

    /// The whole pixels that a rectangle covers.
    pub fn area(&self, r: Rect) -> Area {
        let s = self.scale;
        let fit = |v: f32, max: usize| v.clamp(0.0, max as f32) as usize;
        Area { l: fit((r.l * s).floor(), self.w), t: fit((r.t * s).floor(), self.h), r: fit((r.r * s).ceil(), self.w), b: fit((r.b * s).ceil(), self.h) }
    }

    /// Paints a small transparent picture; alpha, red, green, blue.
    pub fn icon(&self, size: usize, draw: impl Fn(&mut dyn Canvas)) -> Vec<u8> {
        // Drawing on black and on white shows how much shines through.
        let on = |back: u8| {
            let mut g = IconCanvas { px: vec![back; size * size * 4], size };
            draw(&mut g);
            g.px
        };
        let (black, white) = (on(0), on(255));
        let mut out = Vec::with_capacity(size * size * 4);
        for (b, w) in black.chunks(4).zip(white.chunks(4)) {
            let a = 255 - (w[1] as i32 - b[1] as i32).clamp(0, 255);
            let full = |v: u8| if a == 0 { 0 } else { (v as i32 * 255 / a).min(255) as u8 };
            out.extend([a as u8, full(b[2]), full(b[1]), full(b[0])]);
        }
        out
    }

    fn glyph(&mut self, bold: bool, c: char) -> (usize, GlyphId) {
        if let Some(g) = self.chosen.get(&(bold, c)) {
            return *g;
        }
        let first = bold as usize;
        let order = [first].into_iter().chain(2..self.faces.len());
        let mut found = order.map(|i| (i, self.faces[i].glyph_id(c))).find(|g| g.1 .0 != 0);
        if found.is_none() && !c.is_control() {
            // Chinese, emoji, ...: some other installed font may have it.
            if let Some(f) = find_font(&format!("sans-serif:charset={:x}", c as u32)) {
                let id = f.glyph_id(c);
                if id.0 != 0 {
                    self.faces.push(f);
                    found = Some((self.faces.len() - 1, id));
                }
            }
        }
        let g = found.unwrap_or((first, GlyphId(0)));
        self.chosen.insert((bold, c), g);
        g
    }

    /// Pixel size to ask the font for; fonts count from top to bottom of a
    /// line, layouts in ems.
    fn px_scale(&self, face: usize, font: Font) -> PxScale {
        let f = &self.faces[face];
        PxScale::from(font.spec().0 * self.scale * f.height_unscaled() / f.units_per_em().unwrap_or(1000.0))
    }

    /// Glyphs with their pen position, and the total width, in pixels.
    fn layout(&mut self, s: &str, font: Font) -> (Vec<(usize, GlyphId, f32)>, f32) {
        let bold = font.spec().1;
        let mut out: Vec<(usize, GlyphId, f32)> = Vec::with_capacity(s.len());
        let mut x = 0.0;
        for c in s.chars() {
            let (face, id) = self.glyph(bold, c);
            let f = self.faces[face].as_scaled(self.px_scale(face, font));
            if let Some(last) = out.last().filter(|l| l.0 == face) {
                x += f.kern(last.1, id);
            }
            out.push((face, id, x));
            x += f.h_advance(id);
        }
        (out, x)
    }

    fn bitmap(&mut self, key: GlyphKey) -> &Bitmap {
        let faces = &self.faces;
        self.bitmaps.entry(key).or_insert_with(|| {
            let (face, id, size, quarter) = key;
            let g = GlyphId(id).with_scale_and_position(f32::from_bits(size), ab_glyph::point(quarter as f32 / 4.0, 0.0));
            let Some(o) = faces[face].outline_glyph(g) else { return Bitmap { x: 0, y: 0, w: 0, cover: Vec::new() } };
            let b = o.px_bounds();
            let (w, h) = (b.width() as usize, b.height() as usize);
            let mut cover = vec![0; w * h];
            o.draw(|x, y, c| {
                if let Some(p) = cover.get_mut(y as usize * w + x as usize) {
                    *p = (c.clamp(0.0, 1.0) * 255.0) as u8;
                }
            });
            Bitmap { x: b.min.x as i32, y: b.min.y as i32, w, cover }
        })
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub l: usize,
    pub t: usize,
    pub r: usize,
    pub b: usize,
}

impl Area {
    fn and(self, o: Area) -> Area {
        Area { l: self.l.max(o.l), t: self.t.max(o.t), r: self.r.min(o.r), b: self.b.min(o.b) }
    }
}

// -------------------------------------------------------------- shapes ----

struct Surface<'a> {
    px: &'a mut [u8],
    w: usize,
    clip: Area,
}

/// How much of a pixel lies inside a rounded rectangle.
struct Round {
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    r: f32,
}

impl Round {
    fn new(r: Rect, radius: f32) -> Round {
        let (hw, hh) = (r.w().max(0.0) / 2.0, r.h().max(0.0) / 2.0);
        Round { cx: r.cx(), cy: r.cy(), hw, hh, r: radius.clamp(0.0, hw.min(hh)) }
    }
    fn cover(&self, x: usize, y: usize) -> f32 {
        let qx = (x as f32 + 0.5 - self.cx).abs() - self.hw + self.r;
        let qy = (y as f32 + 0.5 - self.cy).abs() - self.hh + self.r;
        let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - self.r;
        (0.5 - d).clamp(0.0, 1.0)
    }
}

impl Surface<'_> {
    fn blend(&mut self, x: usize, y: usize, c: Color, cover: f32) {
        let a = (c.a * cover * 256.0) as i32;
        if a <= 0 {
            return;
        }
        let i = (y * self.w + x) * 4;
        for (k, p) in self.px[i..i + 3].iter_mut().enumerate() {
            let v = (c.rgb >> (8 * k) & 0xFF) as i32;
            *p = (*p as i32 + (((v - *p as i32) * a) >> 8)) as u8;
        }
    }

    fn span(&self, lo: f32, hi: f32, from: usize, to: usize) -> std::ops::Range<usize> {
        let a = (lo.floor().max(0.0) as usize).max(from);
        a..(hi.ceil().max(0.0) as usize).min(to).max(a)
    }

    /// `r` in pixels. With a `width` only the edge is drawn.
    fn rounded(&mut self, r: Rect, radius: f32, width: Option<f32>, c: Color) {
        let outer = Round::new(r, radius);
        let inner = width.map(|w| Round::new(r.inset(w), (radius - w).max(0.0)));
        let edge = outer.r + width.unwrap_or(0.0) + 1.0;
        for y in self.span(r.t, r.b, self.clip.t, self.clip.b) {
            let middle = (y as f32) > r.t + edge && (y as f32) < r.b - edge - 1.0;
            let mut x = self.clip.l;
            let xs = self.span(r.l, r.r, self.clip.l, self.clip.r);
            x = x.max(xs.start);
            while x < xs.end {
                let deep = middle && (x as f32) > r.l + edge && (x as f32) < r.r - edge - 1.0;
                if deep && inner.is_some() {
                    // Nothing to draw until the right-hand edge.
                    x = ((r.r - edge - 1.0).ceil() as usize).max(x + 1);
                    continue;
                }
                let cover = if deep { 1.0 } else { outer.cover(x, y) - inner.as_ref().map_or(0.0, |i| i.cover(x, y)) };
                self.blend(x, y, c, cover);
                x += 1;
            }
        }
    }

    /// Any polygon, points in pixels.
    fn polygon(&mut self, pts: &[(f32, f32)], c: Color) {
        const SUB: usize = 8;
        let of = |f: fn(f32, f32) -> f32, i: f32, k: fn(&(f32, f32)) -> f32| pts.iter().map(k).fold(i, f);
        let (l, r) = (of(f32::min, f32::MAX, |p| p.0), of(f32::max, f32::MIN, |p| p.0));
        let (t, b) = (of(f32::min, f32::MAX, |p| p.1), of(f32::max, f32::MIN, |p| p.1));
        let xs = self.span(l, r, self.clip.l, self.clip.r);
        let mut row = vec![0f32; xs.len()];
        for y in self.span(t, b, self.clip.t, self.clip.b) {
            row.fill(0.0);
            for s in 0..SUB {
                let sy = y as f32 + (s as f32 + 0.5) / SUB as f32;
                let mut cross: Vec<f32> = Vec::with_capacity(4);
                for (i, a) in pts.iter().enumerate() {
                    let b = pts[(i + 1) % pts.len()];
                    if (a.1 <= sy) != (b.1 <= sy) {
                        cross.push(a.0 + (sy - a.1) / (b.1 - a.1) * (b.0 - a.0));
                    }
                }
                cross.sort_by(f32::total_cmp);
                for p in cross.chunks_exact(2) {
                    for x in self.span(p[0], p[1], xs.start, xs.end) {
                        let part = (p[1].min(x as f32 + 1.0) - p[0].max(x as f32)).max(0.0);
                        row[x - xs.start] += part / SUB as f32;
                    }
                }
            }
            for (i, cover) in row.iter().enumerate() {
                self.blend(xs.start + i, y, c, cover.min(1.0));
            }
        }
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        if len > 0.0 {
            let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
            self.polygon(&[(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)], c);
        }
    }
}

// ------------------------------------------------------------- painter ----

pub struct Painter<'a> {
    g: &'a mut Gfx,
    limit: Area,
    clip: Area,
}

impl Painter<'_> {
    fn surface(&mut self) -> Surface<'_> {
        Surface { px: &mut self.g.px, w: self.g.w, clip: self.clip }
    }
    fn px(&self, r: Rect) -> Rect {
        let s = self.g.scale;
        Rect { l: r.l * s, t: r.t * s, r: r.r * s, b: r.b * s }
    }
}

impl Canvas for Painter<'_> {
    fn fill(&mut self, r: Rect, radius: f32, c: Color) {
        let (r, s) = (self.px(r), self.g.scale);
        self.surface().rounded(r, radius * s, None, c);
    }

    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        let (r, s) = (self.px(r), self.g.scale);
        self.surface().rounded(r, radius * s, Some(width * s), c);
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        let s = self.g.scale;
        self.surface().line((a.0 * s, a.1 * s), (b.0 * s, b.1 * s), width * s, c);
    }

    fn polygon(&mut self, points: &[(f32, f32)], c: Color) {
        let s = self.g.scale;
        let pts: Vec<_> = points.iter().map(|p| (p.0 * s, p.1 * s)).collect();
        self.surface().polygon(&pts, c);
    }

    fn text(&mut self, s: &str, font: Font, r: Rect, c: Color, align: Align) {
        let clip = self.clip.and(self.g.area(r));
        if clip.l >= clip.r || clip.t >= clip.b {
            return;
        }
        let r = self.px(r);
        let (mut glyphs, mut width) = self.g.layout(s, font);
        if width > r.w() + 0.5 {
            let mut chars: Vec<char> = s.chars().collect();
            while width > r.w() && chars.pop().is_some() {
                let short: String = chars.iter().collect::<String>().trim_end().to_string() + "\u{2026}";
                (glyphs, width) = self.g.layout(&short, font);
            }
        }
        let x0 = match align {
            Align::Left => r.l,
            Align::Center => r.cx() - width / 2.0,
            Align::Right => r.r - width,
        };
        let main = font.spec().1 as usize;
        let f = self.g.faces[main].as_scaled(self.g.px_scale(main, font));
        let base = (r.cy() + (f.ascent() + f.descent()) / 2.0).round() as i32;
        for (face, id, x) in glyphs {
            let x = ((x0 + x) * 4.0).round() / 4.0;
            let quarter = ((x - x.floor()) * 4.0) as u8;
            let key = (face, id.0, self.g.px_scale(face, font).x.to_bits(), quarter);
            self.g.bitmap(key);
            let Gfx { bitmaps, px, w, .. } = &mut *self.g;
            let (b, mut out) = (&bitmaps[&key], Surface { px, w: *w, clip });
            for (i, row) in b.cover.chunks(b.w.max(1)).enumerate() {
                let y = base + b.y + i as i32;
                if y < clip.t as i32 || y >= clip.b as i32 {
                    continue;
                }
                for (k, cover) in row.iter().enumerate() {
                    let x = x.floor() as i32 + b.x + k as i32;
                    if *cover > 0 && x >= clip.l as i32 && x < clip.r as i32 {
                        out.blend(x as usize, y as usize, c, *cover as f32 / 255.0);
                    }
                }
            }
        }
    }

    fn text_width(&mut self, s: &str, font: Font) -> f32 {
        self.g.layout(s, font).1 / self.g.scale
    }

    fn clip(&mut self, r: Option<Rect>) {
        self.clip = r.map_or(self.limit, |r| self.limit.and(self.g.area(r)));
    }
}

/// Shapes only, one unit per pixel.
struct IconCanvas {
    px: Vec<u8>,
    size: usize,
}

impl IconCanvas {
    fn surface(&mut self) -> Surface<'_> {
        Surface { px: &mut self.px, w: self.size, clip: Area { l: 0, t: 0, r: self.size, b: self.size } }
    }
}

impl Canvas for IconCanvas {
    fn fill(&mut self, r: Rect, radius: f32, c: Color) {
        self.surface().rounded(r, radius, None, c);
    }
    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        self.surface().rounded(r, radius, Some(width), c);
    }
    fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        self.surface().line(a, b, width, c);
    }
    fn polygon(&mut self, points: &[(f32, f32)], c: Color) {
        self.surface().polygon(points, c);
    }
    fn text(&mut self, _: &str, _: Font, _: Rect, _: Color, _: Align) {}
    fn text_width(&mut self, _: &str, _: Font) -> f32 {
        0.0
    }
    fn clip(&mut self, _: Option<Rect>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::canvas::{rc, rgb};

    fn canvas(draw: impl Fn(&mut dyn Canvas)) -> impl Fn(usize, usize) -> u8 {
        let mut c = IconCanvas { px: vec![0; 40 * 40 * 4], size: 40 };
        draw(&mut c);
        move |x, y| c.px[(y * 40 + x) * 4]
    }

    #[test]
    fn shapes_cover_the_right_pixels() {
        let white = rgb(0xFFFFFF);
        let p = canvas(|c| c.fill(rc(10.0, 10.0, 30.0, 20.0), 0.0, white));
        assert_eq!((p(9, 10), p(29, 19), p(30, 19), p(29, 20)), (0, 255, 0, 0));
        assert!(p(10, 10) >= 254);
        let p = canvas(|c| c.fill(rc(0.0, 0.0, 40.0, 40.0), 10.0, white));
        assert!(p(0, 0) == 0 && p(20, 20) >= 254 && p(0, 20) >= 254);
        let p = canvas(|c| c.stroke(rc(0.0, 0.0, 40.0, 40.0), 4.0, 1.0, white));
        assert!(p(20, 20) == 0 && p(39, 20) >= 254 && p(20, 0) >= 254 && p(1, 20) == 0 && p(38, 20) == 0);
        let p = canvas(|c| c.polygon(&[(0.0, 0.0), (40.0, 0.0), (0.0, 40.0)], white));
        assert!(p(5, 5) >= 254 && p(35, 35) == 0 && (100..156).contains(&p(20, 19)));
        let p = canvas(|c| c.line((5.0, 10.5), (35.0, 10.5), 1.0, white));
        assert!(p(20, 10) >= 254 && p(20, 9) == 0 && p(20, 11) == 0 && p(4, 10) == 0);
    }

    #[test]
    fn text_fits_its_box() {
        let Ok(mut g) = Gfx::new(1.5) else { return eprintln!("no fonts here") };
        g.resize(300, 60);
        let mut p = g.painter(rc(0.0, 0.0, 200.0, 40.0));
        let w = p.text_width("Recording", Font::Bold);
        assert!((40.0..100.0).contains(&w), "{w}");
        p.text("A very long name that can't possibly fit", Font::Bold, rc(20.0, 0.0, 100.0, 40.0), rgb(0xFFFFFF), Align::Left);
        let lit = |x: usize| (0..60).any(|y| g.px[(y * 300 + x) * 4] > 40);
        assert!((30..150).any(lit) && !(0..29).any(lit) && !(151..300).any(lit));
    }
}
