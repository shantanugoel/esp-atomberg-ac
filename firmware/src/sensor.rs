//! SHT3x (SHT30/31) temperature + relative-humidity driver over ESP-IDF I²C.
//!
//! Hardware wrapper only — no decision logic lives here (that belongs in
//! `control-core`). The driver:
//!   * uses **single-shot** measurements with **clock stretching disabled** and
//!     the on-chip **heater off** (PLAN §9): clock stretching would hold SCL —
//!     undesirable on GPIO0, an ESP32 boot-strapping pin — so we issue the
//!     measure command, wait the datasheet conversion time, then read.
//!   * **CRC-8 checks** every 16-bit word (poly 0x31, init 0xFF) so a corrupt
//!     read surfaces as an error and feeds the fault → SAFE path rather than a
//!     bogus temperature.
//!
//! Wiring (current build, PLAN §4): SDA=GPIO26, SCL=GPIO0, VIN=3V3, addr
//! `0x44`/`0x45`. ESP32 GPIOs are not 5 V tolerant — pull-ups must reference 3.3 V.

use core::fmt;

use control_core::Reading;
use esp_idf_hal::delay::{Ets, FreeRtos, TickType};
use esp_idf_hal::i2c::I2cDriver;
use esp_idf_hal::sys::EspError;

/// Primary I²C address (ADDR pin low). Secondary (`0x45`) is ADDR pin high.
pub const ADDR_PRIMARY: u8 = 0x44;
/// Secondary I²C address (ADDR pin high).
pub const ADDR_SECONDARY: u8 = 0x45;

/// Bounded per-transfer I²C timeout. A yanked sensor cable must return an error,
/// never hang ControlTask (which feeds the watchdog), so we never block forever.
const I2C_TIMEOUT_MS: u64 = 100;

// SHT3x command words (MSB, LSB), all big-endian on the wire.
const CMD_SOFT_RESET: [u8; 2] = [0x30, 0xA2];
const CMD_HEATER_DISABLE: [u8; 2] = [0x30, 0x66];
// Single shot, clock stretching disabled, high repeatability.
const CMD_MEASURE_HIGH: [u8; 2] = [0x24, 0x00];
// Hardware-timing waits use the busy-wait `Ets` delay, not `FreeRtos`: a
// tick-quantized vTaskDelay at the default 100 Hz tick can wake after only
// ~10 ms regardless of the requested ms, which is shorter than the SHT3x
// conversion time and would read stale/NACKing data. These are one-shot waits
// per control tick, so a short CPU busy-wait is acceptable.
const SOFT_RESET_DELAY_US: u32 = 2_000; // datasheet soft-reset settle ≤1.5 ms; round up.
const MEASURE_DELAY_US: u32 = 18_000; // high-repeatability conversion ≤15.5 ms; margin added.
                                      // Address probes attempted before declaring the sensor missing.
const PROBE_ATTEMPTS: u32 = 3;

/// Errors a sensor transaction can produce.
#[derive(Debug)]
pub enum SensorError {
    /// Underlying I²C bus error (NACK, timeout, arbitration loss, …).
    Bus(EspError),
    /// CRC-8 mismatch on the named 16-bit word ("temperature" or "humidity").
    Crc(&'static str),
    /// No SHT3x ACKed at either address after all probe attempts.
    NotDetected,
}

impl fmt::Display for SensorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SensorError::Bus(e) => write!(f, "SHT3x I²C error: {e}"),
            SensorError::Crc(word) => write!(f, "SHT3x CRC mismatch on {word} word"),
            SensorError::NotDetected => write!(f, "no SHT3x found at 0x44 or 0x45"),
        }
    }
}

impl std::error::Error for SensorError {}

impl From<EspError> for SensorError {
    fn from(e: EspError) -> Self {
        SensorError::Bus(e)
    }
}

/// An SHT3x bound to a concrete I²C address on a shared bus driver.
pub struct Sht3x<'d> {
    i2c: I2cDriver<'d>,
    addr: u8,
}

impl<'d> Sht3x<'d> {
    /// Probe `0x44` then `0x45` and bind to whichever ACKs, then put the sensor
    /// in a known state (soft reset + heater off). Retries a few times so a
    /// transient power-up NACK does not look like a missing sensor. Returns the
    /// last bus error if neither address responds.
    pub fn detect(mut i2c: I2cDriver<'d>) -> Result<Self, SensorError> {
        let mut last_err = None;
        for attempt in 0..PROBE_ATTEMPTS {
            for addr in [ADDR_PRIMARY, ADDR_SECONDARY] {
                match i2c.write(addr, &[], timeout()) {
                    Ok(()) => {
                        let mut sensor = Sht3x { i2c, addr };
                        sensor.init()?;
                        return Ok(sensor);
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if attempt + 1 < PROBE_ATTEMPTS {
                FreeRtos::delay_ms(20);
            }
        }
        Err(last_err.map_or(SensorError::NotDetected, SensorError::Bus))
    }

    /// The bound I²C address (`0x44` or `0x45`), useful for the UI footer.
    #[must_use]
    pub fn address(&self) -> u8 {
        self.addr
    }

    fn init(&mut self) -> Result<(), SensorError> {
        self.i2c.write(self.addr, &CMD_SOFT_RESET, timeout())?;
        // Busy-wait the soft-reset settle (see delay-const comment for why Ets).
        Ets::delay_us(SOFT_RESET_DELAY_US);
        // Heater is off after reset; assert it explicitly so a previously-set
        // heater bit can never bias the temperature reading.
        self.i2c.write(self.addr, &CMD_HEATER_DISABLE, timeout())?;
        Ok(())
    }

    /// Trigger a single-shot measurement and return a CRC-validated reading.
    pub fn read(&mut self) -> Result<Reading, SensorError> {
        self.i2c.write(self.addr, &CMD_MEASURE_HIGH, timeout())?;
        // Busy-wait the conversion time; a tick-quantized yield can wake early.
        Ets::delay_us(MEASURE_DELAY_US);

        let mut buf = [0u8; 6];
        self.i2c.read(self.addr, &mut buf, timeout())?;

        if crc8(&buf[0..2]) != buf[2] {
            return Err(SensorError::Crc("temperature"));
        }
        if crc8(&buf[3..5]) != buf[5] {
            return Err(SensorError::Crc("humidity"));
        }

        let raw_t = u16::from_be_bytes([buf[0], buf[1]]);
        let raw_h = u16::from_be_bytes([buf[3], buf[4]]);

        // Datasheet linearisation (16-bit full scale = 65535).
        let temp_c = -45.0 + 175.0 * f32::from(raw_t) / 65535.0;
        let rh_pct = (100.0 * f32::from(raw_h) / 65535.0).clamp(0.0, 100.0);

        Ok(Reading { temp_c, rh_pct })
    }
}

fn timeout() -> esp_idf_hal::sys::TickType_t {
    TickType::new_millis(I2C_TIMEOUT_MS).ticks()
}

/// SHT3x CRC-8: polynomial 0x31, init 0xFF, no reflection, no final XOR.
/// Verified against the datasheet vector `0xBEEF -> 0x92`. (Lives here, not in
/// `control-core`, because it is sensor-protocol detail, not control logic, and
/// the firmware crate cannot run host tests under esp-idf-sys.)
fn crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0xFF;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x31
            } else {
                crc << 1
            };
        }
    }
    crc
}
