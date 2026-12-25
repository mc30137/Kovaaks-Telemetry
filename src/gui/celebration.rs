//! One clock for all score surfaces. Only a live export can arm the controller.
use super::{
    motion::{ease_in_out_cubic, ease_out_cubic},
    official_history::RunId,
    score_sectors::Review,
};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CelebrationTier {
    Baseline,
    Subtle,
    PersonalBest,
    AllPurpleAllowed,
}

pub(super) struct CelebrationThresholds;
impl CelebrationThresholds {
    const PB: usize = 5;
    const ALL_PURPLE: usize = 10;
    pub fn tier(prior: usize) -> CelebrationTier {
        match prior {
            0 => CelebrationTier::Baseline,
            n if n < Self::PB => CelebrationTier::Subtle,
            n if n < Self::ALL_PURPLE => CelebrationTier::PersonalBest,
            _ => CelebrationTier::AllPurpleAllowed,
        }
    }

    fn mode(prior: usize, pb: bool, purple: bool) -> Option<CelebrationMode> {
        match Self::tier(prior) {
            CelebrationTier::AllPurpleAllowed if pb && purple => Some(CelebrationMode::AllPurple),
            CelebrationTier::PersonalBest | CelebrationTier::AllPurpleAllowed if pb => {
                Some(CelebrationMode::PersonalBest)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CelebrationMode {
    PersonalBest,
    AllPurple,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CelebrationFrame {
    pub active: bool,
    pub mode: CelebrationMode,
    pub elapsed: f32,
    pub duration: f32,
    pub score_purple: f32,
    pub pb_badge_alpha: f32,
    pub curve_sweep: f32,
    pub curve_overlay_alpha: f32,
    pub record_meta_alpha: f32,
    pub sector_glow: [f32; 3],
    pub all_purple_badge_alpha: f32,
}

pub(super) struct CelebrationPlayback {
    run_id: RunId,
    mode: CelebrationMode,
    start: Option<f64>,
    paused_at: Option<f64>,
    last_presented_at: f64,
}

impl CelebrationPlayback {
    pub fn start_at(run_id: RunId, mode: CelebrationMode, now_sec: f64) -> Self {
        Self {
            run_id,
            mode,
            start: Some(now_sec),
            paused_at: None,
            last_presented_at: now_sec,
        }
    }

    pub fn cancel(&mut self) {
        self.start = None;
    }

    fn set_foreground(&mut self, foreground: bool, now: f64) {
        if foreground {
            if let Some(paused) = self.paused_at.take() {
                if let Some(start) = &mut self.start {
                    *start += (now - paused).max(0.);
                }
            }
        } else if self.paused_at.is_none() {
            // If the OS throttles the first lost-focus frame, do not count
            // the unseen gap since the last visible animation frame.
            self.paused_at = Some(self.last_presented_at.min(now));
        }
    }

    pub fn sample(&self, now_sec: f64) -> CelebrationFrame {
        let purple = self.mode == CelebrationMode::AllPurple;
        let (fade_at, duration) = if purple { (2.55, 3.30) } else { (2.00, 2.50) };
        let elapsed = self.start.map_or(duration, |start| {
            ((self.paused_at.unwrap_or(now_sec) - start) as f32).clamp(0., duration)
        });
        let fade = if elapsed >= duration {
            0.
        } else {
            1. - ease_in_out_cubic((elapsed - fade_at) / (duration - fade_at))
        };
        let intro = ease_out_cubic(elapsed / 0.30);
        CelebrationFrame {
            active: elapsed < duration,
            mode: self.mode,
            elapsed,
            duration,
            score_purple: intro * fade,
            pb_badge_alpha: intro,
            curve_sweep: ease_in_out_cubic((elapsed - 0.30) / 0.90),
            curve_overlay_alpha: if elapsed >= 0.30 { fade } else { 0. },
            record_meta_alpha: ease_out_cubic((elapsed - 1.20) / 0.30),
            sector_glow: if purple {
                [0.30, 0.55, 0.80].map(|s| ease_out_cubic((elapsed - s) / 0.25) * fade)
            } else {
                [0.; 3]
            },
            all_purple_badge_alpha: if purple {
                ease_out_cubic((elapsed - 1.10) / 0.25)
            } else {
                0.
            },
        }
    }
}

#[derive(Default)]
pub(super) struct CelebrationController {
    pending_live_run: Option<RunId>,
    played_runs: HashSet<RunId>,
    active: Option<CelebrationPlayback>,
}

impl CelebrationController {
    pub fn live_export(&mut self, id: RunId) {
        if matches!(id, RunId::Telemetry(_)) && self.played_runs.insert(id.clone()) {
            // Reserve even a pending run so cancellation/opt-out cannot be undone by a duplicate.
            self.cancel();
            self.pending_live_run = Some(id);
        }
    }

    pub fn cancel(&mut self) {
        self.pending_live_run = None;
        if let Some(mut playback) = self.active.take() {
            playback.cancel();
        }
    }

    pub fn set_foreground(&mut self, foreground: bool, now: f64) {
        if let Some(playback) = &mut self.active {
            playback.set_foreground(foreground, now);
        }
    }

    pub fn frame(
        &mut self,
        selected: Option<&RunId>,
        review: Option<&Review>,
        enabled: bool,
        foreground: bool,
        now: f64,
    ) -> Option<CelebrationFrame> {
        self.set_foreground(foreground, now);
        if !foreground {
            return None;
        }
        if !enabled
            || self
                .pending_live_run
                .as_ref()
                .is_some_and(|id| Some(id) != selected)
            || self
                .active
                .as_ref()
                .is_some_and(|p| Some(&p.run_id) != selected)
        {
            self.cancel();
            return None;
        }
        // A refreshed history can invalidate the PB. Never continue a sweep
        // against a different verdict or promote a prior result on a scan.
        if let Some(r) = review {
            let mode = CelebrationThresholds::mode(r.prior, r.overall_pb.is_some(), r.all_purple);
            if let Some(id) = self.pending_live_run.take() {
                self.active = Some(CelebrationPlayback::start_at(id, mode?, now));
            } else if self.active.as_ref().is_some_and(|p| Some(p.mode) != mode) {
                self.cancel();
            }
        }
        let playback = self.active.as_mut()?;
        let frame = playback.sample(now);
        playback.last_presented_at = now;
        if !frame.active {
            self.active = None;
            return None;
        }
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run() -> RunId {
        RunId::Telemetry("live.json".into())
    }

    #[test]
    fn cold_start_and_timing() {
        use CelebrationMode::*;
        for n in [0, 1, 4, 5, 9, 10, 11] {
            assert_eq!(CelebrationThresholds::mode(n, false, true), None);
            assert_eq!(
                CelebrationThresholds::mode(n, true, false),
                (n >= 5).then_some(PersonalBest)
            );
            assert_eq!(
                CelebrationThresholds::mode(n, true, true),
                (n >= 5).then_some(if n >= 10 { AllPurple } else { PersonalBest })
            );
        }
        for mode in [PersonalBest, AllPurple] {
            let mut p = CelebrationPlayback::start_at(run(), mode, 10.);
            assert_eq!(p.sample(10.).score_purple, 0.);
            assert_eq!(p.sample(10.3).score_purple, 1.);
            assert_eq!(
                p.sample(10.55).sector_glow,
                if mode == AllPurple {
                    [1., 0., 0.]
                } else {
                    [0.; 3]
                }
            );
            assert_eq!(p.sample(11.2).curve_sweep, 1.);
            let f = p.sample(11.5);
            assert_eq!(f.record_meta_alpha, 1.);
            assert_eq!(
                f.all_purple_badge_alpha,
                if mode == AllPurple { 1. } else { 0. }
            );
            assert_eq!(f.elapsed, 1.5);
            let end = 10. + if mode == AllPurple { 3.3 } else { 2.5 };
            assert!(p.sample(end - 0.1).active);
            assert!(!p.sample(end).active);
            assert_eq!(p.sample(end).curve_overlay_alpha, 0.);
            p.cancel();
            assert!(!p.sample(10.5).active);
        }
    }
}
