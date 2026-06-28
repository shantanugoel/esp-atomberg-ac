//! Dashboard rendering (PLAN §5 LCD) — pure `embedded-graphics` drawing over any
//! `DrawTarget<Color = Rgb565>`, so the layout is decoupled from the ST7789 and
//! reviewable without hardware. The on-device bring-up lives in `ui.rs`.

use std::collections::VecDeque;

use embedded_graphics::draw_target::DrawTargetExt;
use embedded_graphics::mono_font::ascii::{FONT_6X10, FONT_9X15_BOLD};
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use embedded_graphics::text::Text;

use control_core::{FanSpeed, Mode, Reason};

use crate::ui::Snapshot;

/// In-RAM trend ring (never written to NVS — flash wear). Newest at the back.
pub struct TrendBuffer {
    samples: VecDeque<f32>,
    cap: usize,
    version: u32,
}

impl TrendBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(cap),
            cap: cap.max(1),
            version: 0,
        }
    }

    pub fn push(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        if self.samples.len() == self.cap {
            self.samples.pop_front();
        }
        self.samples.push_back(value);
        self.version = self.version.wrapping_add(1);
    }

    pub fn version(&self) -> u32 {
        self.version
    }
}

// Layout (portrait 135x240).
const W: i32 = 135;
const CHAR_W: i32 = 6; // FONT_6X10 advance
const MODE_RECT: Rectangle = Rectangle::new(Point::new(0, 0), Size::new(64, 14));
const FAULT_RECT: Rectangle = Rectangle::new(Point::new(62, 0), Size::new(38, 14));
const BAT_RECT: Rectangle = Rectangle::new(Point::new(102, 0), Size::new(33, 14));
const TEMP_RECT: Rectangle = Rectangle::new(Point::new(0, 16), Size::new(96, 14));
const RH_RECT: Rectangle = Rectangle::new(Point::new(0, 28), Size::new(96, 14));
const COMFORT_RECT: Rectangle = Rectangle::new(Point::new(0, 40), Size::new(96, 14));
const FAN_RECT: Rectangle = Rectangle::new(Point::new(0, 56), Size::new(W as u32, 24));
const REASON_RECT: Rectangle = Rectangle::new(Point::new(0, 80), Size::new(W as u32, 15));
const CHART_X: i32 = 3;
const CHART_Y: i32 = 108;
const CHART_W: i32 = W - 2 * CHART_X;
const CHART_H: i32 = 96;
const CHART_RECT: Rectangle = Rectangle::new(Point::new(0, 104), Size::new(W as u32, 108));
const FOOTER_RECT: Rectangle = Rectangle::new(Point::new(0, 224), Size::new(W as u32, 16));

/// Retained dashboard renderer. It clears the panel once, then redraws only
/// fixed regions whose displayed text or chart data changed.
pub struct Dashboard {
    last: Option<RenderedFields>,
}

impl Dashboard {
    pub fn new() -> Self {
        Self { last: None }
    }

    /// Render current UI state. Returns the target's error so UiTask can drop a
    /// failed frame without affecting control.
    pub fn render<D>(
        &mut self,
        target: &mut D,
        snap: &Snapshot,
        trend: &TrendBuffer,
        battery_pct: Option<u8>,
    ) -> Result<(), D::Error>
    where
        D: DrawTarget<Color = Rgb565>,
    {
        let next = RenderedFields::new(snap, trend.version(), battery_pct);
        let prev = self.last.as_ref();
        let full = prev.is_none();

        if full {
            target.clear(Rgb565::BLACK)?;
        }

        let small = MonoTextStyle::new(&FONT_6X10, Rgb565::WHITE);
        let dim = MonoTextStyle::new(&FONT_6X10, Rgb565::CSS_GRAY);
        let big = MonoTextStyle::new(&FONT_9X15_BOLD, Rgb565::CYAN);

        if full || prev.is_none_or(|p| p.mode != next.mode) {
            let (_, mode_color) = mode_label(snap.mode);
            draw_text_region(
                target,
                MODE_RECT,
                &next.mode,
                3,
                10,
                MonoTextStyle::new(&FONT_6X10, mode_color),
            )?;
        }
        if full || prev.is_none_or(|p| p.fault != next.fault) {
            let x = 98 - next.fault.len() as i32 * CHAR_W;
            draw_text_region(
                target,
                FAULT_RECT,
                &next.fault,
                x,
                10,
                MonoTextStyle::new(&FONT_6X10, Rgb565::RED),
            )?;
        }
        if full || prev.is_none_or(|p| p.battery != next.battery) {
            draw_text_region(
                target,
                BAT_RECT,
                &next.battery,
                102,
                10,
                MonoTextStyle::new(&FONT_6X10, Rgb565::YELLOW),
            )?;
        }
        if full || prev.is_none_or(|p| p.temp != next.temp) {
            draw_text_region(target, TEMP_RECT, &next.temp, 3, 26, small)?;
        }
        if full || prev.is_none_or(|p| p.rh != next.rh) {
            draw_text_region(target, RH_RECT, &next.rh, 3, 38, small)?;
        }
        if full || prev.is_none_or(|p| p.comfort != next.comfort) {
            draw_text_region(target, COMFORT_RECT, &next.comfort, 3, 50, small)?;
        }
        if full || prev.is_none_or(|p| p.fan != next.fan) {
            draw_text_region(target, FAN_RECT, &next.fan, 3, 70, big)?;
        }
        if full || prev.is_none_or(|p| p.reason != next.reason) {
            draw_text_region(target, REASON_RECT, &next.reason, 3, 90, dim)?;
        }
        if full || prev.is_none_or(|p| p.trend_version != next.trend_version) {
            draw_chart_region(target, trend)?;
        }
        if full || prev.is_none_or(|p| p.footer != next.footer) {
            draw_text_region(target, FOOTER_RECT, &next.footer, 3, 234, dim)?;
        }

        self.last = Some(next);
        Ok(())
    }
}

#[derive(PartialEq)]
struct RenderedFields {
    mode: String,
    fault: String,
    battery: String,
    temp: String,
    rh: String,
    comfort: String,
    fan: String,
    reason: &'static str,
    trend_version: u32,
    footer: String,
}

impl RenderedFields {
    fn new(snap: &Snapshot, trend_version: u32, battery_pct: Option<u8>) -> Self {
        let (mode_txt, _) = mode_label(snap.mode);
        Self {
            mode: format!("ATB {mode_txt}"),
            fault: fault_label(snap.mode, snap.fault_count),
            battery: battery_label(battery_pct),
            temp: opt_num("T", snap.temp_c, "C", 1),
            rh: opt_num("H", snap.rh_pct, "%", 0),
            comfort: opt_num("C", snap.comfort_c, "", 1),
            fan: format!("FAN {}", speed_label(snap.assumed)),
            reason: reason_label(snap.reason),
            trend_version,
            footer: format!(
                "{} rd{} ir{}",
                addr_label(snap.i2c_addr),
                age_label(snap.sensor_age_s),
                age_label(snap.ir_age_s),
            ),
        }
    }
}

fn draw_sparkline<D>(target: &mut D, trend: &TrendBuffer) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    // Use rectangular fills instead of primitive lines. mipidsi's default batch
    // renderer has proven fragile on this ESP-IDF SPI path, and fill_solid maps
    // to bounded address-window writes.
    target.fill_solid(
        &Rectangle::new(
            Point::new(CHART_X, CHART_Y + CHART_H),
            Size::new(CHART_W as u32, 1),
        ),
        Rgb565::CSS_DARK_SLATE_GRAY,
    )?;

    let n = trend.samples.len();
    if n < 2 {
        return Ok(());
    }

    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for &v in &trend.samples {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    // Avoid divide-by-zero on a flat trend.
    let span = if (hi - lo).abs() < 0.5 { 0.5 } else { hi - lo };

    let to_point = |i: usize, v: f32| -> Point {
        let x = CHART_X + (i as i32) * (CHART_W - 1) / (n as i32 - 1);
        let frac = ((v - lo) / span).clamp(0.0, 1.0);
        let y = CHART_Y + (CHART_H - 1) - (frac * (CHART_H - 1) as f32) as i32;
        Point::new(x, y)
    };

    for (i, &v) in trend.samples.iter().enumerate() {
        let p = to_point(i, v);
        target.fill_solid(&Rectangle::new(p, Size::new(2, 2)), Rgb565::CYAN)?;
    }
    Ok(())
}

fn draw_chart_region<D>(target: &mut D, trend: &TrendBuffer) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.fill_solid(&CHART_RECT, Rgb565::BLACK)?;
    let mut area = target.clipped(&CHART_RECT);
    draw_sparkline(&mut area, trend)
}

fn draw_text_region<D>(
    target: &mut D,
    rect: Rectangle,
    s: &str,
    x: i32,
    y: i32,
    style: MonoTextStyle<'_, Rgb565>,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.fill_solid(&rect, Rgb565::BLACK)?;
    let mut area = target.clipped(&rect);
    Text::new(s, Point::new(x, y), style).draw(&mut area)?;
    Ok(())
}

fn mode_label(mode: Mode) -> (&'static str, Rgb565) {
    match mode {
        Mode::Auto => ("AUTO", Rgb565::GREEN),
        Mode::Manual => ("MAN", Rgb565::YELLOW),
        Mode::Safe => ("SAFE", Rgb565::RED),
    }
}

fn speed_label(speed: Option<FanSpeed>) -> &'static str {
    match speed {
        None => "--",
        Some(FanSpeed::Off) => "OFF",
        Some(FanSpeed::S1) => "S1",
        Some(FanSpeed::S2) => "S2",
        Some(FanSpeed::S3) => "S3",
        Some(FanSpeed::S4) => "S4",
        Some(FanSpeed::S5) => "S5",
        Some(FanSpeed::Boost) => "BST",
    }
}

fn fault_label(mode: Mode, fault_count: u8) -> String {
    if fault_count > 0 || mode == Mode::Safe {
        format!("FLT{fault_count}")
    } else {
        String::new()
    }
}

fn battery_label(percent: Option<u8>) -> String {
    match percent {
        Some(pct) => format!("B{}%", pct.min(100)),
        None => "B--%".to_string(),
    }
}

fn reason_label(reason: Reason) -> &'static str {
    match reason {
        Reason::Boot => "boot: waiting",
        Reason::AutoChange => "auto change",
        Reason::AutoHold => "auto hold",
        Reason::Dwell => "dwell hold",
        Reason::Reassert => "reassert",
        Reason::Manual => "manual",
        Reason::Safe => "safe hold",
        Reason::SafeFallback => "safe speed",
        Reason::AllOff => "all off",
    }
}

fn opt_num(prefix: &str, value: Option<f32>, unit: &str, decimals: usize) -> String {
    match value {
        Some(v) => format!("{prefix} {v:.*}{unit}", decimals),
        None => format!("{prefix} --{unit}"),
    }
}

fn age_label(age: Option<u32>) -> String {
    match age {
        Some(s) => format!("{s}s"),
        None => "-".to_string(),
    }
}

fn addr_label(addr: u8) -> String {
    if addr == 0 {
        "no-sns".to_string()
    } else {
        format!("{addr:#04x}")
    }
}
