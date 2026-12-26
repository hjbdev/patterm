use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

/// A whole number in `MIN..=MAX`, such as a font size in pixels. A fraction is
/// checked against the range first and then rounded, as the TypeScript server
/// did, so 23.6 is accepted as 24 but 24.4 is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Bounded<const MIN: u8, const MAX: u8>(u8);

impl<const MIN: u8, const MAX: u8> Bounded<MIN, MAX> {
    /// For defaults, which are checked against the range at compile time.
    pub const fn new(value: u8) -> Self {
        assert!(MIN <= value && value <= MAX, "default outside its range");
        Self(value)
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

impl<'de, const MIN: u8, const MAX: u8> Deserialize<'de> for Bounded<MIN, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        if !(f64::from(MIN)..=f64::from(MAX)).contains(&value) {
            return Err(D::Error::custom(format_args!(
                "expected a number from {MIN} to {MAX}, got {value}"
            )));
        }
        // In range, so the rounded value fits.
        Ok(Self(value.round() as u8))
    }
}
