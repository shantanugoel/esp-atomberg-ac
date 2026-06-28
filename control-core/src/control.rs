//! The comfort-control state machine: pure `step()` over (state, input, config).
//!
//! Open-loop actuation (PLAN §5/§8): the controller tracks an *assumed* fan
//! speed and only periodically re-asserts **idempotent absolute speeds (S1–S5)**
//! — never a toggle or Boost. No I/O, no panics, fully host-tested.

use crate::failsafe::{calibrate, reading_is_valid};
use crate::filter::Ema;
use crate::model::{Command, Config, FanSpeed, Input, Mode, Reading, Reason};

/// Comfort-control state machine. Construct with [`Controller::new`], drive with
/// [`Controller::step`].
#[derive(Clone, Debug)]
pub struct Controller {
    mode: Mode,
    /// Assumed current fan speed. `None` until the first command is emitted — at
    /// boot we never actuate until a fresh valid reading computes a target.
    assumed: Option<FanSpeed>,
    temp_ema: Ema,
    rh_ema: Ema,
    last_change_s: u32,
    last_ir_s: u32,
    override_start_s: Option<u32>,
    fault_count: u8,
    fault_since_s: Option<u32>,
    now_s: u32,
    last_comfort_c: Option<f32>,
    last_reason: Reason,
}

impl Controller {
    /// New controller in Auto mode with smoothing seeded from `cfg`.
    ///
    /// Boot is **always Auto**, never a resumed Manual/Safe. The assumed fan
    /// speed starts `None`, so we never actuate until a fresh valid reading
    /// computes a target (PLAN §8 boot rule). A persisted Manual override is
    /// intentionally not resumed: the assumed fan state is unknown at boot and
    /// the stored speed must not be blindly re-asserted, so Manual is re-entered
    /// via the buttons instead.
    #[must_use]
    pub fn new(cfg: &Config) -> Self {
        Self {
            mode: Mode::Auto,
            assumed: None,
            temp_ema: Ema::new(cfg.temp_ema_alpha),
            rh_ema: Ema::new(cfg.rh_ema_alpha),
            last_change_s: 0,
            last_ir_s: 0,
            override_start_s: None,
            fault_count: 0,
            fault_since_s: None,
            now_s: 0,
            last_comfort_c: None,
            last_reason: Reason::Boot,
        }
    }

    // --- read-only accessors for the UI/telemetry snapshot ---
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }
    #[must_use]
    pub fn assumed_speed(&self) -> Option<FanSpeed> {
        self.assumed
    }
    #[must_use]
    pub fn filtered_temp_c(&self) -> Option<f32> {
        self.temp_ema.value()
    }
    #[must_use]
    pub fn filtered_rh_pct(&self) -> Option<f32> {
        self.rh_ema.value()
    }
    #[must_use]
    pub fn comfort_c(&self) -> Option<f32> {
        self.last_comfort_c
    }
    #[must_use]
    pub fn reason(&self) -> Reason {
        self.last_reason
    }
    #[must_use]
    pub fn fault_count(&self) -> u8 {
        self.fault_count
    }

    /// Roll back an optimistic assumed-speed commit after the actuator reports a
    /// confirmed LOCAL failure to transmit (e.g. a failed, non-idempotent power
    /// toggle). Without this, a failed toggle would leave the controller
    /// believing the fan is off and suppress an all-off retry. `prev` is the
    /// assumed speed captured immediately before the `step` that emitted the
    /// command.
    pub fn revert_assumed(&mut self, prev: Option<FanSpeed>) {
        self.assumed = prev;
    }

    /// Pure transition: returns the actuator command for this input.
    pub fn step(&mut self, input: Input, cfg: &Config) -> Command {
        match input {
            Input::Tick { now_s, reading } => self.on_tick(now_s, reading, cfg),
            Input::SetManual(speed) => self.on_set_manual(speed, cfg),
            Input::CycleManual => self.on_cycle_manual(cfg),
            Input::ToggleMode => self.on_toggle_mode(),
            Input::AllOff => self.on_all_off(cfg),
        }
    }

    fn on_tick(&mut self, now_s: u32, reading: Option<Reading>, cfg: &Config) -> Command {
        self.now_s = now_s;

        // Manual override expiry -> back to Auto (wrap-safe elapsed check).
        if self.mode == Mode::Manual {
            if let Some(start) = self.override_start_s {
                if now_s.wrapping_sub(start) >= cfg.override_timeout_s {
                    self.mode = Mode::Auto;
                    self.override_start_s = None;
                }
            }
        }

        // Validate + smooth, or count the fault.
        let fresh = match reading {
            Some(r) if reading_is_valid(r) => {
                let cal = calibrate(r, cfg);
                self.temp_ema.update(cal.temp_c);
                self.rh_ema.update(cal.rh_pct);
                self.fault_count = 0;
                self.fault_since_s = None;
                if self.mode == Mode::Safe {
                    self.mode = Mode::Auto; // recovered
                }
                true
            }
            _ => {
                self.fault_count = self.fault_count.saturating_add(1);
                if self.fault_since_s.is_none() {
                    self.fault_since_s = Some(now_s);
                }
                // Faults force SAFE from Auto OR Manual (a forgotten manual hold
                // must not bypass fail-safe when the sensor dies). Clear the
                // override so SAFE owns the speed.
                if matches!(self.mode, Mode::Auto | Mode::Manual)
                    && self.fault_count >= cfg.fault_threshold
                {
                    self.mode = Mode::Safe;
                    self.override_start_s = None;
                }
                false
            }
        };

        match self.mode {
            Mode::Manual => self.tick_manual(cfg),
            Mode::Safe => self.tick_safe(now_s, cfg),
            Mode::Auto => self.tick_auto(now_s, fresh, cfg),
        }
    }

    fn tick_auto(&mut self, now_s: u32, fresh: bool, cfg: &Config) -> Command {
        let Some(temp) = self.temp_ema.value() else {
            // No valid reading yet -> never actuate at boot.
            self.last_reason = Reason::Boot;
            return Command::None;
        };
        if !fresh {
            // Stale tick (fault below threshold): hold last-good, maybe re-assert.
            return self.maybe_reassert(now_s, Reason::AutoHold, cfg);
        }

        let rh = self.rh_ema.value().unwrap_or(temp); // both EMAs advance together
        let comfort = comfort_c(temp, rh, cfg);
        self.last_comfort_c = Some(comfort);

        let desired = match self.assumed {
            None => band(comfort, cfg),
            Some(cur) => hysteresis_target(cur, comfort, cfg),
        };

        match self.assumed {
            None => self.commit_change(now_s, desired, cfg),
            Some(cur) if desired != cur => {
                if now_s.wrapping_sub(self.last_change_s) >= cfg.min_dwell_s {
                    self.commit_change(now_s, desired, cfg)
                } else {
                    // Dwell blocks the change; still re-assert current if due.
                    self.maybe_reassert(now_s, Reason::Dwell, cfg)
                }
            }
            Some(_) => self.maybe_reassert(now_s, Reason::AutoHold, cfg),
        }
    }

    fn tick_manual(&mut self, cfg: &Config) -> Command {
        self.maybe_reassert(self.now_s, Reason::Manual, cfg)
    }

    fn tick_safe(&mut self, now_s: u32, cfg: &Config) -> Command {
        // Never actuated yet (e.g. dead sensor from boot): stay silent.
        let Some(cur) = self.assumed else {
            self.last_reason = Reason::Safe;
            return Command::None;
        };

        let since = self.fault_since_s.unwrap_or(now_s);
        let safe_speed = effective_safe_speed(cfg);
        if now_s.wrapping_sub(since) >= cfg.safe_grace_s {
            if cur != safe_speed {
                return self.commit_change_reason(now_s, safe_speed, Reason::SafeFallback, cfg);
            }
            return self.maybe_reassert(now_s, Reason::SafeFallback, cfg);
        }
        // Within grace: hold last-good, re-assert to self-heal.
        self.maybe_reassert(now_s, Reason::Safe, cfg)
    }

    fn on_cycle_manual(&mut self, cfg: &Config) -> Command {
        // Advance from the controller's own assumed speed so the cycle never
        // drifts from automatic changes. Reaching Off routes through all-off so
        // the (toggle) power semantics stay state-tracked.
        let next = match self.assumed {
            None | Some(FanSpeed::Off) => FanSpeed::S1,
            Some(FanSpeed::S1) => FanSpeed::S2,
            Some(FanSpeed::S2) => FanSpeed::S3,
            Some(FanSpeed::S3) => FanSpeed::S4,
            Some(FanSpeed::S4) => FanSpeed::S5,
            Some(FanSpeed::S5) | Some(FanSpeed::Boost) => FanSpeed::Off,
        };
        self.on_set_manual(next, cfg)
    }

    fn on_set_manual(&mut self, speed: FanSpeed, cfg: &Config) -> Command {
        // PLAN §7: entering manual sends the IR command IMMEDIATELY. This is a
        // deliberate, present-user action, so it actuates even at boot or during
        // SAFE — distinct from the §8 boot rule, which only bars *automatic*
        // re-assertion of a stored speed before a fresh reading. Manual control
        // must keep working when the sensor is dead (that's when it matters most).
        // Manual "off" goes through the state-tracked all-off path so we never
        // claim the fan is off without actually turning it off.
        if speed == FanSpeed::Off {
            return self.on_all_off(cfg);
        }
        self.mode = Mode::Manual;
        self.override_start_s = Some(self.now_s);
        self.assumed = Some(speed);
        self.last_change_s = self.now_s;
        self.last_ir_s = self.now_s;
        self.last_reason = Reason::Manual;
        command_for_speed(speed, cfg)
    }

    fn on_toggle_mode(&mut self) -> Command {
        match self.mode {
            Mode::Auto => {
                self.mode = Mode::Manual;
                self.override_start_s = Some(self.now_s);
                self.last_reason = Reason::Manual;
            }
            Mode::Manual | Mode::Safe => {
                self.mode = Mode::Auto;
                self.override_start_s = None;
                self.last_reason = Reason::AutoHold;
            }
        }
        // No immediate actuation; the next tick recomputes/holds.
        Command::None
    }

    fn on_all_off(&mut self, cfg: &Config) -> Command {
        if cfg.off_available {
            self.mode = Mode::Manual;
            self.override_start_s = Some(self.now_s);
            return self.commit_change_reason(self.now_s, FanSpeed::Off, Reason::AllOff, cfg);
        }
        // No discrete OFF: a power toggle is only safe when we BELIEVE the fan is
        // on. From an unknown state (assumed == None, e.g. at boot) or when we
        // already believe it is off, do nothing — a blind toggle could turn it ON.
        match self.assumed {
            Some(cur) if cur != FanSpeed::Off => {
                self.mode = Mode::Manual;
                self.override_start_s = Some(self.now_s);
                self.assumed = Some(FanSpeed::Off);
                self.last_change_s = self.now_s;
                self.last_ir_s = self.now_s;
                self.last_reason = Reason::AllOff;
                Command::PowerToggle
            }
            _ => Command::None,
        }
    }

    fn commit_change(&mut self, now_s: u32, speed: FanSpeed, cfg: &Config) -> Command {
        self.commit_change_reason(now_s, speed, Reason::AutoChange, cfg)
    }

    fn commit_change_reason(
        &mut self,
        now_s: u32,
        speed: FanSpeed,
        reason: Reason,
        cfg: &Config,
    ) -> Command {
        self.assumed = Some(speed);
        self.last_change_s = now_s;
        self.last_ir_s = now_s;
        self.last_reason = reason;
        command_for_speed(speed, cfg)
    }

    /// Re-assert the current absolute speed if the re-assert window elapsed.
    /// Only S1–S5 are re-asserted; `hold_reason` is recorded otherwise.
    fn maybe_reassert(&mut self, now_s: u32, hold_reason: Reason, cfg: &Config) -> Command {
        if let Some(cur) = self.assumed {
            if cur.is_absolute() && now_s.wrapping_sub(self.last_ir_s) >= cfg.reassert_interval_s {
                self.last_ir_s = now_s;
                self.last_reason = Reason::Reassert;
                return Command::SendIr(cur);
            }
        }
        self.last_reason = hold_reason;
        Command::None
    }
}

/// The effective SAFE fallback speed: defensive against an unsanitized config so
/// SAFE can never emit `Boost` or an unactuatable `Off`.
fn effective_safe_speed(cfg: &Config) -> FanSpeed {
    match cfg.safe_speed {
        FanSpeed::Off if cfg.off_available => FanSpeed::Off,
        s if s.is_absolute() => s,
        _ => FanSpeed::AUTO_FLOOR,
    }
}

/// Map a desired speed to a command, suppressing `Off` when no discrete OFF
/// code exists (the actuator cannot emit it).
fn command_for_speed(speed: FanSpeed, cfg: &Config) -> Command {
    match speed {
        FanSpeed::Off if !cfg.off_available => Command::None,
        other => Command::SendIr(other),
    }
}

/// Comfort temperature = filtered temp + humidity bias (bias only when warm).
fn comfort_c(temp: f32, rh: f32, cfg: &Config) -> f32 {
    temp + humidity_bias(temp, rh, cfg)
}

fn humidity_bias(temp: f32, rh: f32, cfg: &Config) -> f32 {
    if temp < cfg.humidity_bias_min_temp_c {
        return 0.0;
    }
    let mut bias = 0.0;
    for band in &cfg.humidity_bias {
        if rh >= band.rh_above_pct {
            bias = band.bias_c;
        }
    }
    bias
}

/// Plain band lookup (no hysteresis): highest edge ≤ comfort wins; below the
/// lowest edge is `Off` (or the floor when no discrete OFF). S5 upgrades to
/// Boost at/above the boost threshold.
fn band(comfort: f32, cfg: &Config) -> FanSpeed {
    let mut speed = FanSpeed::Off;
    for &(edge, s) in &cfg.bands {
        if comfort >= edge {
            speed = s;
        }
    }
    if speed == FanSpeed::S5 && cfg.boost_enabled && comfort >= cfg.boost_threshold_c {
        speed = FanSpeed::Boost;
    }
    if speed == FanSpeed::Off && !cfg.off_available {
        speed = FanSpeed::AUTO_FLOOR;
    }
    speed
}

/// Hysteresis: step up only when comfort is `H` past the upper edge, step down
/// only when `H` below the lower edge, else hold. Implemented by evaluating the
/// band at `comfort ∓ H`.
fn hysteresis_target(current: FanSpeed, comfort: f32, cfg: &Config) -> FanSpeed {
    let h = cfg.hysteresis_c;
    let up = band(comfort - h, cfg);
    let down = band(comfort + h, cfg);
    if up > current {
        up
    } else if down < current {
        down
    } else {
        current
    }
}

#[cfg(test)]
mod tests;
