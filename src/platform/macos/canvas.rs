//! Drawing with AppKit, straight into the window.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::*;
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

use crate::ui::canvas::{Align, Canvas, Color, Font, Rect};

pub fn rect(r: Rect) -> NSRect {
    NSRect::new(NSPoint::new(r.l as f64, r.t as f64), NSSize::new((r.r - r.l).max(0.0) as f64, (r.b - r.t).max(0.0) as f64))
}

pub fn color(c: Color) -> Retained<NSColor> {
    let [r, g, b, a] = c.parts().map(|v| v as f64);
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

fn point(p: (f32, f32)) -> NSPoint {
    NSPoint::new(p.0 as f64, p.1 as f64)
}

fn shape(r: Rect, radius: f32) -> Retained<NSBezierPath> {
    let radius = radius.min((r.r - r.l) / 2.0).min((r.b - r.t) / 2.0).max(0.0) as f64;
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect(r), radius, radius)
}

/// Fonts are made once; the rest is cheap.
pub struct Fonts([Retained<NSFont>; 6]);

impl Fonts {
    pub fn new() -> Fonts {
        Fonts([Font::Title, Font::Timer, Font::Bold, Font::Small, Font::Caps, Font::Button].map(|f| {
            let (size, bold) = f.spec();
            let weight = unsafe { if bold { NSFontWeightSemibold } else { NSFontWeightRegular } };
            if f == Font::Timer {
                NSFont::monospacedDigitSystemFontOfSize_weight(size as f64, weight)
            } else {
                NSFont::systemFontOfSize_weight(size as f64, weight)
            }
        }))
    }
}

pub struct Painter<'a> {
    pub fonts: &'a Fonts,
    /// Only this area is being repainted.
    pub part: Rect,
    clipped: bool,
}

impl<'a> Painter<'a> {
    pub fn new(fonts: &'a Fonts, part: Rect) -> Painter<'a> {
        Painter { fonts, part, clipped: false }
    }

    fn attributes(&self, font: Font, c: Color, align: Align) -> Retained<NSDictionary<NSString, AnyObject>> {
        let style = NSMutableParagraphStyle::new();
        style.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        style.setAlignment(match align {
            Align::Left => NSTextAlignment::Left,
            Align::Center => NSTextAlignment::Center,
            Align::Right => NSTextAlignment::Right,
        });
        let c = color(c);
        let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName] };
        NSDictionary::from_slices(&keys, &[&**self.fonts.0[font as usize] as &AnyObject, &**c as &AnyObject, &***style as &AnyObject])
    }
}

impl Canvas for Painter<'_> {
    fn fill(&mut self, r: Rect, radius: f32, c: Color) {
        if r.touches(&self.part) {
            color(c).setFill();
            shape(r, radius).fill();
        }
    }

    fn stroke(&mut self, r: Rect, radius: f32, width: f32, c: Color) {
        if r.touches(&self.part) {
            color(c).setStroke();
            let p = shape(r.inset(width / 2.0), radius);
            p.setLineWidth(width as f64);
            p.stroke();
        }
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, c: Color) {
        color(c).setStroke();
        let p = NSBezierPath::bezierPath();
        p.setLineWidth(width as f64);
        p.moveToPoint(point(from));
        p.lineToPoint(point(to));
        p.stroke();
    }

    fn polygon(&mut self, points: &[(f32, f32)], c: Color) {
        color(c).setFill();
        let p = NSBezierPath::bezierPath();
        p.moveToPoint(point(points[0]));
        for q in &points[1..] {
            p.lineToPoint(point(*q));
        }
        p.closePath();
        p.fill();
    }

    fn text(&mut self, s: &str, font: Font, r: Rect, c: Color, align: Align) {
        if !r.touches(&self.part) {
            return;
        }
        let f = &self.fonts.0[font as usize];
        let h = (f.ascender() - f.descender() + f.leading()).ceil() as f32;
        let top = ((r.t + r.b - h) / 2.0).round();
        let line = Rect { l: r.l, t: top, r: r.r, b: top + h };
        unsafe { NSString::from_str(s).drawInRect_withAttributes(rect(line), Some(&self.attributes(font, c, align))) };
    }

    fn text_width(&mut self, s: &str, font: Font) -> f32 {
        let a = self.attributes(font, crate::ui::canvas::rgb(0), Align::Left);
        // Half a point extra: exactly fitting text would be cut short.
        unsafe { NSString::from_str(s).sizeWithAttributes(Some(&a)) }.width as f32 + 0.5
    }

    fn clip(&mut self, r: Option<Rect>) {
        if std::mem::take(&mut self.clipped) {
            NSGraphicsContext::restoreGraphicsState_class();
        }
        if let Some(r) = r {
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::clipRect(rect(r));
            self.clipped = true;
        }
    }
}

/// Menu bar picture: a system symbol that follows light and dark menu bars.
pub fn symbol(name: &str) -> Option<Retained<NSImage>> {
    let i = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), Some(&NSString::from_str("System Audio Recorder")))?;
    i.setTemplate(true);
    Some(i)
}
