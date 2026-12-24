/// Semantic density. `compact_view` maps to `Compact`, otherwise `Balanced`.
/// Gallery selects a larger grid preset; rectangular file rows use Balanced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Density {
    Compact,
    Balanced,
    Gallery,
    Roomy,
}

impl Density {
    pub(crate) fn from_compact(compact: bool) -> Density {
        if compact {
            Density::Compact
        } else {
            Density::Balanced
        }
    }

    /// The profile's density preset; empty derives from the legacy compact flag.
    pub(crate) fn resolve(name: &str, compact: bool) -> Density {
        if name.is_empty() {
            Density::from_compact(compact)
        } else {
            Density::from_name(name)
        }
    }

    pub(crate) fn from_name(name: &str) -> Density {
        match name {
            "compact" => Density::Compact,
            "gallery" => Density::Gallery,
            "roomy" => Density::Roomy,
            _ => Density::Balanced,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Balanced => "balanced",
            Density::Gallery => "gallery",
            Density::Roomy => "roomy",
        }
    }

    /// (File-row minimum, vertical padding, nominal column icon reservation,
    /// grid card minimum width, grid gap) at font 13. Gallery only changes grid
    /// and width-estimate geometry, not actual rectangular row height.
    pub(super) fn preset(self) -> (i32, f32, f32, f32, f32) {
        match self {
            Density::Compact => (24, 2.0, 16.0, 140.0, 8.0),
            Density::Balanced => (28, 4.0, 18.0, 160.0, 12.0),
            Density::Gallery => (28, 4.0, 24.0, 200.0, 16.0),
            Density::Roomy => (32, 6.0, 20.0, 180.0, 16.0),
        }
    }
}

/// A rectangle in the caller's coordinate space: DIP in region solving and
/// physical pixels in the window projection. No Win32 `RECT` crosses in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub(crate) fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            x: left,
            y: top,
            w: (right - left).max(0),
            h: (bottom - top).max(0),
        }
    }

    pub(crate) fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub(crate) fn right(self) -> i32 {
        self.x + self.w
    }
}
