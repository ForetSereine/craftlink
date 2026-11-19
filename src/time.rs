//! FilmCraft time: ticks (254 016 000 000 per second) and `{num, den}` frame rates.

use serde_json::Value;

pub const TICKS_PER_SECOND: i64 = 254_016_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rate {
    pub num: i64,
    pub den: i64,
}

impl Rate {
    pub fn from_json(v: &Value) -> Option<Self> {
        let num = v.get("num")?.as_i64()?;
        let den = v.get("den")?.as_i64()?;
        (num > 0 && den > 0).then_some(Self { num, den })
    }

    pub fn fps(self) -> f64 {
        self.num as f64 / self.den as f64
    }
}

pub fn seconds_to_ticks(s: f64) -> i64 {
    (s * TICKS_PER_SECOND as f64).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rate_and_ticks() {
        let r = Rate::from_json(&json!({"num": 24000, "den": 1001})).unwrap();
        assert!((r.fps() - 23.976).abs() < 1e-3);
        assert_eq!(seconds_to_ticks(2.0), 2 * TICKS_PER_SECOND);
        assert!(Rate::from_json(&json!({"num": 0, "den": 1})).is_none());
    }
}
