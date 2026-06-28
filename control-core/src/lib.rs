#![cfg_attr(not(test), no_std)]

pub mod model;

pub use model::{Command, FanSpeed, Mode, Reading};

#[cfg(test)]
mod tests {
    use super::FanSpeed;

    #[test]
    fn safe_default_speed_is_low_fan_not_off() {
        assert_eq!(FanSpeed::SAFE_DEFAULT, FanSpeed::S1);
    }

    #[test]
    fn off_is_not_part_of_auto_speed_floor() {
        assert_eq!(FanSpeed::AUTO_FLOOR, FanSpeed::S1);
    }
}
