//! The monitor scale and accessibility text scale are independent inputs.
//! Geometry roles use monitor DPI; text-relative roles explicitly opt in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DpiScale {
    raw: u32,
    text_percent: u32,
}

impl Default for DpiScale {
    fn default() -> Self {
        Self::new(96, 100)
    }
}

impl DpiScale {
    pub(crate) fn new(raw: u32, text_percent: u32) -> Self {
        Self {
            raw: if raw == 0 { 96 } else { raw },
            text_percent: text_percent.clamp(100, 225),
        }
    }

    pub(crate) fn raw(self) -> u32 {
        self.raw
    }

    pub(crate) fn text_percent(self) -> u32 {
        self.text_percent
    }

    pub(crate) fn text_dpi(self) -> u32 {
        ((u64::from(self.raw) * u64::from(self.text_percent) + 50) / 100) as u32
    }

    pub(crate) fn geometry_floor(self, dip: i32) -> i32 {
        (i64::from(dip.max(0)) * i64::from(self.raw) / 96) as i32
    }

    pub(crate) fn geometry_round(self, dip: i32) -> i32 {
        ((i64::from(dip.max(0)) * i64::from(self.raw) + 48) / 96) as i32
    }

    pub(crate) fn dip_floor(self, px: i32) -> i32 {
        (i64::from(px.max(0)) * 96 / i64::from(self.raw)) as i32
    }

    pub(crate) fn dip_ceil(self, px: i32) -> i32 {
        let raw = i64::from(self.raw);
        ((i64::from(px.max(0)) * 96 + raw - 1) / raw) as i32
    }
}

/// Applied metrics are per owning window. The registry read can be shared,
/// but no window consumes another window's need to rebuild its resources.
#[derive(Clone, Debug, Default)]
pub(crate) struct AppliedMetrics {
    scale: Option<DpiScale>,
    font: Option<(String, i32)>,
    epoch: u64,
    pub transitioning: bool,
}

impl AppliedMetrics {
    pub(crate) fn needs(&self, next: DpiScale) -> bool {
        self.scale != Some(next)
    }

    pub(crate) fn needs_font(&self, next: DpiScale, face: &str, points: i32) -> bool {
        self.needs(next)
            || self.font.as_ref().is_none_or(|(name, size)| name != face || *size != points)
    }

    /// Every rebuild records the actual font identity as well as the scale.
    pub(crate) fn record(&mut self, scale: DpiScale, face: &str, points: i32) {
        self.scale = Some(scale);
        self.font = Some((face.to_owned(), points));
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_text_dpi_does_not_alias_raw_geometry() {
        let a = DpiScale::new(96, 125);
        let b = DpiScale::new(120, 100);
        assert_eq!(a.text_dpi(), b.text_dpi());
        assert_ne!(a, b);
        assert_eq!((a.geometry_round(16), b.geometry_round(16)), (16, 20));
        let c = DpiScale::new(144, 225);
        assert_eq!(c.geometry_round(6), 9);
        assert_eq!(c.text_dpi(), 324);
        assert_eq!(c.dip_ceil(17), 12);
    }

    #[test]
    fn every_window_observes_text_change_in_either_broadcast_order() {
        let old = DpiScale::new(96, 100);
        let now = DpiScale::new(96, 150);
        let mut main = AppliedMetrics::default();
        let mut settings = AppliedMetrics::default();
        for window in [&mut main, &mut settings] {
            window.record(old, "Segoe UI", 9);
        }
        for window in [&mut settings, &mut main] {
            assert!(window.needs(now));
            window.record(now, "Segoe UI", 9);
            assert!(!window.needs(now));
            assert_eq!(window.epoch(), 2);
        }
        assert!(main.needs(DpiScale::new(120, 150)));
        assert!(!settings.needs(now));
        assert!(settings.needs_font(now, "Segoe UI", 11));
        assert!(!settings.needs_font(now, "Segoe UI", 9));
    }
}
