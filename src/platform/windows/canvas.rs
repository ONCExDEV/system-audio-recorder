//! Drawing with Direct2D and DirectWrite, both part of Windows.

use windows::core::{w, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows_numerics::Vector2;

use crate::app::{App, Screen};
use crate::ui::canvas::{Align, Canvas, Color, Font, Rect};

pub struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    fonts: [IDWriteTextFormat; 6],
    target: Option<Target>,
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    gpu: bool,
}

fn v2(p: (f32, f32)) -> Vector2 {
    Vector2 { X: p.0, Y: p.1 }
}
fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.l, top: r.t, right: r.r, bottom: r.b }
}
fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius }
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let make = |f: Font| -> Result<IDWriteTextFormat> {
                let (size, bold) = f.spec();
                let weight = match f {
                    Font::Caps => DWRITE_FONT_WEIGHT_BOLD,
                    _ if bold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    _ => DWRITE_FONT_WEIGHT_NORMAL,
                };
                let t = dw.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))?;
                t.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                t.SetTrimming(&trim, &dw.CreateEllipsisTrimmingSign(&t)?)?;
                Ok(t)
            };
            let fonts = [make(Font::Title)?, make(Font::Timer)?, make(Font::Bold)?, make(Font::Small)?, make(Font::Caps)?, make(Font::Button)?];
            Ok(Gfx { d2d, dw, fonts, target: None })
        }
    }

    fn create_target(&self, hwnd: HWND, w: u32, h: u32, dpi: f32, gpu: bool) -> Result<Target> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: if gpu { D2D1_RENDER_TARGET_TYPE_DEFAULT } else { D2D1_RENDER_TARGET_TYPE_SOFTWARE },
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let window = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd, pixelSize: D2D_SIZE_U { width: w, height: h }, presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS };
            let rt = self.d2d.CreateHwndRenderTarget(&props, &window)?;
            let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            Ok(Target { rt, brush, gpu })
        }
    }

    pub fn resize(&mut self, w: u32, h: u32, dpi: f32) {
        if let Some(t) = &self.target {
            unsafe {
                t.rt.SetDpi(dpi, dpi);
                if t.rt.Resize(&D2D_SIZE_U { width: w, height: h }).is_err() {
                    self.target = None;
                }
            }
        }
    }

    pub fn draw(&mut self, hwnd: HWND, w: u32, h: u32, dpi: f32, part: Rect, app: &mut App) {
        let mut part = part;
        // The graphics driver costs some 45 MB of memory. A normal window is
        // drawn just as well without; a big one or the trim editor is not.
        let gpu = app.screen == Screen::Editor || w * h > 1_200_000;
        if self.target.as_ref().is_none_or(|t| t.gpu != gpu) {
            self.target = None;
            self.target = self.create_target(hwnd, w, h, dpi, gpu).ok();
            part = crate::ui::whole(app.size);
        }
        let Some(t) = &self.target else { return };
        let ok = unsafe {
            t.rt.BeginDraw();
            t.rt.PushAxisAlignedClip(&rect(part), D2D1_ANTIALIAS_MODE_ALIASED);
            app.paint(&mut Painter { g: self, t, part, clipped: false });
            t.rt.PopAxisAlignedClip();
            t.rt.EndDraw(None, None)
        };
        if ok.is_err() {
            // Device lost (driver update, sleep, ...): start over.
            self.target = None;
            app.dirty = true;
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
    }
}

struct Painter<'a> {
    g: &'a Gfx,
    t: &'a Target,
    /// Only this area is being repainted.
    part: Rect,
    clipped: bool,
}

impl Painter<'_> {
    fn brush(&self, c: Color) -> &ID2D1SolidColorBrush {
        let [r, g, b, a] = c.parts();
        unsafe { self.t.brush.SetColor(&D2D1_COLOR_F { r, g, b, a }) };
        &self.t.brush
    }
}

impl Canvas for Painter<'_> {
    fn fill(&mut self, r: Rect, radius: f32, c: Color) {
        if !r.touches(&self.part) {
            return;
        }
        let b = self.brush(c);
        unsafe {
            if radius > 0.0 {
                self.t.rt.FillRoundedRectangle(&rounded(r, radius), b);
            } else {
                self.t.rt.FillRectangle(&rect(r), b);
            }
        }
    }

    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        if !r.touches(&self.part) {
            return;
        }
        unsafe { self.t.rt.DrawRoundedRectangle(&rounded(r.inset(width / 2.0), radius), self.brush(c), width, None) };
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, c: Color) {
        unsafe { self.t.rt.DrawLine(v2(from), v2(to), self.brush(c), width, None) };
    }

    fn polygon(&mut self, points: &[(f32, f32)], c: Color) {
        unsafe {
            let Ok(geo) = self.g.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(v2(points[0]), D2D1_FIGURE_BEGIN_FILLED);
            for p in &points[1..] {
                sink.AddLine(v2(*p));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.t.rt.FillGeometry(&geo, self.brush(c), None);
        }
    }

    fn text(&mut self, s: &str, font: Font, r: Rect, c: Color, align: Align) {
        if !r.touches(&self.part) {
            return;
        }
        let f = &self.g.fonts[font as usize];
        let s: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            self.t.rt.DrawText(&s, f, &rect(r), self.brush(c), D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    fn text_width(&mut self, s: &str, font: Font) -> f32 {
        let s: Vec<u16> = s.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            if let Ok(l) = self.g.dw.CreateTextLayout(&s, &self.g.fonts[font as usize], 10_000.0, 100.0) {
                // Left-aligned, or the width would include the alignment gap.
                let _ = l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = l.GetMetrics(&mut m);
            }
        }
        m.widthIncludingTrailingWhitespace
    }

    fn clip(&mut self, r: Option<Rect>) {
        unsafe {
            if std::mem::take(&mut self.clipped) {
                self.t.rt.PopAxisAlignedClip();
            }
            if let Some(r) = r {
                self.t.rt.PushAxisAlignedClip(&rect(r), D2D1_ANTIALIAS_MODE_ALIASED);
                self.clipped = true;
            }
        }
    }
}
