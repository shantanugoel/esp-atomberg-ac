use std::env;
use std::ffi::OsString;
use std::process::{Command, ExitCode};

const FW_TARGET: &str = "xtensa-esp32-espidf";
const FW_PACKAGE: &str = "firmware";
const FW_ELF: &str = "target/xtensa-esp32-espidf/debug/esp-atomberg-ac";
const DEFAULT_PORT: &str = "/dev/ttyUSB0";
const DEFAULT_FLASH_BAUD: &str = "1500000";
const DEFAULT_MONITOR_BAUD: &str = "115200";

fn main() -> ExitCode {
    let mut args = env::args_os();
    let _program = args.next();
    let Some(task) = args.next().and_then(|s| s.into_string().ok()) else {
        usage();
        return ExitCode::FAILURE;
    };

    let extra_args = forwarded_args(args.collect());
    let result = match task.as_str() {
        "monitor-fw" => monitor(extra_args),
        "flash-monitor-fw" => run(
            "cargo",
            [
                OsString::from("build"),
                OsString::from("-p"),
                OsString::from(FW_PACKAGE),
                OsString::from("--target"),
                OsString::from(FW_TARGET),
            ],
        )
        .and_then(|_| flash_monitor(extra_args)),
        _ => {
            usage();
            Err(format!("unknown xtask command: {task}"))
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

fn monitor(extra_args: Vec<OsString>) -> Result<(), String> {
    let port = env_or("ESPFLASH_PORT", DEFAULT_PORT);
    let monitor_baud = env_or("MONITOR_BAUD", DEFAULT_MONITOR_BAUD);
    let mut args = vec![
        OsString::from("monitor"),
        OsString::from("--port"),
        port,
        OsString::from("--monitor-baud"),
        monitor_baud,
        OsString::from("--elf"),
        OsString::from(FW_ELF),
    ];
    args.extend(extra_args);
    run("espflash", args)
}

fn flash_monitor(extra_args: Vec<OsString>) -> Result<(), String> {
    let port = env_or("ESPFLASH_PORT", DEFAULT_PORT);
    let flash_baud = env_or("ESPFLASH_BAUD", DEFAULT_FLASH_BAUD);
    let monitor_baud = env_or("MONITOR_BAUD", DEFAULT_MONITOR_BAUD);
    let mut args = vec![
        OsString::from("flash"),
        OsString::from("--port"),
        port,
        OsString::from("--baud"),
        flash_baud,
        OsString::from("--monitor-baud"),
        monitor_baud,
        OsString::from("--monitor"),
        OsString::from(FW_ELF),
    ];
    args.extend(extra_args);
    run("espflash", args)
}

fn run(program: &str, args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let args: Vec<OsString> = args.into_iter().collect();
    let status = Command::new(program)
        .args(&args)
        .status()
        .map_err(|e| format!("failed to run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

fn env_or(key: &str, default: &str) -> OsString {
    env::var_os(key).unwrap_or_else(|| OsString::from(default))
}

fn forwarded_args(mut args: Vec<OsString>) -> Vec<OsString> {
    if args.first().is_some_and(|arg| arg == "--") {
        args.remove(0);
    }
    args
}

fn usage() {
    eprintln!("usage: cargo monitor-fw | cargo flash-monitor-fw");
}
