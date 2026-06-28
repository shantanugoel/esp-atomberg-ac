//! Persistent configuration in NVS.
//!
//! Debounced writes only (PLAN §5): automatic speed changes are NEVER persisted
//! (flash wear). We persist the calibration offsets (loaded into the control
//! `Config` and used) and a record of the user's last manual mode/speed (written
//! only on user actions). The control core always boots Auto for safety, so the
//! persisted mode/speed is an informational record, not auto-resumed.

use control_core::{Config, FanSpeed, Mode};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys::EspError;

const NAMESPACE: &str = "atomberg";
const KEY_TEMP_OFFSET_MC: &str = "t_off_mc"; // temperature offset in milli-°C
const KEY_RH_OFFSET_MP: &str = "rh_off_mp"; // RH offset in milli-%
const KEY_USER_STATE: &str = "ustate"; // packed (mode<<4)|speed, one write per change

/// What was loaded from NVS at boot.
pub struct Persisted {
    /// Control config with calibration offsets applied and [`Config::sanitize`] run.
    pub config: Config,
    /// Last user-selected mode (informational; control boots Auto).
    pub last_mode: Mode,
    /// Last user-selected manual speed (informational).
    pub last_speed: FanSpeed,
}

/// Thin wrapper over an NVS namespace handle.
pub struct Store {
    nvs: EspNvs<NvsDefault>,
}

impl Store {
    pub fn new(partition: EspDefaultNvsPartition) -> Result<Self, EspError> {
        Ok(Self {
            nvs: EspNvs::new(partition, NAMESPACE, true)?,
        })
    }

    /// Load persisted values onto `base` (typically `Config::default()`),
    /// applying calibration offsets and sanitizing the result.
    pub fn load(&self, mut base: Config) -> Persisted {
        if let Some(mc) = self.get_i32(KEY_TEMP_OFFSET_MC) {
            base.temp_offset_c = mc as f32 / 1000.0;
        }
        if let Some(mp) = self.get_i32(KEY_RH_OFFSET_MP) {
            base.rh_offset_pct = mp as f32 / 1000.0;
        }
        base.sanitize();

        // Mode + speed packed into one byte: high nibble mode, low nibble speed.
        let (last_mode, last_speed) = match self.get_u8(KEY_USER_STATE) {
            Some(packed) => (u8_to_mode(packed >> 4), u8_to_speed(packed & 0x0F)),
            None => (Mode::Auto, FanSpeed::AUTO_FLOOR),
        };

        Persisted {
            config: base,
            last_mode,
            last_speed,
        }
    }

    /// Persist the user's mode/speed in a single packed write (call only on user
    /// actions, debounced by the caller comparing against the last values).
    pub fn save_mode(&mut self, mode: Mode, speed: FanSpeed) -> Result<(), EspError> {
        let packed = (mode_to_u8(mode) << 4) | (speed_to_u8(speed) & 0x0F);
        self.nvs.set_u8(KEY_USER_STATE, packed)
    }

    fn get_i32(&self, key: &str) -> Option<i32> {
        self.nvs.get_i32(key).ok().flatten()
    }

    fn get_u8(&self, key: &str) -> Option<u8> {
        self.nvs.get_u8(key).ok().flatten()
    }
}

fn mode_to_u8(mode: Mode) -> u8 {
    match mode {
        Mode::Auto => 0,
        Mode::Manual => 1,
        Mode::Safe => 2,
    }
}

fn u8_to_mode(v: u8) -> Mode {
    match v {
        1 => Mode::Manual,
        2 => Mode::Safe,
        _ => Mode::Auto,
    }
}

fn speed_to_u8(speed: FanSpeed) -> u8 {
    match speed {
        FanSpeed::Off => 0,
        FanSpeed::S1 => 1,
        FanSpeed::S2 => 2,
        FanSpeed::S3 => 3,
        FanSpeed::S4 => 4,
        FanSpeed::S5 => 5,
        FanSpeed::Boost => 6,
    }
}

fn u8_to_speed(v: u8) -> FanSpeed {
    match v {
        1 => FanSpeed::S1,
        2 => FanSpeed::S2,
        3 => FanSpeed::S3,
        4 => FanSpeed::S4,
        5 => FanSpeed::S5,
        6 => FanSpeed::Boost,
        _ => FanSpeed::Off,
    }
}
