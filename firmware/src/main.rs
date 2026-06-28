//! M5StickC Plus 1.1 firmware entry point — integrated control system (PLAN §5).
//!
//! This (the main FreeRTOS task) IS the **ControlTask**: it runs the control
//! loop, owns the sensor + IR actuator, and is the ONLY task that feeds the task
//! watchdog. InputTask and UiTask are spawned at lower priority. ControlTask
//! never blocks on or waits for the UI or networking; the IR actuator (`Ir`) is
//! constructed here because it is not `Send` and cannot move into another thread.

use core::ptr;
use std::ffi::CStr;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use control_core::{Command, Config, Controller, FanSpeed, Input as CtrlInput, Mode};
use esp_idf_hal::delay::FreeRtos;
use esp_idf_hal::gpio::{AnyIOPin, InputPin, OutputPin, PinDriver, Pull};
use esp_idf_hal::i2c::{config::Config as I2cConfig, I2cDriver, I2C1};
use esp_idf_hal::peripherals::Peripherals;
use esp_idf_hal::spi::{
    config::Config as SpiConfig, config::MODE_3, SpiDeviceDriver, SpiDriverConfig, SPI2,
};
use esp_idf_hal::task::thread::ThreadSpawnConfiguration;
use esp_idf_hal::units::Hertz;
use esp_idf_svc::log::EspLogger;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys::{self, esp, esp_task_wdt_add, esp_task_wdt_reset, esp_timer_get_time};
use log::{info, warn};

mod axp192;
mod config;
mod display;
mod input;
mod ir;
mod sensor;
mod ui;

use axp192::Axp192;
use ir::Ir;
use sensor::Sht3x;
use ui::{DisplayHw, PowerMode, SharedSnapshot, Snapshot, WakeSignal};

const CONTROL_TICK_SECONDS: &str = env!("ATOMBERG_CONTROL_TICK_SECONDS");
const HEARTBEAT_BLINK_SECONDS: &str = env!("ATOMBERG_HEARTBEAT_BLINK_SECONDS");
const UI_POWER_MODE: &str = env!("ATOMBERG_UI_POWER_MODE");
const UI_WAKE_SECONDS: &str = env!("ATOMBERG_UI_WAKE_SECONDS");
const UI_WAKE_BUTTON: &str = env!("ATOMBERG_UI_WAKE_BUTTON");
const UI_WAKE_CONSUMES_SHORT_PRESS: &str = env!("ATOMBERG_UI_WAKE_CONSUMES_SHORT_PRESS");

// Side-header I²C wiring (PLAN §4). 100 kHz keeps a long sensor cable robust.
const I2C_BAUD_HZ: u32 = 100_000;
const HEARTBEAT_PULSE_MS: u32 = 20;
// The ESP32 SPI master path used by esp-idf-hal 0.46.2 rejects this display bus
// above ~26.6 MHz. Keep the ST7789 clock comfortably below that so display init
// cannot abort the boot path before ControlTask starts.
const DISPLAY_SPI_BAUD_HZ: u32 = 20_000_000;

fn main() -> anyhow::Result<()> {
    sys::link_patches();
    EspLogger::initialize_default();

    info!("esp-atomberg-ac firmware {}", env!("CARGO_PKG_VERSION"));
    info!("target board: M5StickC Plus 1.1 / ESP32-PICO-D4");
    info!(
        "build defaults: control_tick_s={CONTROL_TICK_SECONDS}, heartbeat_blink_s={HEARTBEAT_BLINK_SECONDS}, ui_power_mode={UI_POWER_MODE}, wake_seconds={UI_WAKE_SECONDS}, wake_button={UI_WAKE_BUTTON}, wake_consumes_short_press={UI_WAKE_CONSUMES_SHORT_PRESS}"
    );

    let peripherals = Peripherals::take()?;
    let pins = peripherals.pins;

    // --- persisted config (NVS) ---
    let nvs_partition = EspDefaultNvsPartition::take()?;
    let mut store = config::Store::new(nvs_partition)?;
    let mut base_cfg = Config::default();
    base_cfg.tick_s = CONTROL_TICK_SECONDS.parse().unwrap_or(base_cfg.tick_s);
    let persisted = store.load(base_cfg);
    let cfg = persisted.config; // sanitized, calibration applied
    let heartbeat_blink_s: u32 = HEARTBEAT_BLINK_SECONDS.parse().unwrap_or(0);
    let mut last_user_mode = persisted.last_mode;
    let mut last_user_speed = persisted.last_speed;
    info!(
        "config loaded: tick_s={} heartbeat_blink_s={} temp_offset={:.2} rh_offset={:.1} (last user mode={:?} speed={:?})",
        cfg.tick_s,
        heartbeat_blink_s,
        cfg.temp_offset_c,
        cfg.rh_offset_pct,
        last_user_mode,
        last_user_speed
    );

    // --- sensor + IR actuator (owned by ControlTask) ---
    let i2c_config = I2cConfig::new()
        .baudrate(Hertz(I2C_BAUD_HZ))
        .sda_enable_pullup(true)
        .scl_enable_pullup(true);
    let i2c = I2cDriver::new(peripherals.i2c0, pins.gpio26, pins.gpio0, &i2c_config)?;
    let mut sensor = match Sht3x::detect(i2c) {
        Ok(s) => {
            info!("SHT30 detected at I²C addr {:#04x}", s.address());
            Some(s)
        }
        Err(e) => {
            warn!("SHT30 not detected ({e}); ControlTask will run fault->SAFE");
            None
        }
    };
    let i2c_addr = sensor.as_ref().map_or(0, Sht3x::address);

    let mut ir = match Ir::new(pins.gpio9) {
        Ok(ir) => ir,
        Err(e) => {
            // The IR LED is the only actuator; without it the device cannot do
            // its job. Fail loud at init rather than "controlling" a fan we
            // cannot drive. (A sensor fault, by contrast, is handled via SAFE.)
            return Err(anyhow::anyhow!("IR actuator init failed: {e}"));
        }
    };

    // M5StickC Plus red LED (active-low, GPIO10): control-loop liveness heartbeat.
    let mut led = PinDriver::output(pins.gpio10)?;
    led.set_high()?;

    // --- shared snapshot + input event channel ---
    let snapshot: SharedSnapshot = Arc::new(Mutex::new(Snapshot::initial(
        last_user_mode,
        last_user_speed,
        i2c_addr,
    )));
    let (evt_tx, evt_rx) = mpsc::channel::<CtrlInput>();

    // --- display + input task wiring ---
    // Build the (non-critical) display first so InputTask knows whether a display
    // exists before deciding wake-consumption behaviour.
    let power_mode = PowerMode::from_str(UI_POWER_MODE);
    let wake_seconds: u32 = UI_WAKE_SECONDS.parse().unwrap_or(30);
    let wake_consumes_short_press = UI_WAKE_CONSUMES_SHORT_PRESS == "true";

    let ui_snapshot = snapshot.clone();
    let wake = WakeSignal::new();
    let ui_ready = Arc::new(AtomicBool::new(false));
    match build_display_hw(
        peripherals.i2c1,
        pins.gpio21,
        pins.gpio22,
        peripherals.spi2,
        pins.gpio13,
        pins.gpio15,
        pins.gpio5,
        pins.gpio23,
        pins.gpio18,
        power_mode,
        wake_seconds,
    ) {
        Ok(display_hw) => {
            // Show the dashboard at boot for one wake window (relevant to
            // button_wake; ignored by always_on).
            wake.wake(uptime_s());
            let ui_wake = wake.clone();
            let ui_ready_w = ui_ready.clone();
            // UI is non-critical: a spawn failure must not stop ControlTask.
            if let Err(e) = spawn_task(c"atb-ui", 32768, 2, move || {
                ui::run(ui_snapshot, ui_wake, ui_ready_w, display_hw);
            }) {
                warn!("UI task spawn failed ({e}); running headless");
            }
        }
        Err(e) => warn!("display unavailable ({e}); running headless"),
    }

    // InputTask (medium prio). Buttons are input-only, active-low; the board has
    // external pull-ups but we enable the internal one too for robustness.
    let button_a = PinDriver::input(pins.gpio37, Pull::Up)?;
    let button_b = PinDriver::input(pins.gpio39, Pull::Up)?;
    let wake_config = input::WakeConfig {
        signal: wake.clone(),
        power_mode,
        wake_seconds,
        consume_short_press: wake_consumes_short_press,
        // Consume short Button A only when the dashboard is actually live, so the
        // button keeps toggling mode if the UI is absent or fails to init.
        ui_ready: ui_ready.clone(),
    };
    spawn_task(c"atb-input", 4096, 5, move || {
        input::run(button_a, button_b, evt_tx, wake_config);
    })?;
    // Restore default spawn config for any library-spawned threads.
    ThreadSpawnConfiguration::default().set().ok();

    // --- ControlTask is this (main) task: feed the watchdog only here ---
    // Subscription failure is fatal: without it, a control-loop hang would not
    // reboot the board, defeating the fail-safe.
    esp!(unsafe { esp_task_wdt_add(ptr::null_mut()) })
        .map_err(|e| anyhow::anyhow!("task watchdog subscribe failed: {e}"))?;

    let mut controller = Controller::new(&cfg);
    let mut last_sensor_ok_s: Option<u32> = None;
    let mut last_ir_s: Option<u32> = None;
    let mut last_heartbeat_s: Option<u32> = None;
    let tick_period = Duration::from_secs(u64::from(cfg.tick_s.max(1)));

    loop {
        // --- periodic tick: sensor read (RAW; control-core calibrates) -> step ---
        let now_s = uptime_s();
        let reading = match sensor.as_mut().map(Sht3x::read) {
            Some(Ok(r)) => {
                last_sensor_ok_s = Some(now_s);
                Some(r)
            }
            Some(Err(e)) => {
                warn!("sensor read failed: {e}");
                None
            }
            None => None,
        };
        let cmd = controller.step(CtrlInput::Tick { now_s, reading }, &cfg);
        if actuate(&mut ir, cmd) {
            last_ir_s = Some(now_s);
        }
        publish(
            &snapshot,
            &controller,
            now_s,
            last_sensor_ok_s,
            last_ir_s,
            i2c_addr,
            last_user_mode,
            last_user_speed,
        );

        // Feed the watchdog and pulse the heartbeat LED at its own low duty cycle.
        unsafe { esp_task_wdt_reset() };
        if heartbeat_blink_s > 0 {
            let hb_now_s = uptime_s();
            if last_heartbeat_s
                .map(|last| hb_now_s.wrapping_sub(last) >= heartbeat_blink_s)
                .unwrap_or(true)
            {
                let _ = led.set_low();
                FreeRtos::delay_ms(HEARTBEAT_PULSE_MS);
                let _ = led.set_high();
                last_heartbeat_s = Some(hb_now_s);
            }
        }

        // --- service user input events responsively until the next tick is due ---
        // (so manual speed / all-off act immediately, not after a full tick).
        let deadline = Instant::now() + tick_period;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match evt_rx.recv_timeout(remaining) {
                Ok(evt) => {
                    let ev_now = uptime_s();
                    let prev_assumed = controller.assumed_speed();
                    let cmd = controller.step(evt, &cfg);
                    if actuate(&mut ir, cmd) {
                        last_ir_s = Some(ev_now);
                    } else if matches!(cmd, Command::PowerToggle) {
                        // A non-idempotent toggle that failed to transmit locally:
                        // roll back so the controller does not believe the fan is
                        // off (which would suppress an all-off retry).
                        controller.revert_assumed(prev_assumed);
                    }
                    persist_user_choice(
                        &mut store,
                        &controller,
                        &mut last_user_mode,
                        &mut last_user_speed,
                    );
                    publish(
                        &snapshot,
                        &controller,
                        ev_now,
                        last_sensor_ok_s,
                        last_ir_s,
                        i2c_addr,
                        last_user_mode,
                        last_user_speed,
                    );
                    unsafe { esp_task_wdt_reset() };
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // InputTask gone: don't busy-spin until the next tick.
                    FreeRtos::delay_ms(remaining.as_millis() as u32);
                    break;
                }
            }
        }
    }
}

/// Compute sensor/IR ages and publish a UI snapshot (non-blocking).
#[allow(clippy::too_many_arguments)]
fn publish(
    snapshot: &SharedSnapshot,
    ctrl: &Controller,
    now_s: u32,
    last_sensor_ok_s: Option<u32>,
    last_ir_s: Option<u32>,
    i2c_addr: u8,
    last_user_mode: Mode,
    last_user_speed: FanSpeed,
) {
    ui::publish(
        snapshot,
        ctrl,
        last_sensor_ok_s.map(|t| now_s.wrapping_sub(t)),
        last_ir_s.map(|t| now_s.wrapping_sub(t)),
        i2c_addr,
        last_user_mode,
        last_user_speed,
    );
}

/// Actuate a control command on the IR transmitter. Returns true only if IR was
/// actually emitted (a local send error returns false so the "last IR" age stays
/// accurate; the controller self-heals a missed absolute speed via re-assert).
fn actuate(ir: &mut Ir, cmd: Command) -> bool {
    match cmd {
        Command::SendIr(speed) => match ir.send(speed) {
            Ok(()) => true,
            Err(e) => {
                warn!("IR send {speed:?} failed: {e}");
                false
            }
        },
        Command::PowerToggle => match ir.send_power_toggle() {
            Ok(()) => true,
            Err(e) => {
                warn!("IR power-toggle failed: {e}");
                false
            }
        },
        Command::None => false,
    }
}

/// Persist the user's mode/speed when it changes (debounced; never persists
/// automatic speed changes — only called after a user input event).
fn persist_user_choice(
    store: &mut config::Store,
    ctrl: &Controller,
    last_mode: &mut Mode,
    last_speed: &mut FanSpeed,
) {
    let mode = ctrl.mode();
    let speed = ctrl.assumed_speed().unwrap_or(*last_speed);
    if mode == *last_mode && speed == *last_speed {
        return;
    }
    match store.save_mode(mode, speed) {
        Ok(()) => {
            *last_mode = mode;
            *last_speed = speed;
        }
        Err(e) => warn!("persist mode failed: {e}"),
    }
}

/// Monotonic uptime in seconds from the ESP timer.
fn uptime_s() -> u32 {
    (unsafe { esp_timer_get_time() } / 1_000_000) as u32
}

/// Construct the display hardware (AXP192 PMU on I²C1 + ST7789 SPI device). The
/// display is non-critical, so any failure is returned and the caller runs
/// headless. SDA=GPIO21/SCL=GPIO22; SPI MOSI=GPIO15/SCLK=GPIO13/CS=GPIO5,
/// DC=GPIO23, RST=GPIO18.
#[allow(clippy::too_many_arguments)]
fn build_display_hw(
    i2c1: I2C1<'static>,
    sda: impl InputPin + OutputPin + 'static,
    scl: impl InputPin + OutputPin + 'static,
    spi2: SPI2<'static>,
    sclk: impl OutputPin + 'static,
    mosi: impl OutputPin + 'static,
    cs: impl OutputPin + 'static,
    dc: impl OutputPin + 'static,
    rst: impl OutputPin + 'static,
    power_mode: PowerMode,
    wake_seconds: u32,
) -> anyhow::Result<DisplayHw<'static>> {
    let axp_i2c = I2cDriver::new(i2c1, sda, scl, &I2cConfig::new().baudrate(Hertz(400_000)))?;
    let mut axp = Axp192::new(axp_i2c)?;
    // Keep the panel dark until the ST7789 is up and a wake decision is made, so
    // a failure between here and first render leaves the screen off (fail dark).
    let _ = axp.backlight(false);
    let spi = SpiDeviceDriver::new_single(
        spi2,
        sclk,
        mosi,
        None::<AnyIOPin>,
        Some(cs),
        &SpiDriverConfig::new(),
        &SpiConfig::new()
            .baudrate(Hertz(DISPLAY_SPI_BAUD_HZ))
            .data_mode(MODE_3),
    )?;
    Ok(DisplayHw {
        axp,
        spi,
        dc: PinDriver::output(dc)?,
        rst: PinDriver::output(rst)?,
        power_mode,
        wake_seconds,
    })
}

/// Spawn a named task with a given stack and priority via the pthread config.
fn spawn_task(
    name: &'static CStr,
    stack_size: usize,
    priority: u8,
    f: impl FnOnce() + Send + 'static,
) -> anyhow::Result<()> {
    ThreadSpawnConfiguration {
        name: Some(name),
        stack_size,
        priority,
        ..Default::default()
    }
    .set()?;
    thread::Builder::new().stack_size(stack_size).spawn(f)?;
    Ok(())
}
