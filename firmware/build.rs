use std::fmt::Write as _;
use std::{env, fs, path::Path};

fn main() {
    embuild::espidf::sysenv::output();
    validate_build_config();
    generate_ir_codes();
}

fn validate_build_config() {
    let path = Path::new("build-config.toml");
    println!("cargo:rerun-if-changed={}", path.display());

    let content = fs::read_to_string(path).expect("failed to read firmware/build-config.toml");
    let value = content
        .parse::<toml::Value>()
        .expect("failed to parse firmware/build-config.toml as TOML");

    reject_secret_like_keys("", &value);

    let control = value
        .get("control")
        .and_then(toml::Value::as_table)
        .expect("firmware/build-config.toml must contain [control]");
    let tick_seconds = get_i64(control, "control", "tick_seconds");
    if !(1..=20).contains(&tick_seconds) {
        panic!("control.tick_seconds must be between 1 and 20 seconds");
    }

    let heartbeat = value
        .get("hardware")
        .and_then(|hardware| hardware.get("heartbeat"))
        .and_then(toml::Value::as_table)
        .expect("firmware/build-config.toml must contain [hardware.heartbeat]");
    let heartbeat_blink_seconds = get_i64(heartbeat, "hardware.heartbeat", "blink_seconds");
    if !(0..=3600).contains(&heartbeat_blink_seconds) {
        panic!("hardware.heartbeat.blink_seconds must be between 0 and 3600 seconds");
    }

    let display = value
        .get("ui")
        .and_then(|ui| ui.get("display"))
        .and_then(toml::Value::as_table)
        .expect("firmware/build-config.toml must contain [ui.display]");

    let power_mode = get_str(display, "ui.display", "power_mode");
    match power_mode {
        "always_on" | "button_wake" => {}
        other => {
            panic!("ui.display.power_mode must be \"always_on\" or \"button_wake\", got {other:?}")
        }
    }

    let wake_seconds = get_i64(display, "ui.display", "wake_seconds");
    if !(1..=3600).contains(&wake_seconds) {
        panic!("ui.display.wake_seconds must be between 1 and 3600 seconds");
    }

    let wake_button = get_str(display, "ui.display", "wake_button");
    match wake_button {
        // Only Button A drives display wake today (PLAN §7). Forbid button_b so
        // the config can't silently claim an unimplemented behaviour.
        "button_a" => {}
        other => {
            panic!("ui.display.wake_button must be \"button_a\" (button_b not yet wired), got {other:?}")
        }
    }

    let wake_consumes_short_press = get_bool(display, "ui.display", "wake_consumes_short_press");

    println!("cargo:rustc-env=ATOMBERG_CONTROL_TICK_SECONDS={tick_seconds}");
    println!("cargo:rustc-env=ATOMBERG_HEARTBEAT_BLINK_SECONDS={heartbeat_blink_seconds}");
    println!("cargo:rustc-env=ATOMBERG_UI_POWER_MODE={power_mode}");
    println!("cargo:rustc-env=ATOMBERG_UI_WAKE_SECONDS={wake_seconds}");
    println!("cargo:rustc-env=ATOMBERG_UI_WAKE_BUTTON={wake_button}");
    println!("cargo:rustc-env=ATOMBERG_UI_WAKE_CONSUMES_SHORT_PRESS={wake_consumes_short_press}");
}

fn get_str<'a>(table: &'a toml::value::Table, path: &str, key: &str) -> &'a str {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("{path}.{key} must be a string"))
}

fn get_i64(table: &toml::value::Table, path: &str, key: &str) -> i64 {
    table
        .get(key)
        .and_then(toml::Value::as_integer)
        .unwrap_or_else(|| panic!("{path}.{key} must be an integer"))
}

fn get_bool(table: &toml::value::Table, path: &str, key: &str) -> bool {
    table
        .get(key)
        .and_then(toml::Value::as_bool)
        .unwrap_or_else(|| panic!("{path}.{key} must be a boolean"))
}

fn reject_secret_like_keys(prefix: &str, value: &toml::Value) {
    if let Some(table) = value.as_table() {
        for (key, child) in table {
            let full_key = if prefix.is_empty() {
                key.to_owned()
            } else {
                format!("{prefix}.{key}")
            };
            let lower = key.to_ascii_lowercase();
            let looks_secret = [
                "api_key",
                "credential",
                "mqtt",
                "password",
                "refresh_token",
                "secret",
                "ssid",
                "token",
                "wifi",
            ]
            .iter()
            .any(|needle| lower.contains(needle));

            if looks_secret {
                panic!(
                    "firmware/build-config.toml must not contain secret/provisioning key {full_key:?}"
                );
            }

            reject_secret_like_keys(&full_key, child);
        }
    }
}

/// Parse `codes/aris.toml` and emit `$OUT_DIR/aris_codes.rs` so the firmware has
/// a single source of truth for the captured NEC timing + raw frames. Build-time
/// panics here are fine (they fail the build, not the control path).
fn generate_ir_codes() {
    let path = Path::new("../codes/aris.toml");
    println!("cargo:rerun-if-changed={}", path.display());

    let content = fs::read_to_string(path).expect("failed to read codes/aris.toml");
    let value = content
        .parse::<toml::Value>()
        .expect("failed to parse codes/aris.toml as TOML");

    let protocol = value
        .get("protocol")
        .and_then(toml::Value::as_table)
        .expect("codes/aris.toml must contain [protocol]");
    let semantics = value
        .get("semantics")
        .and_then(toml::Value::as_table)
        .expect("codes/aris.toml must contain [semantics]");
    let frames = value
        .get("frames")
        .and_then(toml::Value::as_table)
        .expect("codes/aris.toml must contain [frames]");

    let carrier_hz = code_u32(protocol, "carrier_hz");
    if carrier_hz == 0 {
        panic!("codes/aris.toml protocol.carrier_hz must be > 0");
    }
    // Guard the assumptions this firmware's encoder hardcodes, so a mismatched
    // codes file fails the build instead of silently transmitting garbage.
    code_expect_str(protocol, "name", "NEC");
    code_expect_str(protocol, "bit_order", "lsb_first");
    if code_range(protocol, "data_bits", 1, 64) != 32 {
        panic!("codes/aris.toml protocol.data_bits must be 32 (encoder is 32-bit NEC)");
    }
    let duty_percent = code_range(protocol, "carrier_duty_percent", 1, 99) as f32;

    // PulseTicks is a u16 and, at our 1 MHz RMT resolution, 1 tick = 1 µs, so
    // every timing must fit in 1..=32767 µs.
    let header_mark = code_ticks(protocol, "header_mark_us");
    let header_space = code_ticks(protocol, "header_space_us");
    let bit_mark = code_ticks(protocol, "bit_mark_us");
    let zero_space = code_ticks(protocol, "zero_space_us");
    let one_space = code_ticks(protocol, "one_space_us");
    let trailer_mark = code_ticks(protocol, "trailer_mark_us");

    let discrete_off = semantics
        .get("discrete_off")
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);

    let mut out = String::new();
    writeln!(
        out,
        "// @generated by build.rs from codes/aris.toml — do not edit."
    )
    .unwrap();
    writeln!(out, "pub const CARRIER_HZ: u32 = {carrier_hz};").unwrap();
    writeln!(
        out,
        "pub const CARRIER_DUTY_PERCENT: f32 = {duty_percent:?};"
    )
    .unwrap();
    writeln!(out, "pub const HEADER_MARK_US: u16 = {header_mark};").unwrap();
    writeln!(out, "pub const HEADER_SPACE_US: u16 = {header_space};").unwrap();
    writeln!(out, "pub const BIT_MARK_US: u16 = {bit_mark};").unwrap();
    writeln!(out, "pub const ZERO_SPACE_US: u16 = {zero_space};").unwrap();
    writeln!(out, "pub const ONE_SPACE_US: u16 = {one_space};").unwrap();
    writeln!(out, "pub const TRAILER_MARK_US: u16 = {trailer_mark};").unwrap();
    writeln!(out, "pub const HAS_DISCRETE_OFF: bool = {discrete_off};").unwrap();

    // Power is a toggle (never auto re-assert). Speeds 1-5 + Boost are absolute.
    emit_frame(&mut out, frames, "FRAME_POWER", "power");
    emit_frame(&mut out, frames, "FRAME_SPEED1", "speed1");
    emit_frame(&mut out, frames, "FRAME_SPEED2", "speed2");
    emit_frame(&mut out, frames, "FRAME_SPEED3", "speed3");
    emit_frame(&mut out, frames, "FRAME_SPEED4", "speed4");
    emit_frame(&mut out, frames, "FRAME_SPEED5", "speed5");
    emit_frame(&mut out, frames, "FRAME_BOOST", "boost");
    // Only emit an OFF frame if a discrete OFF code is actually recorded.
    if discrete_off {
        emit_frame(&mut out, frames, "FRAME_OFF", "off");
    }

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR not set by cargo");
    fs::write(Path::new(&out_dir).join("aris_codes.rs"), out)
        .expect("failed to write generated aris_codes.rs");
}

fn emit_frame(out: &mut String, frames: &toml::value::Table, const_name: &str, key: &str) {
    let raw = frame_u32(frames, key);
    writeln!(out, "pub const {const_name}: u32 = {raw:#010x};").unwrap();
}

fn code_expect_str(table: &toml::value::Table, key: &str, expected: &str) {
    let got = table
        .get(key)
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("codes/aris.toml protocol.{key} must be a string"));
    if got != expected {
        panic!("codes/aris.toml protocol.{key} must be {expected:?} for this encoder, got {got:?}");
    }
}

fn code_u32(table: &toml::value::Table, key: &str) -> u32 {
    let v = table
        .get(key)
        .and_then(toml::Value::as_integer)
        .unwrap_or_else(|| panic!("codes/aris.toml protocol.{key} must be an integer"));
    u32::try_from(v).unwrap_or_else(|_| panic!("codes/aris.toml protocol.{key} out of u32 range"))
}

fn code_range(table: &toml::value::Table, key: &str, lo: i64, hi: i64) -> i64 {
    let v = table
        .get(key)
        .and_then(toml::Value::as_integer)
        .unwrap_or_else(|| panic!("codes/aris.toml protocol.{key} must be an integer"));
    if !(lo..=hi).contains(&v) {
        panic!("codes/aris.toml protocol.{key}={v} must be in {lo}..={hi}");
    }
    v
}

fn code_ticks(table: &toml::value::Table, key: &str) -> u16 {
    // 1..=32767 µs so it fits PulseTicks at the 1 MHz RMT resolution.
    code_range(table, key, 1, 32767) as u16
}

fn frame_u32(frames: &toml::value::Table, key: &str) -> u32 {
    let v = frames
        .get(key)
        .and_then(toml::Value::as_integer)
        .unwrap_or_else(|| panic!("codes/aris.toml frames.{key} is missing or not an integer"));
    let raw = u32::try_from(v)
        .unwrap_or_else(|_| panic!("codes/aris.toml frames.{key} out of u32 range"));
    if raw == 0 {
        panic!("codes/aris.toml frames.{key} must be a non-zero NEC frame");
    }
    raw
}
