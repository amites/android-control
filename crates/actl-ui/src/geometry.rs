//! Rectangles and orientation

use super::*;

impl Rect {
    pub(super) fn contains(&self, (px, py): (f64, f64)) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    /// Covers all of `o` (1 point of tolerance on each side)
    pub(super) fn covers(&self, o: &Rect) -> bool {
        self.x <= o.x + 1.0
            && self.y <= o.y + 1.0
            && self.x + self.w >= o.x + o.w - 1.0
            && self.y + self.h >= o.y + o.h - 1.0
    }
}

impl ScreenSize {
    /// The size with the device upright (the short side is the width)
    pub fn portrait(self) -> Self {
        Self { width: self.width.min(self.height), height: self.width.max(self.height) }
    }
}

impl Rotation {
    pub fn from_degrees(z: f64) -> Option<Self> {
        if !z.is_finite() || z.fract() != 0.0 {
            return None;
        }
        Some(match z.rem_euclid(360.0) as u16 {
            0 => Self::Portrait,
            90 => Self::TopToRight,
            180 => Self::UpsideDown,
            270 => Self::TopToLeft,
            _ => return None,
        })
    }

    pub fn degrees(self) -> u16 {
        match self {
            Self::Portrait => 0,
            Self::TopToRight => 90,
            Self::UpsideDown => 180,
            Self::TopToLeft => 270,
        }
    }

    pub fn is_landscape(self) -> bool {
        matches!(self, Self::TopToRight | Self::TopToLeft)
    }

    /// A point on the interface → the same point with the device upright. `portrait`: the upright screen size
    pub fn to_portrait(self, (x, y): (f64, f64), portrait: ScreenSize) -> (f64, f64) {
        let (w, h) = (portrait.width, portrait.height);
        match self {
            Self::Portrait => (x, y),
            Self::UpsideDown => (w - x, h - y),
            Self::TopToLeft => (w - y, x),
            Self::TopToRight => (y, h - x),
        }
    }

    /// Android's display rotation (`Surface.ROTATION_*`, the `rotation` attribute of a `uiautomator dump`):
    /// 0 → Portrait, 1 → TopToLeft, 2 → UpsideDown, 3 → TopToRight
    pub fn from_android(n: u32) -> Option<Self> {
        Some(match n {
            0 => Self::Portrait,
            1 => Self::TopToLeft,
            2 => Self::UpsideDown,
            3 => Self::TopToRight,
            _ => return None,
        })
    }

    /// A screen size measured in any orientation, as it is in this one (landscape: wider than high)
    pub fn orient(self, s: ScreenSize) -> ScreenSize {
        let p = s.portrait();
        if self.is_landscape() { ScreenSize { width: p.height, height: p.width } } else { p }
    }
}

impl From<ScreenSize> for View {
    fn from(screen: ScreenSize) -> Self {
        Self { screen, rotation: None }
    }
}
