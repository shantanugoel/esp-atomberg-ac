#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FanSpeed {
    Off,
    S1,
    S2,
    S3,
    S4,
    S5,
    Boost,
}

impl FanSpeed {
    pub const AUTO_FLOOR: Self = Self::S1;
    pub const SAFE_DEFAULT: Self = Self::S1;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Auto,
    Manual,
    Safe,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub temp_c: f32,
    pub rh_pct: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    None,
    SendIr(FanSpeed),
}
