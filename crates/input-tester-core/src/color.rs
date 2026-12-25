//! RGB colour, serialized as a `#rrggbb` string so the UI can use it directly.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255);
    pub const GREEN: Self = Self::new(0, 255, 0);

    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Scales every channel by `percent` (clamped to 0–100), rounding to nearest.
    #[must_use]
    pub fn scaled(self, percent: f32) -> Self {
        let factor = percent.clamp(0.0, 100.0) / 100.0;
        // The product is within 0..=255 because factor is within 0..=1.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let scale = |c: u8| (f32::from(c) * factor).round() as u8;
        Self::new(scale(self.r), scale(self.g), scale(self.b))
    }

    /// The same hue with its brightest channel at 255 (black stays black).
    #[must_use]
    pub fn full_brightness(self) -> Self {
        let max = self.r.max(self.g).max(self.b);
        if max == 0 {
            return self;
        }
        let scale = |v: u8| u8::try_from(u16::from(v) * 255 / u16::from(max)).unwrap_or(u8::MAX);
        Self::new(scale(self.r), scale(self.g), scale(self.b))
    }

    /// Blends from `self` (`t` = 0) to `other` (`t` = 1); `t` is clamped.
    #[must_use]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            1.0
        };
        // The blend of two u8 values with t in 0..=1 stays within 0..=255.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        Self::new(
            mix(self.r, other.r),
            mix(self.g, other.g),
            mix(self.b, other.b),
        )
    }

    /// Parses `#rrggbb` (the `#` is optional).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let hex = s.strip_prefix('#').unwrap_or(s);
        if hex.len() != 6 || !hex.is_ascii() {
            return None;
        }
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self::new(channel(0)?, channel(2)?, channel(4)?))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).ok_or_else(|| de::Error::custom(format!("invalid colour {s:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_matches_the_requested_brightness() {
        assert_eq!(Rgb::WHITE.scaled(1.0), Rgb::new(3, 3, 3));
        assert_eq!(Rgb::GREEN.scaled(10.0), Rgb::new(0, 26, 0));
        assert_eq!(Rgb::GREEN.scaled(250.0), Rgb::GREEN);
    }

    #[test]
    fn lerp_endpoints_and_midpoint() {
        let a = Rgb::new(0, 100, 200);
        let b = Rgb::new(100, 0, 0);
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
        assert_eq!(a.lerp(b, 0.5), Rgb::new(50, 50, 100));
        assert_eq!(a.lerp(b, 7.0), b);
        assert_eq!(a.lerp(b, f32::NAN), b);
    }

    #[test]
    fn hex_round_trip() {
        let c = Rgb::new(0x12, 0xab, 0x00);
        assert_eq!(c.to_string(), "#12ab00");
        assert_eq!(Rgb::parse("#12ab00"), Some(c));
        assert_eq!(Rgb::parse("12AB00"), Some(c));
        assert_eq!(Rgb::parse("#12ab0"), None);
        assert_eq!(Rgb::parse("#ééé"), None);
    }
}
