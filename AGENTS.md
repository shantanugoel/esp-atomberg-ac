# AGENTS.md

Guidance for AI agents working in this repo. Read `PLAN.md` for the full design. This file lists
only the project-specific rules that aren't obvious from the code.

## What this project is
Firmware that reads room temperature + relative humidity from an **SHT3x** sensor and drives an
**Atomberg Aris** ceiling fan's speed by **emulating its IR remote** (NEC, 38 kHz). Target board:
**M5StickC Plus 1.1** (ESP32-PICO-D4, Xtensa LX6). Control is **non-invasive** — never anything
touching AC mains.

## Hard constraints
- **No Arduino.** Do not add the Arduino framework, `Arduino.h`, or Arduino-only M5 libraries
  (`M5StickCPlus.h`, etc.). They are banned even when convenient.
- **Tech preference order:** Rust on ESP-IDF (`std`, `esp-idf-hal` + `esp-idf-svc`) → PlatformIO
  `framework = espidf` → native ESP-IDF (C). Stay in Rust unless the Xtensa toolchain genuinely
  blocks you; if you fall back, say why in the PR.
- **Wi-Fi is optional telemetry only.** The fan-control loop must run fully standalone and must
  **never** block on, wait for, or be affected by networking. **ControlTask must not call MQTT/HTTP
  directly** — it enqueues to a bounded channel that a separate NetTask drains, dropping on
  backpressure. All Wi-Fi/MQTT/HTTP lives in NetTask.
- **Never commit secrets.** Wi-Fi/MQTT/Atomberg-cloud credentials live in git-ignored `cfg.toml` or
  NVS provisioning. Confirm `.gitignore` covers `cfg.toml`, `/target`, `*.bin` before committing.

## Architecture rules (don't violate)
- Keep all decision logic in the **`control-core`** crate: no `esp-*` / hardware deps, `no_std`-
  friendly, pure `step()` function. Hardware lives only in `firmware/`. If you find yourself importing
  `esp_idf_*` into `control-core`, stop — you're in the wrong crate.
- IR is **open-loop**: track assumed fan state and **periodically re-assert** — **only idempotent
  absolute speeds (1–5), never a toggle**. Re-sending a power-*toggle* would flip the fan to the
  wrong state. Don't assume a sent command landed.
- **OFF/power semantics:** only implement OFF if a **discrete OFF code** is captured/verified. If
  "power" is a toggle, keep S1 as the floor and reach OFF only via an explicit, state-tracked action.
- Actuator is swappable: new control channels (Wi-Fi API, RF, BLE) must be implemented as a new
  `Command` backend behind the same `control-core` interface — never fork the control logic.

## Hardware assumptions (verify before relying)
- Built-in IR LED = **GPIO9** (RMT TX, 38 kHz). **Board-specific:** G9 is in the ESP32 flash-pin
  range (6–11) and is only usable because M5 wired it on the PICO-D4 — keep flash mode **DIO**, don't
  reuse this pin assumption on other ESP32 boards. The LED is **active-low** (GPIO low = LED on, idle
  high = LED off), so the IR driver sets RMT `invert_out: true` and keeps logical marks high — don't
  "simplify" that away. **GPIO26 is sensor SDA in the current build**, so
  do not use it for an external IR booster unless the sensor is moved; choose another verified
  output-capable exposed pin or move the sensor back to GPIO32/GPIO33 first.
- Sensor I²C actual build wiring on the side header: **SDA=GPIO26, SCL=GPIO0**, SHT3x addr
  `0x44`/`0x45`, with sensor `VIN` powered from **3V3**. ESP32 GPIOs are NOT 5 V-tolerant — ensure
  I²C pull-ups reference 3.3 V; never connect a module that pulls SDA/SCL up to a 5 V VIN. GPIO0 is
  an ESP32 boot-strapping pin and the StickC-Plus mic clock pin: SCL must idle high during reset, and
  firmware must not enable/use the microphone while this wiring is installed. If boot or I²C is
  unreliable, move the sensor back to Grove **SDA=GPIO32, SCL=GPIO33** or another verified 3.3 V I²C
  pair.
- Buttons: **A=GPIO37**, **B=GPIO39** (input-only). LCD ST7789, PMU AXP192 — bring up manually, treat
  as **non-critical** (control must work headless).
- The M5StickC self-heats; the sensor must sit on a cable away from the body.

## Coding style
- Prefer pinned, explicit crate versions (the Xtensa toolchain moves — keep `Cargo.lock`, pin
  `espup`/ESP-IDF). Don't float `*` versions. **The `esp-idf-hal` RMT API differs across versions —
  keep the IR code aligned to the pinned `esp-idf-hal` and note that version near the RMT setup.**
- No `unwrap()`/`panic!` on the control path — a panic must not strand the fan. Use the fail-safe
  state machine and the task watchdog instead.
- Comment *why* for hardware quirks (timings, pin choices, NEC framing), not *what* for ordinary code.
- Keep fan actuation rate-limited; never emit IR command storms.
- **Don't persist every automatic speed change to NVS** (flash wear) — debounce writes; persist
  config/manual-mode and occasional snapshots only.
- LCD/dashboard work must stay non-critical: UiTask consumes snapshots via non-blocking/shared state,
  may drop frames, and must not block ControlTask, sensor reads, IR sends, or watchdog feeding.
- Non-secret compile-time UI defaults live in `firmware/build-config.toml` and must be validated by
  `firmware/build.rs`. It may configure display power mode (`always_on` vs `button_wake`) and wake
  timing, but must never contain Wi-Fi/MQTT/API secrets. If `button_wake` consumes a short Button A
  press while the LCD is asleep, long-press all-off must still reach control.

## Safety expectations
- Implement and preserve the **SAFE** state: on sensor fault hold last-good, then fall back to
  `safe_speed` after the grace window. **Default `safe_speed` to a fixed low speed (S1), not OFF**
  (don't leave a hot room un-cooled; OFF only if a discrete OFF code is verified). Feed the **Task
  Watchdog** only from the control task.
- On boot, restore **config + mode** from NVS but **don't send any IR until a fresh valid sensor
  reading computes a target** — never blindly re-assert a stored speed at boot.

## Test expectations
- Logic changes require **host unit tests** in `control-core` (`cargo test -p control-core`):
  comfort band→speed mapping, humidity bias, hysteresis (no boundary oscillation), min-dwell,
  override timeout, fault→SAFE. Hardware is not required to test the brain.
- Don't merge control-logic changes without a green `control-core` test run. Bench-verify IR changes
  against the real fan.

## Documenting hardware/model-specific findings
- Captured IR codes go in **`codes/aris.toml`** as **raw 32-bit frames** (don't assume the NEC
  complement layout), plus the actuator semantics (toggle vs discrete OFF, absolute speed,
  wake-from-off), the capture tool used, and the exact fan model/revision. One file per fan model
  (`codes/<model>.toml`).
- Record empirically-tuned values (hysteresis, dwell, EMA α, temp/RH offsets, IR range/angle,
  booster needed?) in `PLAN.md` §9/§13 or a `docs/measurements.md` — never leave them only in code.
- If you discover the fan deviates from the assumptions here (different protocol, relative vs absolute
  speed, extra buttons), update this file **and** `PLAN.md` in the same change.
