//! The few drawing operations every platform provides. Coordinates are in
//! layout units (96 per inch); the canvas scales them to the display.

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

pub const fn rc(l: f32, t: f32, r: f32, b: f32) -> Rect {
    Rect { l, t, r, b }
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
    pub fn w(&self) -> f32 {
        self.r - self.l
    }
    pub fn h(&self) -> f32 {
        self.b - self.t
    }
    pub fn cx(&self) -> f32 {
        (self.l + self.r) / 2.0
    }
    pub fn cy(&self) -> f32 {
        (self.t + self.b) / 2.0
    }
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn touches(&self, o: &Rect) -> bool {
        self.l < o.r && o.l < self.r && self.t < o.b && o.t < self.b
    }
    pub fn inset(&self, d: f32) -> Rect {
        rc(self.l + d, self.t + d, self.r - d, self.b - d)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub rgb: u32,
    pub a: f32,
}

pub const fn rgb(rgb: u32) -> Color {
    Color { rgb, a: 1.0 }
}

impl Color {
    pub const fn alpha(self, a: f32) -> Color {
        Color { rgb: self.rgb, a: self.a * a }
    }
    /// Red, green, blue and alpha as 0..1.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn parts(self) -> [f32; 4] {
        let c = |s: u32| ((self.rgb >> s) & 0xFF) as f32 / 255.0;
        [c(16), c(8), c(0), self.a]
    }
    /// Colour at `t` (0..1) between two colours.
    pub fn mix(a: u32, b: u32, t: f32) -> Color {
        let c = |s: u32| {
            let (x, y) = ((a >> s & 0xFF) as f32, (b >> s & 0xFF) as f32);
            ((x + (y - x) * t.clamp(0.0, 1.0)) as u32) << s
        };
        rgb(c(16) | c(8) | c(0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Font {
    Title,
    Timer,
    Bold,
    Small,
    Caps,
    Button,
}

impl Font {
    /// Size in layout units, and whether it is (semi)bold.
    pub fn spec(self) -> (f32, bool) {
        match self {
            Font::Title => (15.0, true),
            Font::Timer => (38.0, true),
            Font::Bold => (13.0, true),
            Font::Small => (11.5, false),
            Font::Caps => (10.5, true),
            Font::Button => (13.5, true),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub trait Canvas {
    fn fill(&mut self, r: Rect, radius: f32, c: Color);
    /// A line just inside the edge of `r`.
    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color);
    fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, c: Color);
    fn polygon(&mut self, points: &[(f32, f32)], c: Color);
    /// One line of text, vertically centred, shortened with "…" if needed.
    fn text(&mut self, s: &str, font: Font, r: Rect, c: Color, align: Align);
    fn text_width(&mut self, s: &str, font: Font) -> f32;
    /// Limits drawing to a rectangle until called with `None`.
    fn clip(&mut self, r: Option<Rect>);
}
