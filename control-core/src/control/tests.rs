use super::{band, comfort_c, hysteresis_target, Controller};
use crate::model::{Command, Config, FanSpeed, Input, Mode, Reading, Reason};

fn instant_cfg() -> Config {
    // alpha=1.0 makes the EMA track instantly so band/hysteresis logic is
    // deterministic without warm-up; dwell left at default unless overridden.
    Config {
        temp_ema_alpha: 1.0,
        rh_ema_alpha: 1.0,
        ..Config::default()
    }
}

fn tick(c: &mut Controller, now: u32, temp: f32, rh: f32, cfg: &Config) -> Command {
    c.step(
        Input::Tick {
            now_s: now,
            reading: Some(Reading {
                temp_c: temp,
                rh_pct: rh,
            }),
        },
        cfg,
    )
}

fn fault(c: &mut Controller, now: u32, cfg: &Config) -> Command {
    c.step(
        Input::Tick {
            now_s: now,
            reading: None,
        },
        cfg,
    )
}

/// First auto command for a fresh controller at a given comfort input.
fn first_cmd(temp: f32, rh: f32) -> Command {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, temp, rh, &cfg)
}

#[test]
fn sanitize_keeps_firmware_tick_below_watchdog_window() {
    let mut zero = Config {
        tick_s: 0,
        ..Config::default()
    };
    zero.sanitize();
    assert_eq!(zero.tick_s, Config::default().tick_s);

    let mut too_slow = Config {
        tick_s: 120,
        ..Config::default()
    };
    too_slow.sanitize();
    assert_eq!(too_slow.tick_s, 20);
}

// --- band mapping (PLAN §6) ---

#[test]
fn band_table_maps_comfort_to_speed() {
    // rh=40 -> no humidity bias, so comfort == temperature.
    assert_eq!(first_cmd(23.0, 40.0), Command::SendIr(FanSpeed::S1)); // <24 -> floor
    assert_eq!(first_cmd(25.0, 40.0), Command::SendIr(FanSpeed::S1));
    assert_eq!(first_cmd(27.0, 40.0), Command::SendIr(FanSpeed::S2));
    assert_eq!(first_cmd(29.0, 40.0), Command::SendIr(FanSpeed::S3));
    assert_eq!(first_cmd(31.0, 40.0), Command::SendIr(FanSpeed::S4));
    assert_eq!(first_cmd(33.0, 40.0), Command::SendIr(FanSpeed::S5));
    assert_eq!(first_cmd(35.0, 40.0), Command::SendIr(FanSpeed::Boost));
}

#[test]
fn off_unavailable_floors_at_s1() {
    let cfg = instant_cfg();
    assert!(!cfg.off_available);
    assert_eq!(band(10.0, &cfg), FanSpeed::S1);
}

#[test]
fn off_available_maps_cold_to_off() {
    let cfg = Config {
        off_available: true,
        ..instant_cfg()
    };
    assert_eq!(band(10.0, &cfg), FanSpeed::Off);
}

// --- humidity bias (PLAN §6) ---

#[test]
fn humidity_bias_raises_speed_only_when_warm() {
    // At 27 °C dry -> S2; humid (70% -> +1.0) lifts comfort to 28 -> S3.
    assert_eq!(first_cmd(27.0, 40.0), Command::SendIr(FanSpeed::S2));
    assert_eq!(first_cmd(27.0, 70.0), Command::SendIr(FanSpeed::S3));
}

#[test]
fn no_humidity_bias_below_min_temp() {
    let cfg = instant_cfg();
    // 25 °C is below humidity_bias_min_temp_c (26): high RH must NOT add bias.
    assert!((comfort_c(25.0, 95.0, &cfg) - 25.0).abs() < 1e-6);
    assert_eq!(first_cmd(25.0, 95.0), Command::SendIr(FanSpeed::S1));
}

#[test]
fn humidity_bias_table_values() {
    let cfg = instant_cfg();
    assert!((comfort_c(30.0, 50.0, &cfg) - 30.0).abs() < 1e-6); // <=55 -> +0.0
    assert!((comfort_c(30.0, 60.0, &cfg) - 30.5).abs() < 1e-6); // 55-65 -> +0.5
    assert!((comfort_c(30.0, 70.0, &cfg) - 31.0).abs() < 1e-6); // 65-75 -> +1.0
    assert!((comfort_c(30.0, 80.0, &cfg) - 31.5).abs() < 1e-6); // 75-85 -> +1.5
    assert!((comfort_c(30.0, 90.0, &cfg) - 32.0).abs() < 1e-6); // >85 -> +2.0
}

// --- hysteresis (PLAN §6) ---

#[test]
fn hysteresis_holds_within_deadband() {
    let cfg = instant_cfg();
    // Current S2; the S2->S3 edge is 28 with H=0.6 -> need >=28.6 to step up.
    assert_eq!(hysteresis_target(FanSpeed::S2, 28.2, &cfg), FanSpeed::S2);
    assert_eq!(hysteresis_target(FanSpeed::S2, 28.6, &cfg), FanSpeed::S3);
    // Current S3; lower edge 28 -> need <27.4 to step down.
    assert_eq!(hysteresis_target(FanSpeed::S3, 27.6, &cfg), FanSpeed::S3);
    assert_eq!(hysteresis_target(FanSpeed::S3, 27.3, &cfg), FanSpeed::S2);
}

#[test]
fn hysteresis_no_oscillation_at_boundary() {
    let cfg = Config {
        min_dwell_s: 0,
        ..instant_cfg()
    };
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 27.0, 40.0, &cfg); // -> S2
                                       // Hover just above the 28 edge but inside the deadband: must hold S2.
    assert_eq!(tick(&mut c, 1, 28.2, 40.0, &cfg), Command::None);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S2));
    // Cross edge + H: step up.
    assert_eq!(
        tick(&mut c, 2, 28.7, 40.0, &cfg),
        Command::SendIr(FanSpeed::S3)
    );
}

// --- minimum dwell (PLAN §6) ---

#[test]
fn min_dwell_blocks_rapid_changes() {
    let cfg = instant_cfg(); // min_dwell_s = 90 default
    let mut c = Controller::new(&cfg);
    assert_eq!(
        tick(&mut c, 0, 27.0, 40.0, &cfg),
        Command::SendIr(FanSpeed::S2)
    );
    // 10 s later a higher target is wanted but dwell blocks it.
    assert_eq!(tick(&mut c, 10, 29.0, 40.0, &cfg), Command::None);
    assert_eq!(c.reason(), Reason::Dwell);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S2));
    // After dwell elapses, the change commits.
    assert_eq!(
        tick(&mut c, 100, 29.0, 40.0, &cfg),
        Command::SendIr(FanSpeed::S3)
    );
}

// --- EMA smoothing ---

#[test]
fn temp_ema_smooths_readings() {
    let cfg = Config {
        temp_ema_alpha: 0.2,
        ..Config::default()
    };
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 20.0, 40.0, &cfg);
    assert!((c.filtered_temp_c().unwrap() - 20.0).abs() < 1e-6);
    tick(&mut c, 1, 30.0, 40.0, &cfg); // 20 + 0.2*(30-20) = 22
    assert!((c.filtered_temp_c().unwrap() - 22.0).abs() < 1e-4);
}

// --- override entry/expiry (PLAN §7) ---

#[test]
fn manual_override_then_auto_revert() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 28.0, 40.0, &cfg); // auto -> S3
    assert_eq!(
        c.step(Input::SetManual(FanSpeed::S5), &cfg),
        Command::SendIr(FanSpeed::S5)
    );
    assert_eq!(c.mode(), Mode::Manual);
    // Within the override window, manual holds.
    assert_eq!(tick(&mut c, 100, 24.0, 40.0, &cfg), Command::None);
    assert_eq!(c.mode(), Mode::Manual);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S5));
    // After the timeout, auto resumes and re-evaluates from the sensor.
    let cmd = tick(&mut c, cfg.override_timeout_s, 23.0, 40.0, &cfg);
    assert_eq!(c.mode(), Mode::Auto);
    assert_eq!(cmd, Command::SendIr(FanSpeed::S1));
}

#[test]
fn toggle_mode_flips_auto_manual() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 28.0, 40.0, &cfg);
    assert_eq!(c.step(Input::ToggleMode, &cfg), Command::None);
    assert_eq!(c.mode(), Mode::Manual);
    assert_eq!(c.step(Input::ToggleMode, &cfg), Command::None);
    assert_eq!(c.mode(), Mode::Auto);
}

#[test]
fn cycle_manual_advances_from_current_state() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // auto -> S4
                                       // Cycle advances from the controller's own assumed speed (S4 -> S5).
    assert_eq!(
        c.step(Input::CycleManual, &cfg),
        Command::SendIr(FanSpeed::S5)
    );
    assert_eq!(c.mode(), Mode::Manual);
    // S5 -> Off routes through all-off (power toggle since no discrete OFF).
    assert_eq!(c.step(Input::CycleManual, &cfg), Command::PowerToggle);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::Off));
    // Off -> S1 wraps the cycle.
    assert_eq!(
        c.step(Input::CycleManual, &cfg),
        Command::SendIr(FanSpeed::S1)
    );
}

// --- fault -> SAFE -> safe_speed (PLAN §8) ---

#[test]
fn faults_enter_safe_and_hold_last_good() {
    let cfg = instant_cfg(); // fault_threshold 5, safe_grace 600
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // -> S4
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S4));
    for now in 1..=4 {
        assert_eq!(fault(&mut c, now, &cfg), Command::None);
        assert_eq!(c.mode(), Mode::Auto);
    }
    // 5th consecutive fault enters SAFE, still holding the last-good S4.
    assert_eq!(fault(&mut c, 5, &cfg), Command::None);
    assert_eq!(c.mode(), Mode::Safe);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S4));
    assert_eq!(c.reason(), Reason::Safe);
}

#[test]
fn safe_falls_back_to_safe_speed_after_grace() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // -> S4
    for now in 1..=5 {
        fault(&mut c, now, &cfg);
    }
    assert_eq!(c.mode(), Mode::Safe);
    // Before grace elapses: still holding S4.
    assert_eq!(fault(&mut c, 100, &cfg), Command::None);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S4));
    // Grace measured from the first fault (t=1): at t>=601 drop to safe_speed S1.
    assert_eq!(fault(&mut c, 601, &cfg), Command::SendIr(FanSpeed::S1));
    assert_eq!(c.reason(), Reason::SafeFallback);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S1));
}

#[test]
fn safe_recovers_to_auto_on_valid_reading() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg);
    for now in 1..=5 {
        fault(&mut c, now, &cfg);
    }
    assert_eq!(c.mode(), Mode::Safe);
    tick(&mut c, 10, 30.0, 40.0, &cfg);
    assert_eq!(c.mode(), Mode::Auto);
    assert_eq!(c.fault_count(), 0);
}

// --- boot safety (PLAN §8) ---

#[test]
fn no_ir_until_first_valid_reading() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    // Dead sensor from boot: never command anything, even after entering SAFE.
    for now in 0..=10 {
        assert_eq!(fault(&mut c, now, &cfg), Command::None);
    }
    assert_eq!(c.assumed_speed(), None);
    assert_eq!(c.mode(), Mode::Safe);
    assert_eq!(c.reason(), Reason::Safe);
}

#[test]
fn boot_reason_before_any_reading() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    assert_eq!(fault(&mut c, 0, &cfg), Command::None);
    assert_eq!(c.reason(), Reason::Boot);
}

// --- periodic re-assert (PLAN §5) ---

#[test]
fn reasserts_absolute_speed_after_interval() {
    let cfg = instant_cfg(); // reassert_interval_s 300
    let mut c = Controller::new(&cfg);
    assert_eq!(
        tick(&mut c, 0, 28.0, 40.0, &cfg),
        Command::SendIr(FanSpeed::S3)
    );
    // No change before the interval -> no IR.
    assert_eq!(tick(&mut c, 100, 28.0, 40.0, &cfg), Command::None);
    // At the interval, re-assert the same absolute speed.
    assert_eq!(
        tick(&mut c, 300, 28.0, 40.0, &cfg),
        Command::SendIr(FanSpeed::S3)
    );
    assert_eq!(c.reason(), Reason::Reassert);
}

#[test]
fn boost_is_never_reasserted() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    assert_eq!(
        tick(&mut c, 0, 35.0, 40.0, &cfg),
        Command::SendIr(FanSpeed::Boost)
    );
    // Even past the re-assert interval, Boost (non-idempotent) is not re-sent.
    assert_eq!(tick(&mut c, 600, 35.0, 40.0, &cfg), Command::None);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::Boost));
}

// --- all-off semantics (PLAN §7/§8) ---

#[test]
fn all_off_toggles_then_guards_against_re_toggle() {
    let cfg = instant_cfg(); // off_available = false -> power toggle path
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // fan on at S4
                                       // First all-off: believe fan is on -> send a power toggle to turn it off.
    assert_eq!(c.step(Input::AllOff, &cfg), Command::PowerToggle);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::Off));
    // Second all-off: already off -> do NOT toggle (would turn it back on).
    assert_eq!(c.step(Input::AllOff, &cfg), Command::None);
}

#[test]
fn all_off_uses_discrete_off_when_available() {
    let cfg = Config {
        off_available: true,
        ..instant_cfg()
    };
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg);
    assert_eq!(c.step(Input::AllOff, &cfg), Command::SendIr(FanSpeed::Off));
}

#[test]
fn revert_assumed_allows_all_off_retry_after_failed_toggle() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // fan on at S4
    let prev = c.assumed_speed();
    assert_eq!(c.step(Input::AllOff, &cfg), Command::PowerToggle);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::Off));
    // Actuator reported a confirmed local send failure: roll back so the fan is
    // not wrongly believed off, and a retry can toggle again.
    c.revert_assumed(prev);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S4));
    assert_eq!(c.step(Input::AllOff, &cfg), Command::PowerToggle);
}

#[test]
fn manual_off_without_discrete_code_does_not_fake_off() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    // From an unknown boot state (assumed None), manual-off must NOT claim Off
    // or toggle blindly — that could turn the fan on.
    assert_eq!(c.step(Input::SetManual(FanSpeed::Off), &cfg), Command::None);
    assert_eq!(c.assumed_speed(), None);
    assert_eq!(c.mode(), Mode::Auto);
}

#[test]
fn manual_off_toggles_when_fan_believed_on() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // fan on at S4
                                       // Now manual-off has a known on-state -> state-tracked power toggle.
    assert_eq!(
        c.step(Input::SetManual(FanSpeed::Off), &cfg),
        Command::PowerToggle
    );
    assert_eq!(c.assumed_speed(), Some(FanSpeed::Off));
    assert_eq!(c.mode(), Mode::Manual);
}

#[test]
fn all_off_at_boot_does_not_toggle_from_unknown_state() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    // assumed == None: never blind-toggle, never enter a long manual override.
    assert_eq!(c.step(Input::AllOff, &cfg), Command::None);
    assert_eq!(c.assumed_speed(), None);
    assert_eq!(c.mode(), Mode::Auto);
}

#[test]
fn manual_sensor_loss_enters_safe_after_threshold() {
    let cfg = instant_cfg();
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg); // auto -> S4
    c.step(Input::SetManual(FanSpeed::S2), &cfg); // pin manual S2
    assert_eq!(c.mode(), Mode::Manual);
    for now in 1..=5 {
        fault(&mut c, now, &cfg);
    }
    // A dead sensor must not let a manual hold bypass fail-safe.
    assert_eq!(c.mode(), Mode::Safe);
    assert_eq!(c.assumed_speed(), Some(FanSpeed::S2)); // holds last-good
}

#[test]
fn sanitize_coerces_unsafe_safe_speed_to_s1() {
    let mut cfg = Config {
        safe_speed: FanSpeed::Boost,
        ..Config::default()
    };
    cfg.sanitize();
    assert_eq!(cfg.safe_speed, FanSpeed::S1);

    // Off as safe_speed is invalid without a discrete OFF code.
    let mut cfg2 = Config {
        safe_speed: FanSpeed::Off,
        off_available: false,
        ..Config::default()
    };
    cfg2.sanitize();
    assert_eq!(cfg2.safe_speed, FanSpeed::S1);
}

#[test]
fn sanitize_clamps_calibration_offsets() {
    let mut cfg = Config {
        temp_offset_c: 50.0,
        rh_offset_pct: -90.0,
        ..Config::default()
    };
    cfg.sanitize();
    assert_eq!(cfg.temp_offset_c, 10.0);
    assert_eq!(cfg.rh_offset_pct, -20.0);

    let mut nan_cfg = Config {
        temp_offset_c: f32::NAN,
        ..Config::default()
    };
    nan_cfg.sanitize();
    assert_eq!(nan_cfg.temp_offset_c, 0.0);
}

#[test]
fn safe_fallback_never_emits_boost_even_if_misconfigured() {
    // Unsanitized config with safe_speed=Boost: tick_safe must still emit a low
    // absolute speed, never Boost.
    let cfg = Config {
        safe_speed: FanSpeed::Boost,
        temp_ema_alpha: 1.0,
        rh_ema_alpha: 1.0,
        ..Config::default()
    };
    let mut c = Controller::new(&cfg);
    tick(&mut c, 0, 30.0, 40.0, &cfg);
    for now in 1..=5 {
        fault(&mut c, now, &cfg);
    }
    let cmd = fault(&mut c, 601, &cfg);
    assert_eq!(cmd, Command::SendIr(FanSpeed::S1));
}
