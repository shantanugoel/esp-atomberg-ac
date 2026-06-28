//! Sensor-reading validation and the sensor-fault → SAFE policy helpers.
//!
//! Kept separate from the state machine so the "is this reading trustworthy?"
//! rule is small and independently testable. No hardware deps.

use crate::model::{Config, Reading};

// Plausible indoor-sensor envelope. Anything outside is treated as a fault, even
// if it has a valid CRC, so a wild value can never drive the fan.
const TEMP_MIN_C: f32 = -40.0;
const TEMP_MAX_C: f32 = 125.0;
const RH_MIN_PCT: f32 = 0.0;
const RH_MAX_PCT: f32 = 100.0;

/// True if both channels are finite and within the plausible sensor range.
#[must_use]
pub fn reading_is_valid(r: Reading) -> bool {
    r.temp_c.is_finite()
        && r.rh_pct.is_finite()
        && (TEMP_MIN_C..=TEMP_MAX_C).contains(&r.temp_c)
        && (RH_MIN_PCT..=RH_MAX_PCT).contains(&r.rh_pct)
}

/// Apply calibration offsets (RH clamped back into range). Done in the core so
/// calibration is host-tested; the firmware passes the raw reading through.
#[must_use]
pub fn calibrate(r: Reading, cfg: &Config) -> Reading {
    Reading {
        temp_c: r.temp_c + cfg.temp_offset_c,
        rh_pct: (r.rh_pct + cfg.rh_offset_pct).clamp(RH_MIN_PCT, RH_MAX_PCT),
    }
}

#[cfg(test)]
mod tests {
    use super::{calibrate, reading_is_valid};
    use crate::model::{Config, Reading};

    #[test]
    fn accepts_plausible_reading() {
        assert!(reading_is_valid(Reading {
            temp_c: 28.0,
            rh_pct: 55.0
        }));
    }

    #[test]
    fn rejects_nan_and_out_of_range() {
        assert!(!reading_is_valid(Reading {
            temp_c: f32::NAN,
            rh_pct: 50.0
        }));
        assert!(!reading_is_valid(Reading {
            temp_c: 28.0,
            rh_pct: f32::INFINITY
        }));
        assert!(!reading_is_valid(Reading {
            temp_c: 200.0,
            rh_pct: 50.0
        }));
        assert!(!reading_is_valid(Reading {
            temp_c: 28.0,
            rh_pct: 150.0
        }));
        assert!(!reading_is_valid(Reading {
            temp_c: -50.0,
            rh_pct: 50.0
        }));
    }

    #[test]
    fn calibrate_offsets_and_clamps() {
        let cfg = Config {
            temp_offset_c: -1.5,
            rh_offset_pct: 10.0,
            ..Config::default()
        };
        let out = calibrate(
            Reading {
                temp_c: 28.0,
                rh_pct: 95.0,
            },
            &cfg,
        );
        assert!((out.temp_c - 26.5).abs() < 1e-6);
        // 95 + 10 clamps to 100.
        assert!((out.rh_pct - 100.0).abs() < 1e-6);
    }
}
