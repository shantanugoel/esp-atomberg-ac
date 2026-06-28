use std::{fs, path::Path};

fn main() {
    embuild::espidf::sysenv::output();

    let path = Path::new("build-config.toml");
    println!("cargo:rerun-if-changed={}", path.display());

    let content = fs::read_to_string(path).expect("failed to read firmware/build-config.toml");
    let value = content
        .parse::<toml::Value>()
        .expect("failed to parse firmware/build-config.toml as TOML");

    reject_secret_like_keys("", &value);

    let display = value
        .get("ui")
        .and_then(|ui| ui.get("display"))
        .and_then(toml::Value::as_table)
        .expect("firmware/build-config.toml must contain [ui.display]");

    let power_mode = get_str(display, "power_mode");
    match power_mode {
        "always_on" | "button_wake" => {}
        other => {
            panic!("ui.display.power_mode must be \"always_on\" or \"button_wake\", got {other:?}")
        }
    }

    let wake_seconds = get_i64(display, "wake_seconds");
    if !(1..=3600).contains(&wake_seconds) {
        panic!("ui.display.wake_seconds must be between 1 and 3600 seconds");
    }

    let wake_button = get_str(display, "wake_button");
    match wake_button {
        "button_a" | "button_b" => {}
        other => {
            panic!("ui.display.wake_button must be \"button_a\" or \"button_b\", got {other:?}")
        }
    }

    let wake_consumes_short_press = get_bool(display, "wake_consumes_short_press");

    println!("cargo:rustc-env=ATOMBERG_UI_POWER_MODE={power_mode}");
    println!("cargo:rustc-env=ATOMBERG_UI_WAKE_SECONDS={wake_seconds}");
    println!("cargo:rustc-env=ATOMBERG_UI_WAKE_BUTTON={wake_button}");
    println!("cargo:rustc-env=ATOMBERG_UI_WAKE_CONSUMES_SHORT_PRESS={wake_consumes_short_press}");
}

fn get_str<'a>(table: &'a toml::value::Table, key: &str) -> &'a str {
    table
        .get(key)
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("ui.display.{key} must be a string"))
}

fn get_i64(table: &toml::value::Table, key: &str) -> i64 {
    table
        .get(key)
        .and_then(toml::Value::as_integer)
        .unwrap_or_else(|| panic!("ui.display.{key} must be an integer"))
}

fn get_bool(table: &toml::value::Table, key: &str) -> bool {
    table
        .get(key)
        .and_then(toml::Value::as_bool)
        .unwrap_or_else(|| panic!("ui.display.{key} must be a boolean"))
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
