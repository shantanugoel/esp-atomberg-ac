use esp_idf_hal::{delay::FreeRtos, gpio::PinDriver, peripherals::Peripherals};
use esp_idf_svc::{log::EspLogger, sys};
use log::info;

const UI_POWER_MODE: &str = env!("ATOMBERG_UI_POWER_MODE");
const UI_WAKE_SECONDS: &str = env!("ATOMBERG_UI_WAKE_SECONDS");
const UI_WAKE_BUTTON: &str = env!("ATOMBERG_UI_WAKE_BUTTON");
const UI_WAKE_CONSUMES_SHORT_PRESS: &str = env!("ATOMBERG_UI_WAKE_CONSUMES_SHORT_PRESS");

fn main() -> anyhow::Result<()> {
    sys::link_patches();
    EspLogger::initialize_default();

    info!("esp-atomberg-ac firmware {}", env!("CARGO_PKG_VERSION"));
    info!("target board: M5StickC Plus 1.1 / ESP32-PICO-D4");
    info!(
        "ui defaults: power_mode={UI_POWER_MODE}, wake_seconds={UI_WAKE_SECONDS}, wake_button={UI_WAKE_BUTTON}, wake_consumes_short_press={UI_WAKE_CONSUMES_SHORT_PRESS}"
    );

    let peripherals = Peripherals::take()?;

    // M5StickC Plus red LED is active-low on GPIO10. This is board-specific
    // flash-pin-range wiring, so sdkconfig.defaults keeps flash mode at DIO.
    let mut led = PinDriver::output(peripherals.pins.gpio10)?;
    led.set_high()?;

    let mut tick = 0_u32;
    loop {
        tick = tick.wrapping_add(1);
        info!("hello from Rust/ESP-IDF; blink={tick}");

        led.set_low()?;
        FreeRtos::delay_ms(200);
        led.set_high()?;
        FreeRtos::delay_ms(800);
    }
}
