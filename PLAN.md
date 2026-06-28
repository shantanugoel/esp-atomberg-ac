# Temperature/Humidity-Controlled Atomberg Fan — Project Plan

Automatically control an **Atomberg Aris** ceiling fan's speed from **room temperature + relative
humidity**, using an **M5StickC Plus 1.1** and an **external I²C SHT3x sensor**.

**No Arduino framework.** Control is **non-invasive**: we *emulate the IR remote* — we do **not**
touch AC mains wiring or open the fan.

---

## 0. TL;DR — Decision Summary

| Question | Answer |
|---|---|
| **Control method** | **IR (NEC, 38 kHz)** — emulate the handheld remote. Built-in IR LED (GPIO9) is for **bench/near-field validation**; a ceiling fan's receiver is metres up, so production likely needs an **external driven IR LED** (§4/§5) unless a range test passes. |
| **Why IR (not Wi-Fi)** | User's Aris supports both; IR is simpler, fully local, and the chosen primary path. Wi-Fi is **optional telemetry only**. |
| **Language / framework** | **Rust on ESP-IDF (`std`)** — `esp-idf-hal` + `esp-idf-svc`. Honors the "Rust-first" preference *and* is practical because it rides the mature ESP-IDF C SDK for RMT(IR)/I²C/Wi-Fi. |
| **Fallback ladder** | Rust(std) → **PlatformIO `framework=espidf`** → **native ESP-IDF (C)**. Never Arduino. |
| **Sensor** | **SHT30 GY-SHT30-D** now chosen (SHT31 remains compatible). Actual wiring uses side-header I²C pins **GPIO26 SDA / GPIO0 SCL**, on a cable away from the device to avoid self-heating. Power from **3V3**. |
| **Connectivity** | Standalone by default. **If** Wi-Fi creds are provisioned → enable NTP + telemetry (MQTT/Home Assistant, optional on-device web chart). Network failure must **never** affect fan control. |
| **Safety-critical core** | Sensor→temp/RH filter→comfort-index hysteresis state machine→IR is a self-contained, host-unit-tested loop. Independent of, and unblocked by, networking. |

---

## 1. Atomberg Control Method Analysis

**Goal:** the safest, least-invasive method — emulate the remote rather than switch mains.

| Method | Used by Atomberg? | Notes |
|---|---|---|
| **IR (infrared)** | **Yes — primary for the standard BLDC remote.** Renesa, Efficio, **Aris** verified to use **NEC protocol @ 38 kHz**. | Discrete buttons: Power, Speed 1–5 (absolute), Boost/Turbo, Timer, Sleep. Seed from the public Atomberg BLDC IR table in `Mobasheera/Atomberg-BLDC-IR-Remote` (`README.md` "Verified NEC Commands" or `remote-configs/Atomberg_Fan.irplus`; initial reference: Glen Zac's Atomberg Gorilla/Efficio post), then verify against *your* unit. |
| **Wi-Fi / app** | **Yes — on "smart" models** (Aris is dual IR + Wi-Fi). | Official **Atomberg IoT Developer Portal** (`developer.atomberg-iot.com`) issues `api_key` + `refresh_token`; cloud control plus a **local LAN state push over UDP port 5625**. More moving parts, cloud dependency. |
| **BLE** | Not a documented primary control channel. | May appear only for provisioning on some smart models. Not relied upon. |
| **RF (433/2.4 GHz)** | **No evidence** Atomberg fans use RF remotes. | Some other-brand BLDC fans do; Atomberg's standard remote is IR. |

**Conclusion:** For the Aris, **IR is the right primary channel** (local, simple, no cloud). Wi-Fi is
the *only* realistic alternative control path and is kept as a **documented fallback** (§14), not the
primary. There is no RF/BLE primary to design around.

> ⚠️ **Range/aim caveat (important):** A ceiling fan's IR receiver sits on the motor housing, several
> metres up. The M5StickC's **built-in IR LED is low-power and directional**. Expect to either (a)
> mount the StickC with clean line-of-sight to the fan, or (b) add an **external high-power IR LED +
> transistor driver** (see §5). Treat reliable IR reach as a project risk to validate early.

---

## 2. Implementation Option Comparison

All three run on the ESP32-PICO-D4 (Xtensa LX6) inside the M5StickC Plus 1.1. None of the
**non-Arduino** options gives a turnkey M5 board package, so the LCD (ST7789) and PMU (AXP192) need
manual bring-up in every case — but our **safety-critical path only needs RMT(IR) + I²C(sensor) +
GPIO(buttons)**, which is fully supported everywhere.

| Criterion | **Rust — `std`/esp-idf-hal** *(chosen)* | Rust — `no_std`/esp-hal+Embassy | PlatformIO (`framework=espidf`) | Native ESP-IDF (C) |
|---|---|---|---|---|
| **M5StickC Plus 1.1** | Runs on ESP32; LCD/PMU via `mipidsi`/`axp192` crates (manual) | Same, more manual | Runs; M5's libs are Arduino-only so not reusable here | Runs; M5 ships some IDF samples |
| **SHT3x sensor** | `shtcx`/`sht3x` + embedded-hal — mature | same crates | Sensirion C driver — mature | Sensirion C driver — mature |
| **IR via RMT (NEC)** | `esp-idf-hal::rmt` w/ 38 kHz carrier — works | `esp-hal::rmt` — works | IDF RMT — works | **Official Espressif NEC RMT example** — most mature |
| **Wi-Fi (optional)** | `esp-idf-svc`: Wi-Fi, SNTP, MQTT, HTTP, OTA — mature | `esp-wifi` + `embassy-net` + `rust-mqtt` — improving, more effort | `esp_wifi`/`esp-mqtt` — mature | `esp_wifi`/`esp-mqtt` — most mature |
| **BLE/RF (future)** | BLE via `esp32-nimble` (not esp-idf-svc); RF needs extra HW | `trouble` BLE — emerging; RF extra HW | NimBLE — mature; RF extra HW | NimBLE — mature; RF extra HW |
| **Library maturity** | High (rides ESP-IDF) | Medium | Very high | Highest (Espressif-authored) |
| **Build/debug** | `espup`+`cargo`+`espflash`; `probe-rs`/GDB; `log` | same toolchain | VSCode-integrated, easy lib mgmt | `idf.py` + menuconfig + GDB |
| **Host unit tests** | **Excellent** — pure control core tested with `cargo test` on dev machine | Excellent | Possible (Unity) but awkward | Possible (Unity/CMock), heavier |
| **Maintainability** | **High** — type safety + testable core; pin crate versions (Xtensa toolchain moves) | High but most churn | Good; PIO layer can lag IDF | Very high; C footguns |
| **Complexity** | Medium | **Highest** | Low–Medium | Medium–High |

### Decision (per preference order: Rust > PlatformIO > ESP-IDF)
**Choose Rust, `std` flavor (`esp-idf-hal` + `esp-idf-svc`).** It satisfies the Rust-first
preference while remaining practical: Wi-Fi, RMT(IR), I²C, NVS, OTA, MQTT are all available and
mature *because* they wrap ESP-IDF. Crucially, Rust lets us isolate the control logic into a
**platform-independent `control-core` crate that is unit-tested on the host** — the biggest
correctness/maintainability win for a system that physically actuates a fan.

- **`no_std`/esp-hal+Embassy** is documented as a *variant* for a strictly-offline, minimal-footprint
  build, but is **not** chosen because optional Wi-Fi telemetry is materially more work there.
- **Fallbacks** if the Xtensa Rust toolchain proves too unstable for the user: **PlatformIO with
  `framework = espidf`** (friendlier build/lib management, still no Arduino), then **native ESP-IDF**
  (ground truth, Espressif-supported). The `control-core` logic and the NEC code table port
  unchanged.

---

## 3. Recommended Hardware List (available in India)

User already owns the M5StickC Plus 1.1, so that's a flash target, not a purchase.

| # | Item | Purpose | Approx ₹ | Where (India) |
|---|---|---|---|---|
| 1 | **M5StickC Plus 1.1** *(owned)* | MCU + built-in IR LED (G9) + LCD + buttons + buzzer | — | Robu, Robocraze, SilverlineEdge |
| 2 | **SHT30 GY-SHT30-D I²C module** *(owned; Robu unwelded board)*, or SHT31 equivalent — **must be 3.3 V-safe on SDA/SCL** (no 5 V-referenced pull-ups) | Room temp + humidity (about ±0.3 °C, ±2–3% RH class) | ₹150–₹700 | Robu, Robocraze, Quartz, Evelta |
| 3 | **DuPont/header wires** for the StickC side header *(GND, 3V3, G26, G0)*; Grove cable is optional only if reverting to GPIO32/GPIO33 | Connect sensor away from device | ₹40–₹120 | Robu, local |
| 4 | **External IR booster** *(expect to need this for ceiling reach)*: 5 mm 940 nm IR LED + NPN (2N2222/BC547, low-side) + **1 kΩ base** & ~33–100 Ω LED series resistor (or a logic-level MOSFET, e.g. 2N7002/AO3400, for higher LED current) | Stronger, aimable IR than the onboard LED | ₹30–₹80 | any local electronics shop / Robu |
| 5 | **IR receiver for capture/verify** *(bench only)*: TSOP1738 / VS1838B (38 kHz) | Capture & confirm the Aris NEC codes (StickC has **no** IR receiver) | ₹20–₹60 | Robu, Robocraze |
| 6 | Small enclosure / mount + USB-C 5 V supply (always-on) | Permanent install near the fan with line-of-sight | ₹100–₹400 | local / Amazon.in |

> SHT40 / M5Stack ENV-IV Hat is *not* reliably stocked in India — the chosen SHT30 board is the
> pragmatic equivalent for this project. DS18B20 waterproof probe (₹64–₹299) is a fine
> **temperature-only alternative** (1-Wire) if a rugged remote probe is preferred over I²C, but it
> cannot support humidity-aware comfort control by itself.

---

## 4. Wiring

```
M5StickC Plus 1.1                         Notes
─────────────────                         ─────
GPIO9  ── (internal IR LED)               Onboard IR TX via RMT — no wiring. NOTE: G9 is in the
                                          ESP32 flash-pin range (6–11); it works ONLY because M5
                                          wired it on the PICO-D4. Keep flash mode = DIO. Don't
                                          generalize to other ESP32 boards. GPIO26 is sensor SDA
                                          in the current build, so don't use it for IR now.
GPIO26 ── SDA ─┐                          Actual side-header wiring.
GPIO0  ── SCL ─┤  SHT30 GY-SHT30-D        GPIO0 is a boot-strapping pin and onboard mic CLK:
                                          SCL must idle high during reset; don't use the mic.
3V3 ───── VIN ─┤                          ESP32 GPIOs are NOT 5 V-tolerant. I²C addr 0x44/0x45.
GND ───── GND ─┘                          Pull-ups (4.7 kΩ) MUST go to 3.3 V, never 5 V. Reject any
                                          module whose SDA/SCL are pulled up to a 5 V VIN.
GPIO32 ── SDA ─┐                          Grove fallback only: black=GND, red=5V, yellow=G32,
GPIO33 ── SCL ─┘                          white=G33. Do not power the sensor from the red 5 V wire.
GPIO37 ── Button A (front)                Manual override / mode (input-only pin)
GPIO39 ── Button B (side)                 Cycle manual speed (input-only pin)

Optional external IR booster (low-side NPN; IR LED on the high side):
  5V ── 33–100Ω ── [IR LED] ── NPN collector ;  NPN emitter ── GND
  Do NOT use GPIO26 while it is sensor SDA. Use built-in GPIO9 first; if an external booster is
  required, either move the sensor back to GPIO32/GPIO33 or choose another verified output-capable
  exposed pin for the booster.
  (or drive the LED with a logic-level MOSFET for higher current)
```

> **Before relying on this wiring, check SDA/SCL idle levels with a meter** — both should be about
> 3.3 V, not 5 V. Because GPIO0 is a boot strap, SCL must not be held low while the StickC resets or
> it may enter flashing/download mode. If that happens, move SCL to GPIO33/Grove or another verified
> non-strapping I²C pin. Place the SHT30 on the cable a few cm from the StickC body — the AXP192/ESP32
> self-heat and will bias an on-body reading high (see §9 Calibration).

---

## 5. Firmware Architecture

Two crates in a Cargo workspace. The control logic is **hardware-free and host-testable**; only the
firmware crate touches ESP-IDF.

```
esp-atomberg-ac/
├─ Cargo.toml                 # workspace
├─ control-core/              # no_std-friendly, NO esp deps  → cargo test on host
│  ├─ src/lib.rs
│  ├─ src/model.rs            # Mode, FanSpeed, Config, Reading, Command, Telemetry
│  ├─ src/filter.rs           # EMA / median smoothing of temperature + relative humidity
│  ├─ src/control.rs          # comfort-index hysteresis + dwell + speed mapping state machine
│  └─ src/failsafe.rs         # sensor-loss / safe-state policy
├─ firmware/                  # bin crate, esp-idf-hal + esp-idf-svc (std)
│  ├─ src/main.rs             # task wiring, peripheral init, watchdog
│  ├─ src/ir.rs               # NEC encoder + RMT TX driver  (Aris code table)
│  ├─ src/sensor.rs           # SHT3x driver wrapper
│  ├─ src/ui.rs               # LCD dashboard + LED + buzzer
│  ├─ src/input.rs            # button debounce → events
│  ├─ src/config.rs           # NVS load/save (thresholds, offset, mode)
│  └─ src/net.rs              # OPTIONAL: Wi-Fi, SNTP, MQTT/HTTP telemetry
├─ firmware/build.rs          # validates build-time UI/pin options from firmware/build-config.toml
├─ firmware/build-config.toml # non-secret compile-time defaults (display power mode, UI timings)
├─ codes/aris.toml            # captured NEC codes for THIS Aris unit (documented, versioned)
├─ cfg.toml                   # Wi-Fi/MQTT secrets — **git-ignored**, never committed
└─ .gitignore                 # ignores cfg.toml, /target, *.bin
```

### Tasks (FreeRTOS threads via `std::thread`; set priority/stack with esp-idf-hal `ThreadSpawnConfiguration` before spawn — the Priority column is otherwise conceptual)
| Task | Priority | Period | Responsibility |
|---|---|---|---|
| **ControlTask** | high | configurable 1–20 s tick (default from `firmware/build-config.toml`) | read temp+RH sensor → `control::step()` → enqueue IR command → periodic re-assert; feeds the **watchdog** |
| **InputTask** | med | event | debounce buttons → Mode/Override/Speed events into control |
| **UiTask** | low | ~5 Hz | render LCD dashboard/sparkline from latest snapshots + status LED |
| **NetTask** *(opt)* | low | as needed | **only if Wi-Fi provisioned**: connect, SNTP, publish telemetry (MQTT/Home Assistant) + optional web chart. Failures logged, **never** block control |

### Cross-cutting
- **Open-loop IR** ⇒ track an *assumed* fan state; **periodically re-assert** (e.g., every 3–5 min)
  to self-heal missed frames or human remote use — **but only for idempotent absolute commands**
  (speed 1–5). **Never periodically re-assert a *toggle*** (see IR actuator semantics, §8):
  re-sending a power-toggle would flip the fan to the wrong state.
- **Config & state** persisted in **NVS** (comfort thresholds, humidity bias, hysteresis, dwell,
  temp/RH calibration offsets, mode).
  Compiled-in defaults; editable via button+LCD menu and, if networked, a web form. **Debounce NVS
  writes** — do *not* persist every automatic speed change (flash wear); persist config/manual-mode
  changes and occasional snapshots only.
- **Secrets** (`cfg.toml`/NVS provisioning) are git-ignored; never commit Wi-Fi/MQTT credentials.
- **Build-time config:** non-secret firmware defaults live in `firmware/build-config.toml` and are
  validated by `firmware/build.rs`. Use it for compile-time control tick, heartbeat LED, UI/pin
  defaults that should not consume NVS or require a settings menu. Do not put Wi-Fi/MQTT/API
  credentials in this file.
- **LCD/UI is informative, not safety-critical.** ControlTask publishes snapshots to UiTask through a
  bounded/non-blocking channel or shared latest-value slot. UiTask may drop frames and must never
  block sensor reads, IR sends, watchdog feeding, or fail-safe transitions.

### LCD Dashboard
Use the StickC Plus 1.1 ST7789 display as a compact live dashboard. Bring-up is manual
(`mipidsi`/`embedded-graphics` style), with PMU/backlight handled in firmware; no Arduino/M5 library.
The display is allowed to fail dark without affecting fan control.

Default screen content:
- **Top status strip:** mode (`AUTO`/`MANUAL`/`SAFE`), Wi-Fi/telemetry state if enabled, sensor age,
  and fault badge.
- **Main numbers:** temperature, relative humidity, computed `comfort_c`, target speed, and assumed
  fan speed.
- **Decision line:** short reason for the current target, such as `comfort 29.1 -> S3`, `dwell 42s`,
  `manual S2`, `safe hold`, or `reassert S3`.
- **Trend chart:** in-RAM sparkline for recent temp/RH/comfort changes and speed decisions. Start
  with 60 samples at 1 sample/minute (about 1 hour); keep it RAM-only and never write chart samples to
  NVS.
- **Actuator/sensor footer:** last IR command age, last successful sensor read age, and current I²C
  address (`0x44`/`0x45`).

The chart is downsampled from control snapshots, not read directly from hardware. Keep drawing
incremental or low-rate enough that display refresh cannot starve the control loop. Buttons remain
control inputs first; avoid adding UI navigation that interferes with manual override/all-off.

Display power is selected at build time:

```toml
# firmware/build-config.toml
[ui.display]
power_mode = "button_wake" # "always_on" or "button_wake"
wake_seconds = 30
wake_button = "button_a"
wake_consumes_short_press = true
```

- `always_on`: initialize the ST7789/backlight at boot and keep the dashboard visible while powered.
- `button_wake`: keep the backlight/display off by default. UiTask still maintains the latest values
  and RAM trend buffer, but only draws while awake. Pressing the configured wake button turns the
  display on for `wake_seconds`; each wake press extends the timer.
- If `wake_consumes_short_press = true` and the display is asleep, a short Button A press wakes the
  dashboard only and does not toggle Auto/Manual. Long-press all-off remains a safety/control action
  and must not be masked by display wake behavior.

---

## 6. Temperature + Humidity → Speed Logic + Hysteresis

Inputs are smoothed before any decision: temperature EMA α≈0.2, relative-humidity EMA α≈0.1,
sampled every ~1–5 s. The controller computes a simple, explicit **comfort temperature** and feeds
that into the same band-table state machine:

```
comfort_c = filtered_temp_c + humidity_bias_c(filtered_temp_c, filtered_rh_pct)
```

The fan does **not** dehumidify the room, so humidity should not independently command high speed
when the room is cool. Humidity only increases the effective temperature when the room is already
warm.

Default humidity bias (all NVS-configurable):

| Filtered RH | Bias added to temperature |
|---|---|
| ≤ 55% RH | +0.0 °C |
| 55–65% RH | +0.5 °C |
| 65–75% RH | +1.0 °C |
| 75–85% RH | +1.5 °C |
| > 85% RH | +2.0 °C |

Only apply the humidity bias when `filtered_temp_c >= 26.0`; below that, set `comfort_c` equal to
`filtered_temp_c`. Mapping is an explicit, testable **band table** (defaults; all NVS-configurable).
Aris exposes absolute speeds 1–5 + Boost.

| Comfort temp (°C) | Target speed |
|---|---|
| < 24.0 | **OFF** |
| 24.0 – 25.9 | 1 |
| 26.0 – 27.9 | 2 |
| 28.0 – 29.9 | 3 |
| 30.0 – 31.9 | 4 |
| ≥ 32.0 | 5 (Boost if `boost_enabled` and ≥ 34) |

> **OFF is a valid target only if a discrete OFF code is captured** (see IR actuator semantics, §8).
> If the Aris "power" button is a *toggle*, don't map a band to OFF — use the lowest speed (1) as the
> floor and reach OFF only via an explicit, state-tracked manual action.

**Anti-oscillation (three independent guards):**
1. **Hysteresis / deadband:** apply ±`H` (default 0.6 °C) around each boundary — only step *up* when
   comfort temp exceeds the upper edge + H, step *down* when below the lower edge − H.
2. **Minimum dwell:** no speed change within `min_dwell` (default 90 s) of the last change — protects
   the motor and avoids IR command storms.
3. **Smoothing:** separate temp/RH EMAs remove sensor jitter and transient drafts.

*Alternative model (documented, not default):* true heat-index / humidex / dew-point based control, or
proportional control with `speed = clamp(round((comfort_c − Tset)/step) + base)`. The simple bias +
band table is the default because it is transparent, robust in the 24–35 °C indoor range, and
trivially unit-testable.

---

## 7. Manual Override

- **Button B:** cycle manual speed `OFF→1→2→3→4→5→OFF`. Entering manual **pauses auto** and sends the
  IR command immediately.
- **Button A:** toggle **Auto ↔ Manual**; long-press = **all-off**.
- If display power mode is `button_wake` and the LCD is asleep, a short Button A press may be
  consumed by UiTask to wake the dashboard only, per `firmware/build-config.toml`. Long-press all-off
  is never consumed by display wake.
- **Auto-revert:** manual override expires after `override_timeout` (default 2 h) and returns to Auto
  — so a forgotten override doesn't defeat the thermostat.
- LCD always shows current **Mode** (AUTO/MANUAL/SAFE/OFF), target speed, live temp/RH, and computed
  comfort temp.
- Human use of the physical remote can desync assumed state; the periodic **re-assert** (§5)
  reconciles it in Auto.

---

## 8. Fail-Safe Behavior

| Condition | Response |
|---|---|
| **Sensor read error / bad CRC / NaN / out-of-range / stale temp or RH** (N consecutive, default 5) | Enter **SAFE**: hold last-good speed, flag on LCD + blink LED + buzzer chirp. |
| Persistent sensor loss > `safe_grace` (default 10 min) | Drop to `safe_speed` — **default a fixed low speed (S1)**, not OFF, so a hot room isn't left un-cooled. OFF allowed only if a discrete OFF code is verified. Configurable. |
| **Firmware hang** | **Task Watchdog** (fed only by ControlTask) reboots. |
| **Brown-out / power loss** | ESP32 brown-out detector. On restart, restore *config + mode* from NVS but **do not send any IR until a fresh valid sensor reading computes a target** (avoids re-asserting a stale/surprising speed at boot). |
| **Wi-Fi/MQTT failure** | Logged only. Control path is fully isolated — **fan control continues unaffected**. |
| **IR uncertainty** (open-loop) | Rate-limit; re-assert only idempotent absolute speeds; never spam frames; never auto-resend a toggle. |

**IR actuator semantics (decide at capture time — record in `codes/aris.toml`):**
- Is "power" a **discrete OFF/ON pair** or a single **toggle**? Toggles aren't idempotent — never
  periodically re-assert them, and gate them on trusted assumed state.
- Are speed buttons **absolute** (1–5), and do they **wake the fan from OFF**? The whole open-loop
  re-assert strategy depends on absolute, idempotent speed commands.
- Until verified, treat OFF as unavailable and keep S1 as the floor.

Fail-safe defaults err toward **benign comfort** (a running fan is not hazardous): prefer "hold last
good, then a fixed low speed" over OFF and over running indefinitely on stale data. All configurable.

---

## 9. Calibration

1. **Sensor offsets:** compare SHT30 against a reference thermometer/hygrometer in steady air; store
   `temp_offset_c` and optional `rh_offset_pct` in NVS. Re-check after final mounting (enclosure +
   airflow change the reading).
2. **Self-heating:** keep the sensor on its cable a few cm from the StickC; verify no upward drift
   after 30 min of continuous operation.
3. **IR codes:** don't rediscover from scratch. Seed `codes/aris.toml` from the public Atomberg BLDC
   IR table at
   `https://github.com/Mobasheera/Atomberg-BLDC-IR-Remote` (`README.md` "Verified NEC Commands" or
   `remote-configs/Atomberg_Fan.irplus`). It lists 32-bit NEC commands for Power, Speed 1–5, Boost,
   Timer, and Sleep, and credits Glen Zac's Atomberg Gorilla/Efficio IR-code post as the initial
   reference. Then bench-verify those raw frames on this exact Aris with a TSOP1738/VS1838B (the
   StickC has no IR RX), and capture locally only if a command differs. Record source URL, exact fan
   model/revision, and actuator-semantics answers (power toggle vs discrete OFF; absolute speed;
   wake-from-off). Treat the published Power command as a toggle until this unit proves otherwise.
   A TSOP *demodulates* the carrier, so it verifies mark/space timing **but not the carrier
   frequency** — use a scope/photodiode/logic analyzer to confirm ~38 kHz.
4. **IR reach:** measure effective range/angle from the install spot; decide onboard LED vs external
   booster (expect to need the booster for a ceiling fan).
5. **Sensor mode:** use SHT3x **single-shot** measurements with the **heater disabled** at a modest
   rate; use 100 kHz I²C if the cable is long/noisy.
6. **Tune** hysteresis `H`, `min_dwell`, temp/RH EMA α, humidity bias, and the band table to your
   room over a day.

---

## 10. Step-by-Step Build Plan (concise)

1. **Toolchain:** install `espup` → `espup install`; install/verify `ldproxy`, `espflash`, and
   `cargo-generate`; `source ~/export-esp.sh`. Serial helpers are repo-local Cargo aliases backed
   by `xtask`: use `cargo monitor-fw` or `cargo flash-monitor-fw` (`ESPFLASH_PORT` overrides the
   default `/dev/ttyUSB0`).
2. **Scaffold:** use `cargo generate esp-rs/esp-idf-template cargo` for the chosen Rust `std`/ESP-IDF
   firmware path (chip `esp32`; `esp-generate` is only for the `no_std`/esp-hal variant); add the
   `control-core` crate; set MCU in `.cargo/config.toml`; add `firmware/build.rs` +
   `firmware/build-config.toml`.
3. **Blink/log:** flash a hello-world (`espflash`) to confirm board + toolchain.
4. **Sensor:** bring up I²C on GPIO26/GPIO0 + SHT30; scan `0x44`/`0x45`; print temperature + RH;
   add separate EMA filters.
5. **IR codes:** seed from `Mobasheera/Atomberg-BLDC-IR-Remote`
   (`README.md` "Verified NEC Commands" or `remote-configs/Atomberg_Fan.irplus`) into
   `codes/aris.toml`, including the source URL and model notes; TSOP-verify on this Aris and capture
   locally only for mismatches or missing commands.
6. **IR TX:** implement NEC encoder on RMT (GPIO9, 38 kHz); verify each speed physically toggles the
   fan. Add external IR booster if reach is weak.
7. **Control core:** implement `control::step()` (temp/RH comfort bias + band table + hysteresis +
   dwell) and **write host unit tests** (`cargo test -p control-core`).
8. **Integrate:** wire ControlTask + InputTask + UiTask; NVS config; watchdog; fail-safe.
9. **LCD dashboard:** bring up ST7789 + backlight, render live temp/RH/comfort/speed/mode, decision
   reason, and in-RAM trend sparkline from non-blocking control snapshots.
10. **Override/UI:** buttons, LCD status, mode revert.
11. **Optional Wi-Fi:** if `cfg.toml` present → NetTask: Wi-Fi + SNTP + MQTT telemetry (and/or web
    chart). Confirm pulling the network does **not** disturb control.
12. **Calibrate** (§9) and **soak-test** (§12).
13. **Document** findings (codes, ranges, offsets) per AGENTS.md.

---

## 11. Pseudocode / Skeleton

### `control-core` (host-testable, no hardware)
```rust
pub enum FanSpeed { Off, S1, S2, S3, S4, S5, Boost }
pub enum Mode { Auto, Manual, Safe }

#[derive(Clone, Copy, Debug)]
pub struct Reading {
    pub temp_c: f32,
    pub rh_pct: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct HumidityBiasBand {
    pub rh_above_pct: f32,
    pub bias_c: f32,
}

pub struct Config {
    pub bands: [(f32, FanSpeed); N], // ascending comfort temp → speed
    pub humidity_bias: [HumidityBiasBand; M],
    pub humidity_bias_min_temp_c: f32, // default 26.0
    pub hysteresis_c: f32,           // default 0.6
    pub min_dwell_s: u32,            // default 90
    pub temp_ema_alpha: f32,         // default 0.2
    pub rh_ema_alpha: f32,           // default 0.1
    pub override_timeout_s: u32,     // default 7200
    pub safe_speed: FanSpeed,        // default S1 (NOT Off unless a discrete OFF is verified)
    pub temp_offset_c: f32,          // calibration
    pub rh_offset_pct: f32,          // calibration
}

pub struct Controller { mode: Mode, current: FanSpeed,
                        temp_ema: Option<f32>, rh_ema: Option<f32>,
                        last_change_s: u32, override_until_s: Option<u32> }

pub enum Input { Tick { now_s: u32, reading: Option<Reading> }, // None = sensor fault
                 SetManual(FanSpeed), ToggleMode, AllOff }

pub enum Command { None, SendIr(FanSpeed) }

impl Controller {
    /// Pure function of (state, input, config) → Command. Fully unit-tested.
    pub fn step(&mut self, in_: Input, cfg: &Config) -> Command {
        // 1. handle manual/override + timeout → revert to Auto
        // 2. validate/smooth temp + RH; track consecutive faults → Safe + safe_speed policy
        // 3. comfort_c = temp_ema + humidity_bias(temp_ema, rh_ema)
        // 4. desired = band_lookup(comfort_c) with hysteresis vs self.current
        // 5. enforce min_dwell; if changed → update state, return SendIr(desired)
        // 6. else periodic re-assert window → SendIr(current)
    }
}
```

### `firmware/ir.rs` (NEC over RMT, GPIO9)
```rust
// NEC @ 38 kHz: 9ms mark / 4.5ms space header; bit mark 560µs;
// '0' = 560µs space, '1' = 1690µs space; bytes sent LSB-first.
// IMPORTANT: store the *captured raw 32-bit frame* per button — do NOT assume the
// addr/~addr/cmd/~cmd complement layout (Atomberg may use extended NEC). Decode the
// structure only if your capture confirms it.
fn nec_frame(raw32: u32) -> Signal { /* build mark/space pulses from the raw bits */ }

// NOTE: exact esp-idf-hal RMT types are VERSION-SPECIFIC — pin the crate and verify:
//   older API ≈ TxRmtDriver + FixedLengthSignal<Pulse> + TransmitConfig::carrier(..)
//   newer API ≈ channel/Symbol + CarrierConfig/apply_carrier + send_and_wait
// The 38 kHz carrier is set in the channel/transmit CONFIG, not passed to send().
pub struct Ir { tx: /* TxRmtDriver or channel driver */ }   // pin gpio9, 38 kHz carrier
impl Ir {
    pub fn send(&mut self, s: FanSpeed) {
        if let Some(raw32) = ARIS_CODES.lookup(s) {   // from codes/aris.toml (verified)
            self.tx.start_blocking(&nec_frame(raw32)).ok();
        } // None ⇒ unsupported on this unit (e.g. no discrete OFF) ⇒ skip
    }
}
```

### `firmware/main.rs` (wiring)
```rust
fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    let p = Peripherals::take()?;
    let cfg = config::load_or_default();           // NVS
    let sensor = Sht3x::new(I2cDriver::new(p.i2c0, p.pins.gpio26, p.pins.gpio0, &cfg_i2c)?);
    let mut ir = Ir::new(p.rmt.channel0, p.pins.gpio9)?;
    let mut ctrl = Controller::new(&cfg);

    spawn(input_task); spawn(ui_task);
    // Bounded channel; NetTask (optional) owns ALL Wi-Fi/MQTT/HTTP. ControlTask must
    // NEVER call the network directly — it only enqueues and drops on backpressure.
    let (tele_tx, tele_rx) = bounded_channel(8);
    if cfg.wifi.is_some() { spawn(move || net_task(tele_rx)); }

    let mut wdt = TaskWatchdog::new(Duration::from_secs(30))?;
    loop {                                          // ControlTask (never blocks on network)
        let now = uptime_s();
        let reading = sensor.read().ok().map(|r| Reading {
            temp_c: r.temp_c + cfg.temp_offset_c,
            rh_pct: (r.rh_pct + cfg.rh_offset_pct).clamp(0.0, 100.0),
        });
        if let Command::SendIr(s) = ctrl.step(Input::Tick{now_s: now, reading}, &cfg) {
            ir.send(s);
        }
        let _ = tele_tx.try_send(Telemetry::snapshot(&ctrl, reading)); // non-blocking, may drop
        wdt.feed();
        sleep(Duration::from_secs(cfg.tick_s));
    }
}
```

---

## 12. Test Plan

- **Host unit tests (`cargo test -p control-core`):** comfort band mapping, humidity-bias table,
  no humidity boost below `humidity_bias_min_temp_c`, hysteresis (no oscillation at temp/RH
  boundaries), min-dwell enforcement, temp/RH EMA, override entry/expiry, sensor-fault → SAFE →
  safe_speed transitions, periodic re-assert timing. *These cover the safety-critical logic with zero
  hardware.*
- **IR bench tests:** capture with TSOP, replay each code, confirm the fan responds; **confirm the
  38 kHz carrier with a scope/logic analyzer** (a TSOP can't measure carrier frequency); measure
  range/angle (onboard vs booster); verify toggle-vs-absolute button behaviour.
- **Sensor tests:** vs reference thermometer/hygrometer; unplug sensor or corrupt either temp/RH
  sample → confirm SAFE path and recovery.
- **LCD/UI bench tests:** inject fake snapshots and verify temp/RH/comfort/speed/mode/fault rendering,
  trend chart updates, display task frame drops are harmless, and control continues if LCD init or
  drawing fails. Test both `always_on` and `button_wake`: wake timer expiry, timer extension on
  repeated press, short wake press consumption, and long-press all-off still reaching control.
- **Simulated temp/RH integration:** inject temperature and humidity ramps/steps (debug input) and
  watch the state machine step speeds with correct comfort bias, dwell, and hysteresis on a real
  timeline.
- **Fail-safe drills:** pull sensor, kill Wi-Fi mid-publish, force brown-out, reboot mid-operation —
  confirm control survives and restores from NVS.
- **Soak test:** 24–72 h continuous — watch for watchdog resets, memory growth, Wi-Fi reconnect
  storms, calibration drift.

---

## 13. Risks & Assumptions

**Assumptions** (verify each during bring-up — don't build far on unverified ones)
- Aris "power" is a discrete OFF/ON **or** is handled via state-tracked toggles, and speed buttons are
  **absolute** (1–5) and wake the fan from OFF. *If false, OFF is disabled and S1 is the floor (§8).*
- Aris uses **NEC IR**; the captured raw frames match this unit (no assumption about complement layout).
- The GY-SHT30-D board's SDA/SCL idle levels are verified at 3.3 V when powered from 3V3.
- GPIO0/SCL is verified to idle high during reset, and the onboard microphone is unused while GPIO0
  carries I²C.
- A 5 V USB supply powers the StickC permanently at the install location.
- The StickC/booster can achieve line-of-sight to the fan's IR receiver.

**Risks & mitigations**
| Risk | Mitigation |
|---|---|
| **5 V I²C damages the ESP32** (some SHT modules pull up SDA/SCL to VIN) | Power sensor from 3V3; pull-ups to 3.3 V only; reject 5 V-referenced modules (§4) |
| **GPIO0/SCL is held low at reset** | GPIO0 is a boot strap; verify SCL idles high. If boot/download mode issues appear, move SCL to GPIO33/Grove or another non-strapping I²C pin (§4) |
| **Power is a toggle ⇒ re-assert flips fan ON/OFF** | Capture semantics first; never auto-resend toggles; disable OFF until a discrete code is verified (§8) |
| Onboard IR too weak/narrow for ceiling reach | External driven IR LED (§4/§5); good aim/mounting. GPIO26 is unavailable while used as SDA, so move the sensor or use another verified output pin for the booster |
| Open-loop IR desync (human uses remote) | Periodic *absolute* re-assert; assumed-state tracking |
| **esp-idf-hal RMT API drifts between versions** | **Pin** `esp-idf-hal`; keep the IR snippet aligned to the pinned version |
| Xtensa Rust toolchain churn/breakage | **Pin** crate + `espup` versions; lockfile; fallback to PlatformIO/IDF (logic ports unchanged) |
| No M5 board crate (LCD/PMU manual) | Keep LCD optional/non-critical; use `mipidsi`/`axp192`; control path needs none of it |
| SHT30 self-heating / poor placement | Cable mount away from body; single-shot/heater-off; temp/RH calibration offsets (§9) |
| Humidity reading over-drives the fan in cool weather | Apply humidity bias only above `humidity_bias_min_temp_c`; unit-test this guard (§6/§12) |
| Sensor failure leaves fan mis-driven | SAFE state + grace timeout + watchdog (§8) |
| NVS flash wear from frequent writes | Debounce writes; don't persist every auto speed change (§5) |
| Secrets leakage | `cfg.toml` git-ignored; NVS provisioning; never commit credentials |

---

## 14. Alternatives if the Fan Uses Wi-Fi / RF / BLE Instead of IR

The Aris is **IR + Wi-Fi** (no RF/BLE primary). If IR proves unreliable, or for a future model:

- **Wi-Fi (the realistic Atomberg alternative):**
  - *Cloud:* register at `developer.atomberg-iot.com` for `api_key` + `refresh_token`; the StickC
    (`esp-idf-svc` HTTP client) calls the Atomberg IoT REST API to set speed/power. Two-way state.
    Downsides: cloud dependency, internet required, credentials to secure (git-ignored).
  - *Local LAN:* the smart fan emits **state over UDP** locally (the Home Assistant integration
    listens on **UDP 5625**), giving near-real-time feedback for closed-loop control. Local *command*
    control also appears possible, but the exact port/payload is **undocumented** — capture it with
    Wireshark or read the current Atomberg HA integration source before relying on it (don't hard-code
    an unverified port). Reuse the same `control-core`; only the actuator backend swaps from `SendIr`
    to a `SetSpeed` over HTTP/UDP.
- **RF (433/315 MHz)** — only if a future fan used it: add a CC1101 / RXB6+FS1000A module (SPI/UART),
  capture frames with an RTL-SDR or the CC1101, replay. Extra hardware; not needed for Aris.
- **BLE** — if a model exposed a BLE control characteristic: use ESP-IDF **NimBLE** via the
  `esp32-nimble` crate (or C bindings) to write it — note `esp-idf-svc` is *not* a high-level BLE API.
  Reverse-engineer with nRF Connect first. Speculative: no Atomberg BLE control channel is known.

The control core, calibration, and fail-safe design are **actuator-agnostic** — swapping IR for
Wi-Fi/RF/BLE changes only the `Command` backend.

---

## 15. Open Questions / Future Work
- Confirm Aris NEC address/command bytes against the physical remote during bring-up.
- Decide telemetry sink: MQTT→Home Assistant (charts in HA/Grafana) vs on-device web sparkline.
- Optional: schedule/quiet-hours (needs NTP), presence gating, alternate heat-index/humidex model.
