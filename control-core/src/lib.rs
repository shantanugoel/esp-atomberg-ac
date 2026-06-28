#![cfg_attr(not(test), no_std)]

//! Hardware-free comfort-control core: pure decision logic, host-unit-tested.
//! No `esp-*`/hardware dependencies live here (see AGENTS.md).

pub mod control;
pub mod failsafe;
pub mod filter;
pub mod model;

pub use control::Controller;
pub use filter::Ema;
pub use model::{
    Command, Config, FanSpeed, HumidityBiasBand, Input, Mode, Reading, Reason, BAND_COUNT,
    HUM_BAND_COUNT,
};

#[cfg(test)]
mod tests {
    use super::{Config, FanSpeed};

    #[test]
    fn safe_default_speed_is_low_fan_not_off() {
        assert_eq!(FanSpeed::SAFE_DEFAULT, FanSpeed::S1);
        assert_eq!(Config::default().safe_speed, FanSpeed::S1);
    }

    #[test]
    fn off_is_not_part_of_auto_speed_floor() {
        assert_eq!(FanSpeed::AUTO_FLOOR, FanSpeed::S1);
        assert!(!Config::default().off_available);
    }

    #[test]
    fn fan_speed_orders_off_below_boost() {
        assert!(FanSpeed::Off < FanSpeed::S1);
        assert!(FanSpeed::S5 < FanSpeed::Boost);
        assert!(FanSpeed::S3.is_absolute());
        assert!(!FanSpeed::Boost.is_absolute());
        assert!(!FanSpeed::Off.is_absolute());
    }
}
