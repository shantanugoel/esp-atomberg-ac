//! Data types shared across the control core: fan speeds, modes, readings,
//! commands, inputs, and the tunable [`Config`]. No hardware or `esp-*` deps.

/// Absolute fan speeds plus the non-idempotent `Boost`.
///
/// Variant order is meaningful: it ascends `Off < S1 < … < S5 < Boost`, so the
/// derived `Ord` is the speed ranking used by the hysteresis logic. `Off` is the
/// floor only when a discrete OFF code is verified; otherwise S1 is the floor.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum FanSpeed {
    Off,
    S1,
    S2,
    S3,
    S4,
    S5,
    Boost,
}

impl FanSpeed {
    /// Lowest speed the auto controller will command (no discrete OFF verified).
    pub const AUTO_FLOOR: Self = Self::S1;
    /// Speed held after the sensor-fault grace window (a low fan, not OFF).
    pub const SAFE_DEFAULT: Self = Self::S1;

    /// True for the idempotent absolute speeds (S1–S5) that are safe to
    /// periodically re-assert. `Off` and `Boost` are excluded.
    #[must_use]
    pub fn is_absolute(self) -> bool {
        matches!(self, Self::S1 | Self::S2 | Self::S3 | Self::S4 | Self::S5)
    }
}

/// Controller operating mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Temperature/humidity drives the speed.
    Auto,
    /// User override holds a fixed speed until it times out.
    Manual,
    /// Sensor fault: hold last-good, then fall back to `safe_speed`.
    Safe,
}

/// A raw temperature + relative-humidity sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub temp_c: f32,
    pub rh_pct: f32,
}

/// Output of [`crate::Controller::step`]: what the actuator should do this tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    /// Do nothing this tick.
    None,
    /// Drive the given absolute speed (the actuator skips speeds it cannot emit,
    /// e.g. `Off` with no discrete code).
    SendIr(FanSpeed),
    /// Send the power TOGGLE (used for all-off when there is no discrete OFF).
    /// Non-idempotent — the controller only emits this with state tracking.
    PowerToggle,
}

/// Events fed to [`crate::Controller::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// Periodic tick. `reading == None` means the sensor read failed this tick.
    Tick {
        now_s: u32,
        reading: Option<Reading>,
    },
    /// Enter manual mode at the given speed (starts the override timer).
    SetManual(FanSpeed),
    /// Advance the manual speed one step from the current assumed speed
    /// (Off→S1→…→S5→Off), entering manual. The controller chooses the next
    /// speed from its own state so it can't drift from auto changes.
    CycleManual,
    /// Toggle Auto ↔ Manual.
    ToggleMode,
    /// All-off: discrete OFF if available, else a state-tracked power toggle.
    AllOff,
}

/// Short machine-readable explanation of the last decision, for the UI line and
/// for tests to assert on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    /// No command yet — waiting for the first valid reading.
    Boot,
    /// Auto changed the speed from the comfort mapping.
    AutoChange,
    /// Auto is within band; nothing to change.
    AutoHold,
    /// A change was wanted but blocked by minimum dwell.
    Dwell,
    /// Re-asserted the current absolute speed (open-loop self-heal).
    Reassert,
    /// Manual override is active.
    Manual,
    /// Sensor fault: holding last-good speed.
    Safe,
    /// Grace elapsed: dropped to `safe_speed`.
    SafeFallback,
    /// All-off action.
    AllOff,
}

/// One entry of the relative-humidity bias table: add `bias_c` once `rh >= rh_above_pct`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumidityBiasBand {
    pub rh_above_pct: f32,
    pub bias_c: f32,
}

/// Number of comfort→speed band edges.
pub const BAND_COUNT: usize = 5;
/// Number of humidity-bias entries.
pub const HUM_BAND_COUNT: usize = 5;

/// All tunable control parameters (defaults from PLAN §6/§8; NVS-overridable).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    /// Ascending `(lower_edge_c, speed)` table; comfort below the first edge maps
    /// to the auto floor (or `Off` if `off_available`). MUST be ascending by edge.
    pub bands: [(f32, FanSpeed); BAND_COUNT],
    /// Ascending humidity-bias table.
    pub humidity_bias: [HumidityBiasBand; HUM_BAND_COUNT],
    /// Only apply humidity bias when filtered temperature is at least this.
    pub humidity_bias_min_temp_c: f32,
    /// Deadband applied around each band edge to stop oscillation.
    pub hysteresis_c: f32,
    /// Minimum seconds between auto speed changes.
    pub min_dwell_s: u32,
    /// Temperature EMA smoothing factor.
    pub temp_ema_alpha: f32,
    /// Relative-humidity EMA smoothing factor.
    pub rh_ema_alpha: f32,
    /// Manual override auto-reverts to Auto after this many seconds.
    pub override_timeout_s: u32,
    /// Speed held once the sensor-fault grace window elapses (default S1).
    pub safe_speed: FanSpeed,
    /// Seconds of persistent sensor loss before dropping to `safe_speed`.
    pub safe_grace_s: u32,
    /// Consecutive bad/missing readings before entering SAFE.
    pub fault_threshold: u8,
    /// Seconds between open-loop re-asserts of the current absolute speed.
    pub reassert_interval_s: u32,
    /// Whether Boost may be commanded at high comfort.
    pub boost_enabled: bool,
    /// Comfort temperature at/above which S5 upgrades to Boost.
    pub boost_threshold_c: f32,
    /// Whether a verified discrete OFF code exists (else S1 is the floor).
    pub off_available: bool,
    /// Calibration offsets applied to raw sensor readings.
    pub temp_offset_c: f32,
    pub rh_offset_pct: f32,
    /// Control-loop tick period (used by the firmware; not by `step`).
    pub tick_s: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // Comfort temp (°C) -> speed. Below 24 -> floor (S1, no discrete OFF).
            bands: [
                (24.0, FanSpeed::S1),
                (26.0, FanSpeed::S2),
                (28.0, FanSpeed::S3),
                (30.0, FanSpeed::S4),
                (32.0, FanSpeed::S5),
            ],
            humidity_bias: [
                HumidityBiasBand {
                    rh_above_pct: 0.0,
                    bias_c: 0.0,
                },
                HumidityBiasBand {
                    rh_above_pct: 55.0,
                    bias_c: 0.5,
                },
                HumidityBiasBand {
                    rh_above_pct: 65.0,
                    bias_c: 1.0,
                },
                HumidityBiasBand {
                    rh_above_pct: 75.0,
                    bias_c: 1.5,
                },
                HumidityBiasBand {
                    rh_above_pct: 85.0,
                    bias_c: 2.0,
                },
            ],
            humidity_bias_min_temp_c: 26.0,
            hysteresis_c: 0.6,
            min_dwell_s: 90,
            temp_ema_alpha: 0.2,
            rh_ema_alpha: 0.1,
            override_timeout_s: 7200,
            safe_speed: FanSpeed::SAFE_DEFAULT,
            safe_grace_s: 600,
            fault_threshold: 5,
            reassert_interval_s: 300,
            boost_enabled: true,
            boost_threshold_c: 34.0,
            off_available: false,
            temp_offset_c: 0.0,
            rh_offset_pct: 0.0,
            tick_s: 2,
        }
    }
}

impl Config {
    /// Clamp NVS/user-supplied values into safe ranges. Callers must run this
    /// after loading config from NVS, before constructing a [`crate::Controller`],
    /// so a corrupt/hostile value can never make the controller misbehave (e.g.
    /// `safe_speed = Boost`, a zero re-assert interval, or NaN edges).
    pub fn sanitize(&mut self) {
        // safe_speed must be an idempotent low fallback: an absolute speed, or
        // Off only when a discrete OFF exists. Never Boost.
        self.safe_speed = match self.safe_speed {
            FanSpeed::Off if self.off_available => FanSpeed::Off,
            s if s.is_absolute() => s,
            _ => FanSpeed::S1,
        };
        if !self.hysteresis_c.is_finite() || self.hysteresis_c < 0.0 {
            self.hysteresis_c = 0.6;
        }
        if self.reassert_interval_s == 0 {
            self.reassert_interval_s = 300; // 0 would re-assert every tick
        }
        if self.fault_threshold == 0 {
            self.fault_threshold = 1;
        }
        if !self.humidity_bias_min_temp_c.is_finite() {
            self.humidity_bias_min_temp_c = 26.0;
        }
        if !self.boost_threshold_c.is_finite() {
            self.boost_threshold_c = 34.0;
        }
        if !self.temp_offset_c.is_finite() {
            self.temp_offset_c = 0.0;
        }
        if !self.rh_offset_pct.is_finite() {
            self.rh_offset_pct = 0.0;
        }
        // Clamp calibration offsets to plausible ranges so a corrupt NVS value
        // cannot skew a valid reading into a wrong (e.g. Boost-triggering) band.
        self.temp_offset_c = self.temp_offset_c.clamp(-10.0, 10.0);
        self.rh_offset_pct = self.rh_offset_pct.clamp(-20.0, 20.0);
        self.temp_ema_alpha = clamp01(self.temp_ema_alpha);
        self.rh_ema_alpha = clamp01(self.rh_ema_alpha);
        if self.tick_s == 0 {
            self.tick_s = Config::default().tick_s;
        } else {
            // ControlTask feeds a 30 s task watchdog once per loop; keep the
            // firmware tick comfortably below that even if NVS is corrupt.
            self.tick_s = self.tick_s.min(20);
        }
        // Reset table edges wholesale if any are non-finite (band lookup assumes
        // finite, ascending edges).
        if self.bands.iter().any(|(edge, _)| !edge.is_finite()) {
            self.bands = Config::default().bands;
        }
        if self
            .humidity_bias
            .iter()
            .any(|b| !b.rh_above_pct.is_finite() || !b.bias_c.is_finite())
        {
            self.humidity_bias = Config::default().humidity_bias;
        }
    }
}

fn clamp01(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
