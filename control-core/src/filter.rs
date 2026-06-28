//! Exponential-moving-average smoothing.
//!
//! Lives in `control-core` (not the firmware) so temperature and
//! relative-humidity smoothing is host-unit-tested and behaves identically in
//! tests and on-device. Temperature and RH each own a *separate* [`Ema`] with
//! its own `alpha` — they must never share filter state.

/// Single-channel exponential moving average: `next = prev + alpha*(sample - prev)`.
///
/// A higher `alpha` tracks faster but smooths less. The first valid sample seeds
/// the average directly. Non-finite samples (NaN/inf from a glitching sensor) are
/// ignored so a single bad read cannot poison the filter on the control path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ema {
    alpha: f32,
    value: Option<f32>,
}

impl Ema {
    /// Create a filter with the given smoothing factor. `alpha` is clamped to
    /// `[0.0, 1.0]`; values outside that range are meaningless for an EMA.
    #[must_use]
    pub fn new(alpha: f32) -> Self {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self { alpha, value: None }
    }

    /// The smoothing factor in `[0.0, 1.0]`.
    #[must_use]
    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// Current smoothed value, or `None` until the first valid sample.
    #[must_use]
    pub fn value(&self) -> Option<f32> {
        self.value
    }

    /// Forget all history; the next valid sample re-seeds the average.
    pub fn reset(&mut self) {
        self.value = None;
    }

    /// Fold a new sample in and return the updated smoothed value.
    ///
    /// Non-finite samples are ignored: the stored value is returned unchanged
    /// (`None` if the filter has never seen a valid sample).
    pub fn update(&mut self, sample: f32) -> Option<f32> {
        if sample.is_finite() {
            let next = match self.value {
                Some(prev) => prev + self.alpha * (sample - prev),
                None => sample,
            };
            self.value = Some(next);
        }
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::Ema;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "expected {b}, got {a}");
    }

    #[test]
    fn first_sample_seeds_value() {
        let mut ema = Ema::new(0.2);
        assert_eq!(ema.value(), None);
        assert_eq!(ema.update(25.0), Some(25.0));
        approx(ema.value().unwrap(), 25.0);
    }

    #[test]
    fn follows_ema_recurrence() {
        let mut ema = Ema::new(0.2);
        ema.update(20.0);
        // 20 + 0.2*(30-20) = 22
        approx(ema.update(30.0).unwrap(), 22.0);
        // 22 + 0.2*(30-22) = 23.6
        approx(ema.update(30.0).unwrap(), 23.6);
    }

    #[test]
    fn alpha_one_tracks_instantly_alpha_zero_holds() {
        let mut fast = Ema::new(1.0);
        fast.update(10.0);
        approx(fast.update(40.0).unwrap(), 40.0);

        let mut frozen = Ema::new(0.0);
        frozen.update(10.0);
        approx(frozen.update(40.0).unwrap(), 10.0);
    }

    #[test]
    fn alpha_is_clamped() {
        approx(Ema::new(5.0).alpha(), 1.0);
        approx(Ema::new(-3.0).alpha(), 0.0);
        approx(Ema::new(f32::NAN).alpha(), 0.0);
    }

    #[test]
    fn non_finite_samples_are_ignored() {
        let mut ema = Ema::new(0.3);
        ema.update(25.0);
        assert_eq!(ema.update(f32::NAN), Some(25.0));
        assert_eq!(ema.update(f32::INFINITY), Some(25.0));
        approx(ema.value().unwrap(), 25.0);
    }

    #[test]
    fn nan_before_any_valid_sample_keeps_none() {
        let mut ema = Ema::new(0.3);
        assert_eq!(ema.update(f32::NAN), None);
        assert_eq!(ema.value(), None);
    }

    #[test]
    fn reset_clears_history() {
        let mut ema = Ema::new(0.5);
        ema.update(20.0);
        ema.reset();
        assert_eq!(ema.value(), None);
        assert_eq!(ema.update(50.0), Some(50.0));
    }

    #[test]
    fn temp_and_rh_filters_are_independent() {
        let mut temp = Ema::new(0.2);
        let mut rh = Ema::new(0.1);
        temp.update(28.0);
        rh.update(60.0);
        approx(temp.update(30.0).unwrap(), 28.4); // 28 + 0.2*2
        approx(rh.update(80.0).unwrap(), 62.0); // 60 + 0.1*20
    }
}
