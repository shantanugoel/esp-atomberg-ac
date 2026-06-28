//! AXP192 PMU (M5StickC Plus) — just enough to power the LCD/backlight and
//! read battery status.
//!
//! On the internal I²C bus (SDA=GPIO21, SCL=GPIO22, addr 0x34). The register
//! sequence is taken verbatim from the official `m5stack/M5StickC-Plus`
//! `AXP192.cpp::begin()` so we don't guess PMU values. LDO2 powers the TFT
//! backlight, LDO3 the TFT logic. This is non-critical: any failure leaves the
//! display dark without affecting fan control.

use esp_idf_hal::delay::TickType;
use esp_idf_hal::i2c::I2cDriver;
use esp_idf_hal::sys::{EspError, TickType_t};

const ADDR: u8 = 0x34;
const TIMEOUT_MS: u64 = 100;
// Power output control register; bit 2 = LDO2 (TFT backlight enable).
const REG_POWER_CTL: u8 = 0x12;
const LDO2_BIT: u8 = 0x04;
// LDO2/LDO3 voltage register (high nibble LDO2 = backlight brightness).
const REG_LDO23_VOLT: u8 = 0x28;
// Battery voltage ADC result: 12-bit, 1.1 mV/LSB.
const REG_BAT_VOLT_H: u8 = 0x78;

/// AXP192 bound to the internal I²C bus.
pub struct Axp192<'d> {
    i2c: I2cDriver<'d>,
}

impl<'d> Axp192<'d> {
    /// Run the M5StickC Plus power-on sequence (enables LDO2/LDO3 for the TFT).
    pub fn new(i2c: I2cDriver<'d>) -> Result<Self, EspError> {
        let mut axp = Self { i2c };
        if let Err(e) = axp.init() {
            // Don't leave a half-initialised PMU driving the backlight.
            let _ = axp.backlight(false);
            return Err(e);
        }
        Ok(axp)
    }

    fn init(&mut self) -> Result<(), EspError> {
        // Verbatim from M5StickC-Plus AXP192::begin().
        self.write(REG_LDO23_VOLT, 0xCC)?; // LDO2 (TFT backlight) & LDO3 (TFT) = 3.0 V
        self.write(0x82, 0xFF)?; // ADC all enable
        self.write(0x33, 0xC0)?; // battery charge 4.2 V, 100 mA
        let pwr = self.read(REG_POWER_CTL)?;
        self.write(REG_POWER_CTL, pwr | 0x4D)?; // enable EXTEN, LDO2, LDO3, DCDC1
        self.write(0x36, 0x0C)?; // 128 ms power-on, 4 s power-off
        self.write(0x91, 0xF0)?; // RTC LDO 3.3 V
        self.write(0x90, 0x02)?; // GPIO0 -> LDO mode
        self.write(0x30, 0x80)?; // disable VBUS hold current limit
        self.write(0x39, 0xFC)?; // temperature protection
        self.write(0x35, 0xA2)?; // enable RTC battery charge
        self.write(0x32, 0x46)?; // enable battery detection
        Ok(())
    }

    /// Enable/disable the TFT backlight (LDO2) without touching TFT logic (LDO3).
    /// Used by `button_wake` to sleep the display.
    pub fn backlight(&mut self, on: bool) -> Result<(), EspError> {
        let pwr = self.read(REG_POWER_CTL)?;
        let pwr = if on { pwr | LDO2_BIT } else { pwr & !LDO2_BIT };
        self.write(REG_POWER_CTL, pwr)
    }

    /// Set backlight brightness 0..=100 via the LDO2 voltage (M5 "ScreenBreath").
    pub fn set_brightness(&mut self, percent: u8) -> Result<(), EspError> {
        let pct = u32::from(percent.min(100));
        let millivolts = 2500 + pct * (3200 - 2500) / 100;
        let steps = if millivolts < 1800 {
            0
        } else {
            ((millivolts - 1800) / 100) as u8
        };
        let cur = self.read(REG_LDO23_VOLT)?;
        self.write(REG_LDO23_VOLT, (cur & 0x0F) | (steps << 4))
    }

    /// Approximate Li-ion state of charge from the AXP192 battery-voltage ADC.
    pub fn battery_percent(&mut self) -> Result<u8, EspError> {
        let mv = self.battery_voltage_mv()?;
        Ok(battery_percent_from_mv(mv))
    }

    fn battery_voltage_mv(&mut self) -> Result<u16, EspError> {
        let raw = self.read12(REG_BAT_VOLT_H)?;
        Ok(((u32::from(raw) * 11 + 5) / 10) as u16)
    }

    fn write(&mut self, reg: u8, val: u8) -> Result<(), EspError> {
        self.i2c.write(ADDR, &[reg, val], timeout())
    }

    fn read(&mut self, reg: u8) -> Result<u8, EspError> {
        let mut buf = [0u8; 1];
        self.i2c.write_read(ADDR, &[reg], &mut buf, timeout())?;
        Ok(buf[0])
    }

    fn read12(&mut self, reg: u8) -> Result<u16, EspError> {
        let mut buf = [0u8; 2];
        self.i2c.write_read(ADDR, &[reg], &mut buf, timeout())?;
        Ok((u16::from(buf[0]) << 4) | u16::from(buf[1] & 0x0F))
    }
}

fn timeout() -> TickType_t {
    TickType::new_millis(TIMEOUT_MS).ticks()
}

fn battery_percent_from_mv(mv: u16) -> u8 {
    // Coarse single-cell Li-ion open-circuit curve. This is a dashboard estimate;
    // charging/load will skew voltage, so clamp instead of implying precision.
    const CURVE: &[(u16, u8)] = &[
        (3_300, 0),
        (3_600, 10),
        (3_700, 25),
        (3_800, 50),
        (3_900, 70),
        (4_000, 85),
        (4_100, 95),
        (4_200, 100),
    ];

    if mv <= CURVE[0].0 {
        return CURVE[0].1;
    }
    for window in CURVE.windows(2) {
        let (lo_mv, lo_pct) = window[0];
        let (hi_mv, hi_pct) = window[1];
        if mv <= hi_mv {
            let span_mv = u32::from(hi_mv - lo_mv);
            let offset_mv = u32::from(mv - lo_mv);
            let span_pct = u32::from(hi_pct - lo_pct);
            return (u32::from(lo_pct) + offset_mv * span_pct / span_mv) as u8;
        }
    }
    100
}
