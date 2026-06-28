//! Dashboard rendering (PLAN §5 LCD) — pure `embedded-graphics` drawing over any
//! `DrawTarget<Color = Rgb565>`, so the layout is decoupled from the ST7789 and
//! reviewable without hardware. The on-device bring-up lives in `ui.rs`.

use std::collections::VecDeque;

use embedded_graphics::draw_target::DrawTargetExt;
use embedded_graphics::mono_font::ascii::{FONT_6X10, FONT_9X15_BOLD};
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{Line, PrimitiveStyle};
use embedded_graphics::text::Text;

use control_core::{FanSpeed, Mode, Reason};

use crate::ui::Snapshot;

/// In-RAM trend ring (never written to NVS — flash wear). Newest at the back.
pub struct TrendBuffer {
    samples: VecDeque<f32>,
    cap: usize,
}

impl TrendBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(cap),
            cap: cap.max(1),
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
    }
}

// Layout (portrait 135x240).
const W: i32 = 135;
const CHAR_W: i32 = 6; // FONT_6X10 advance
const CHART_X: i32 = 3;
const CHART_Y: i32 = 108;
const CHART_W: i32 = W - 2 * CHART_X;
const CHART_H: i32 = 96;

/// Clear and redraw the whole dashboard from a snapshot. Returns the target's
/// error so the caller can fail dark. All drawing goes through a clipped target
/// so an over-long string can never push an address window past the panel.
pub fn render<D>(target: &mut D, snap: &Snapshot, trend: &TrendBuffer) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    target.clear(Rgb565::BLACK)?;
    let bounds = target.bounding_box();
    let mut canvas = target.clipped(&bounds);
    let t = &mut canvas;

    let small = MonoTextStyle::new(&FONT_6X10, Rgb565::WHITE);
    let dim = MonoTextStyle::new(&FONT_6X10, Rgb565::CSS_GRAY);
    let big = MonoTextStyle::new(&FONT_9X15_BOLD, Rgb565::CYAN);

    // Top status strip: mode + fault/SAFE badge (right-aligned by length).
    let (mode_txt, mode_color) = mode_label(snap.mode);
    text(
        t,
        &format!("ATB {mode_txt}"),
        3,
        10,
        MonoTextStyle::new(&FONT_6X10, mode_color),
    )?;
    if snap.fault_count > 0 || snap.mode == Mode::Safe {
        let badge = format!("FLT{}", snap.fault_count);
        let x = W - 3 - badge.len() as i32 * CHAR_W;
        text(
            t,
            &badge,
            x,
            10,
            MonoTextStyle::new(&FONT_6X10, Rgb565::RED),
        )?;
    }

    // Main numbers.
    text(t, &opt_num("T", snap.temp_c, "C", 1), 3, 26, small)?;
    text(t, &opt_num("H", snap.rh_pct, "%", 0), 3, 38, small)?;
    text(t, &opt_num("C", snap.comfort_c, "", 1), 3, 50, small)?;

    // Target / assumed fan speed (big).
    text(t, &format!("FAN {}", speed_label(snap.assumed)), 3, 70, big)?;

    // Decision reason line.
    text(t, reason_label(snap.reason), 3, 90, dim)?;

    // Trend sparkline of recent comfort values.
    draw_sparkline(t, trend)?;

    // Footer: sensor/IR ages + I²C address.
    let footer = format!(
        "{} rd{} ir{}",
        addr_label(snap.i2c_addr),
        age_label(snap.sensor_age_s),
        age_label(snap.ir_age_s),
    );
    text(t, &footer, 3, 234, dim)?;

    Ok(())
}

fn draw_sparkline<D>(target: &mut D, trend: &TrendBuffer) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    // Baseline.
    Line::new(
        Point::new(CHART_X, CHART_Y + CHART_H),
        Point::new(CHART_X + CHART_W, CHART_Y + CHART_H),
    )
    .into_styled(PrimitiveStyle::with_stroke(Rgb565::CSS_DARK_SLATE_GRAY, 1))
    .draw(target)?;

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

    let style = PrimitiveStyle::with_stroke(Rgb565::CYAN, 1);
    let to_point = |i: usize, v: f32| -> Point {
        let x = CHART_X + (i as i32) * (CHART_W - 1) / (n as i32 - 1);
        let frac = ((v - lo) / span).clamp(0.0, 1.0);
        let y = CHART_Y + (CHART_H - 1) - (frac * (CHART_H - 1) as f32) as i32;
        Point::new(x, y)
    };

    let mut prev: Option<Point> = None;
    for (i, &v) in trend.samples.iter().enumerate() {
        let p = to_point(i, v);
        if let Some(prev) = prev {
            Line::new(prev, p).into_styled(style).draw(target)?;
        }
        prev = Some(p);
    }
    Ok(())
}

fn text<D>(
    target: &mut D,
    s: &str,
    x: i32,
    y: i32,
    style: MonoTextStyle<'_, Rgb565>,
) -> Result<(), D::Error>
where
    D: DrawTarget<Color = Rgb565>,
{
    Text::new(s, Point::new(x, y), style).draw(target)?;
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
