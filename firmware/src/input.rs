//! InputTask: debounce the two buttons into control events (PLAN §7).
//!
//! Button A (GPIO37): short press = toggle Auto/Manual, long press = all-off.
//! Button B (GPIO39): each press cycles the manual speed (the control core picks
//! the next speed from its own assumed state, so it can't drift from auto
//! changes). Both are input-only, active-low (pressed == low).
//!
//! Display wake (PLAN §5): any press wakes the dashboard. In `button_wake` mode,
//! if `wake_consumes_short_press` is set and the display is asleep, a short
//! Button A press wakes the display ONLY (it does not toggle mode). Long-press
//! all-off is a safety/control action and is NEVER consumed by wake.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use control_core::Input as CtrlInput;
use esp_idf_hal::delay::FreeRtos;
use esp_idf_hal::gpio::{Input, PinDriver};
use esp_idf_svc::sys::esp_timer_get_time;

use crate::ui::{PowerMode, WakeSignal};

const POLL_MS: u32 = 20;
const DEBOUNCE_SAMPLES: u8 = 2;
const LONG_PRESS_MS: u32 = 1000;

/// Display-wake behaviour passed to InputTask.
pub struct WakeConfig {
    pub signal: WakeSignal,
    pub power_mode: PowerMode,
    pub wake_seconds: u32,
    /// Compile-time `wake_consumes_short_press`. A short Button A press is only
    /// actually consumed for wake when this is set AND the dashboard is live
    /// (`ui_ready`), so Button A still toggles mode when the display is absent
    /// or failed to initialise.
    pub consume_short_press: bool,
    pub ui_ready: Arc<AtomicBool>,
}

impl WakeConfig {
    fn consume_enabled(&self) -> bool {
        self.consume_short_press && self.ui_ready.load(Ordering::Relaxed)
    }
}

/// Two-sample debouncer reporting press/release edges.
struct Debouncer {
    stable: bool,
    candidate: bool,
    count: u8,
}

impl Debouncer {
    fn new() -> Self {
        Self {
            stable: false,
            candidate: false,
            count: 0,
        }
    }

    /// Feed a raw level; `Some(true)` on a debounced press edge, `Some(false)`
    /// on a release edge, `None` otherwise.
    fn update(&mut self, raw: bool) -> Option<bool> {
        if raw == self.stable {
            self.candidate = raw;
            self.count = 0;
            return None;
        }
        if raw == self.candidate {
            self.count = self.count.saturating_add(1);
            if self.count >= DEBOUNCE_SAMPLES {
                self.stable = raw;
                self.count = 0;
                return Some(raw);
            }
        } else {
            self.candidate = raw;
            self.count = 1;
        }
        None
    }

    fn pressed(&self) -> bool {
        self.stable
    }
}

/// InputTask entry point. Polls both buttons, debounces, and emits events.
pub fn run(
    button_a: PinDriver<'static, Input>,
    button_b: PinDriver<'static, Input>,
    tx: Sender<CtrlInput>,
    wake: WakeConfig,
) {
    let mut a_db = Debouncer::new();
    let mut b_db = Debouncer::new();
    let mut a_held_ms: u32 = 0;
    let mut a_long_fired = false;
    // Whether the most recent Button A press was consumed for display wake.
    let mut a_consumed_for_wake = false;

    loop {
        FreeRtos::delay_ms(POLL_MS);
        let now_s = uptime_s();

        // Button A.
        match a_db.update(button_a.is_low()) {
            Some(true) => {
                // Press started: any press wakes the display. Decide up front
                // whether a *short* press should be consumed for wake-only.
                let asleep = wake.power_mode == PowerMode::ButtonWake
                    && !wake.signal.is_awake(now_s, wake.wake_seconds);
                a_consumed_for_wake = wake.consume_enabled() && asleep;
                wake.signal.wake(now_s);
                a_held_ms = 0;
                a_long_fired = false;
            }
            Some(false) => {
                // Release: emit ToggleMode for a short press unless the press
                // was consumed for wake or already fired the long-press all-off.
                if !a_long_fired && !a_consumed_for_wake {
                    let _ = tx.send(CtrlInput::ToggleMode);
                }
                a_held_ms = 0;
                a_long_fired = false;
                a_consumed_for_wake = false;
            }
            None => {}
        }
        if a_db.pressed() {
            a_held_ms = a_held_ms.saturating_add(POLL_MS);
            if !a_long_fired && a_held_ms >= LONG_PRESS_MS {
                a_long_fired = true;
                // Long-press all-off is never masked by display wake.
                wake.signal.wake(now_s);
                let _ = tx.send(CtrlInput::AllOff);
            }
        }

        // Button B: each debounced press cycles the manual speed and wakes.
        if let Some(true) = b_db.update(button_b.is_low()) {
            wake.signal.wake(now_s);
            let _ = tx.send(CtrlInput::CycleManual);
        }
    }
}

fn uptime_s() -> u32 {
    (unsafe { esp_timer_get_time() } / 1_000_000) as u32
}
