//! UiTask, the shared control snapshot, and the ST7789 dashboard bring-up.
//!
//! The snapshot is a latest-value slot written by ControlTask and read here. The
//! UI is **non-critical** (PLAN §5): it copies the snapshot under a brief
//! `try_lock`, renders from the copy, may drop frames, and must never block the
//! control loop. Any display/PMU failure leaves the screen dark without
//! affecting fan control.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use control_core::{Controller, FanSpeed, Mode, Reason};
use esp_idf_hal::delay::{Ets, FreeRtos};
use esp_idf_hal::gpio::{Output, PinDriver};
use esp_idf_hal::spi::{SpiDeviceDriver, SpiDriver};
use esp_idf_svc::sys::esp_timer_get_time;
use log::{info, warn};
use mipidsi::interface::SpiInterface;
use mipidsi::models::ST7789;
use mipidsi::options::ColorInversion;
use mipidsi::Builder;

use crate::axp192::Axp192;
use crate::display::{Dashboard, TrendBuffer};

/// Latest control state for display/telemetry. All `Copy`, so UiTask can grab a
/// snapshot under a short lock and render without holding it.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub mode: Mode,
    pub assumed: Option<FanSpeed>,
    pub temp_c: Option<f32>,
    pub rh_pct: Option<f32>,
    pub comfort_c: Option<f32>,
    pub reason: Reason,
    pub fault_count: u8,
    /// Seconds since the last good sensor read (`None` if never read).
    pub sensor_age_s: Option<u32>,
    /// Seconds since the last IR command (`None` if none sent yet).
    pub ir_age_s: Option<u32>,
    /// I²C address the sensor was found at (0 if none).
    pub i2c_addr: u8,
    /// Last user-selected mode/speed persisted in NVS (informational).
    pub last_user_mode: Mode,
    pub last_user_speed: FanSpeed,
}

impl Snapshot {
    pub fn initial(last_user_mode: Mode, last_user_speed: FanSpeed, i2c_addr: u8) -> Self {
        Self {
            mode: Mode::Auto,
            assumed: None,
            temp_c: None,
            rh_pct: None,
            comfort_c: None,
            reason: Reason::Boot,
            fault_count: 0,
            sensor_age_s: None,
            ir_age_s: None,
            i2c_addr,
            last_user_mode,
            last_user_speed,
        }
    }
}

/// Shared latest-value snapshot slot.
pub type SharedSnapshot = Arc<Mutex<Snapshot>>;

/// Compile-time display power behaviour (from `firmware/build-config.toml`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    AlwaysOn,
    ButtonWake,
}

impl PowerMode {
    pub fn from_str(s: &str) -> Self {
        match s {
            "button_wake" => PowerMode::ButtonWake,
            _ => PowerMode::AlwaysOn,
        }
    }
}

/// Shared "display wake" timestamp. `button_wake` keeps the backlight off until
/// something (Button A in Step 10) calls [`WakeSignal::wake`]; the display then
/// stays on for `wake_seconds`. Stored as `uptime_s + 1` so 0 means "never".
/// (`AtomicU32`, not `AtomicU64` — the Xtensa target lacks 64-bit atomics.)
#[derive(Clone)]
pub struct WakeSignal(Arc<AtomicU32>);

impl WakeSignal {
    pub fn new() -> Self {
        Self(Arc::new(AtomicU32::new(0)))
    }

    pub fn wake(&self, now_s: u32) {
        self.0.store(now_s.wrapping_add(1), Ordering::Relaxed);
    }

    /// True while within `window_s` seconds of the last wake. Public so InputTask
    /// (Step 10) can decide whether a short press should be consumed for wake.
    pub fn is_awake(&self, now_s: u32, window_s: u32) -> bool {
        match self.0.load(Ordering::Relaxed) {
            0 => false,
            v => now_s.wrapping_sub(v.wrapping_sub(1)) < window_s,
        }
    }
}

impl Default for WakeSignal {
    fn default() -> Self {
        Self::new()
    }
}

/// Publish the current controller state into the shared slot. Called by
/// ControlTask; takes the lock only briefly via `try_lock`. If the UI thread is
/// mid-read we skip this frame rather than block the control loop.
#[allow(clippy::too_many_arguments)]
pub fn publish(
    slot: &SharedSnapshot,
    ctrl: &Controller,
    sensor_age_s: Option<u32>,
    ir_age_s: Option<u32>,
    i2c_addr: u8,
    last_user_mode: Mode,
    last_user_speed: FanSpeed,
) {
    if let Ok(mut snap) = slot.try_lock() {
        snap.mode = ctrl.mode();
        snap.assumed = ctrl.assumed_speed();
        snap.temp_c = ctrl.filtered_temp_c();
        snap.rh_pct = ctrl.filtered_rh_pct();
        snap.comfort_c = ctrl.comfort_c();
        snap.reason = ctrl.reason();
        snap.fault_count = ctrl.fault_count();
        snap.sensor_age_s = sensor_age_s;
        snap.ir_age_s = ir_age_s;
        snap.i2c_addr = i2c_addr;
        snap.last_user_mode = last_user_mode;
        snap.last_user_speed = last_user_speed;
    }
}

/// The display hardware handed to UiTask (all `Send`, constructed in main).
pub struct DisplayHw<'d> {
    pub axp: Axp192<'d>,
    pub spi: SpiDeviceDriver<'d, SpiDriver<'d>>,
    pub dc: PinDriver<'d, Output>,
    pub rst: PinDriver<'d, Output>,
    pub power_mode: PowerMode,
    pub wake_seconds: u32,
}

const RENDER_PERIOD_MS: u32 = 1000;
const TREND_PERIOD_S: u32 = 60; // 1 comfort sample/min -> ~1 h over 60 samples
const TREND_CAPACITY: usize = 60;
const BATTERY_PERIOD_S: u32 = 30;
const BACKLIGHT_PCT: u8 = 80;

/// UiTask entry point: bring up the ST7789 (via AXP192) and render the dashboard
/// from snapshots. Any init/draw failure logs once and the task either exits or
/// continues without drawing — control is never affected. `ui_ready` is set true
/// only once the panel is actually live, so InputTask never consumes a Button A
/// press for "wake" when there is no usable dashboard.
pub fn run(
    snapshot: SharedSnapshot,
    wake: WakeSignal,
    ui_ready: Arc<AtomicBool>,
    hw: DisplayHw<'static>,
) {
    let DisplayHw {
        mut axp,
        spi,
        dc,
        rst,
        power_mode,
        wake_seconds,
    } = hw;
    let _ = axp.set_brightness(BACKLIGHT_PCT);

    // SPI batch buffer for mipidsi; lives for the whole task.
    let mut buffer = [0u8; 512];
    let mut delay = Ets; // one-time init delays (busy-wait, off the control path)
    let di = SpiInterface::new(spi, dc, &mut buffer);
    let mut display = match Builder::new(ST7789, di)
        .display_size(135, 240)
        .display_offset(52, 40) // M5StickC Plus 135x240 panel offset (portrait)
        .invert_colors(ColorInversion::Inverted)
        .reset_pin(rst)
        .init(&mut delay)
    {
        Ok(display) => display,
        Err(_e) => {
            // Fail dark: ensure the backlight is off and run headless.
            ui_ready.store(false, Ordering::Relaxed);
            let _ = axp.backlight(false);
            warn!("[ui] ST7789 init failed; running headless (control unaffected)");
            return;
        }
    };
    ui_ready.store(true, Ordering::Relaxed);
    info!("[ui] ST7789 dashboard up");

    let mut trend = TrendBuffer::new(TREND_CAPACITY);
    let mut dashboard = Dashboard::new();
    let mut last_trend_s: Option<u32> = None;
    let mut last_battery_s: Option<u32> = None;
    let mut battery_pct: Option<u8> = None;
    let mut backlight_on = false; // panel starts dark (see build_display_hw)

    loop {
        let now_s = uptime_s();
        let snap = snapshot.try_lock().ok().map(|s| *s);

        if let Some(snap) = snap {
            // Downsample comfort into the RAM trend (never persisted).
            if let Some(comfort) = snap.comfort_c {
                if last_trend_s.is_none_or(|t| now_s.wrapping_sub(t) >= TREND_PERIOD_S) {
                    trend.push(comfort);
                    last_trend_s = Some(now_s);
                }
            }

            let want_on = match power_mode {
                PowerMode::AlwaysOn => true,
                PowerMode::ButtonWake => wake.is_awake(now_s, wake_seconds),
            };
            // Only commit the new state if the PMU write succeeded, so a failed
            // "off" can't leave the backlight stuck on.
            if want_on != backlight_on && axp.backlight(want_on).is_ok() {
                backlight_on = want_on;
            }
            if backlight_on {
                if last_battery_s.is_none_or(|t| now_s.wrapping_sub(t) >= BATTERY_PERIOD_S) {
                    battery_pct = axp.battery_percent().ok();
                    last_battery_s = Some(now_s);
                }
                // Drawing failures are non-fatal: drop the frame.
                let _ = dashboard.render(&mut display, &snap, &trend, battery_pct);
            }
        }

        FreeRtos::delay_ms(RENDER_PERIOD_MS);
    }
}

fn uptime_s() -> u32 {
    (unsafe { esp_timer_get_time() } / 1_000_000) as u32
}
