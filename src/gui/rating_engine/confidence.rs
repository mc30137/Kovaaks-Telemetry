use super::{aggregate::point, anchors::Scene};
use crate::diagnosis::stats::quantile;

// Fixed xorshift64* stream in deterministic map/day order. No system clock or UI state.
pub(super) struct Sampler(u64);
impl Sampler {
    pub fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let bits = self.0.wrapping_mul(2685821657736338717);
        ((bits as u128 * n as u128) >> 64) as usize
    }
}

pub(super) fn interval(
    scenes: &[Scene<'_>],
    end: i64,
    half_life: f64,
    cancelled: &impl Fn() -> bool,
) -> Option<(f64, f64)> {
    let mut sampler = Sampler(0x5261_7469_6e67_0002);
    let mut scores = Vec::with_capacity(1000);
    for _ in 0..1000 {
        if cancelled() {
            return None;
        }
        scores.push(point(scenes, end, half_life, Some(&mut sampler)).score);
    }
    Some((quantile(&scores, 0.025)?, quantile(&scores, 0.975)?))
}
