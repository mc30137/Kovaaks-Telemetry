//! Physical assignment precedes inference. A visit is one uninterrupted stay at a setting.
use super::{CachedSensRun, SensBucketMetrics, CLUSTER_TOL_CM};

pub(super) const CLUSTER_VERSION: u8 = 2;

pub(super) fn within(a: f64, b: f64) -> bool {
    if !a.is_finite() || !b.is_finite() {
        return false;
    }
    // Reports store cm as f32. Also accept the nearest representable boundary
    // (e.g. 10.35f32), without widening the tolerance for arbitrary f64 inputs.
    let delta = a - b;
    delta.abs() <= CLUSTER_TOL_CM + 4.0*f64::EPSILON*a.abs().max(b.abs())
        || a == f64::from((b + CLUSTER_TOL_CM.copysign(delta)) as f32)
}

pub(super) fn nearest(cm: f64, targets: &[f64]) -> Option<usize> {
    targets.iter().enumerate().filter(|(_,t)| within(cm,**t))
        .min_by(|(_,a),(_,b)| (cm-**a).abs().total_cmp(&(cm-**b).abs()).then(a.total_cmp(b)))
        .map(|(i,_)|i)
}

impl CachedSensRun {
    pub(super) fn needs_calibration(&self) -> bool {
        if self.accel_suspected {return true;}
        self.calibration.as_ref().is_some_and(|s| {
            let measured = s.empirical_cm_per_360;
            if !measured.is_finite() || !s.cm_per_360.is_finite() || !s.empirical_yaw_r2.is_finite() {
                return true;
            }
            measured > 1.0 &&
                ((s.cm_per_360 > 1.0 && (measured-s.cm_per_360).abs() > 0.05*s.cm_per_360)
                || (s.empirical_yaw_r2 > 0.0 && s.empirical_yaw_r2 < 0.94)
                || (!(1.0 < s.cm_per_360 && s.cm_per_360 < 250.0) && !(0.94..=1.0).contains(&s.empirical_yaw_r2)))
        })
    }

    fn condition(&self) -> (&str,&str,u32,&str,u32) {
        let (dpi,scale) = self.calibration.as_ref().map_or((0,""),|s|(s.dpi,s.sens_scale.as_str()));
        (&self.scenario_name,&self.scenario_hash,dpi,scale,self.fov.to_bits())
    }
}

#[derive(Default)]
pub(super) struct Experiment {
    pub buckets: Vec<SensBucketMetrics>,
    // Indices into runs, one list per step, in time order. Warmups never appear here.
    pub scored: Vec<Vec<usize>>,
    pub runs: Vec<CachedSensRun>,
    pub visits: Vec<(usize,Vec<usize>)>,
    /// Guided targets -> sorted bucket index, including unplayed targets.
    pub planned: Vec<Option<usize>>,
    pub calibration: bool,
    pub mixed: bool,
    pub timed: bool,
}

impl Experiment {
    pub fn new(input:&[&CachedSensRun], plan: Option<&[f64]>) -> Self {
        let mut runs:Vec<_> = input.iter().copied().filter(|r|!r.mid_run_changed).cloned().collect();
        runs.sort_by_key(|r|r.epoch_ms);
        let mut exp=Self {calibration:runs.iter().any(CachedSensRun::needs_calibration), runs,..Default::default()};
        let mut sorted: Vec<_> = exp.runs.iter().enumerate().filter_map(|(i,r)| {
            let cm=r.cm_per_360?;
            (cm>1.0 && cm<250.0).then_some((i,cm))
        }).collect();
        sorted.sort_by(|a,b|a.1.total_cmp(&b.1));
        let targets=plan.unwrap_or_default();
        let mut groups:Vec<Vec<(usize,f64)>>=vec![Vec::new();targets.len()];
        // Historical steps use a fixed first observation to prevent chaining.
        // In sorted order both endpoints must also remain within the final median radius.
        for (i,cm) in sorted {
            if let Some(j)=nearest(cm,targets) {
                groups[j].push((i,cm));
            } else if groups.len()>targets.len() && within(cm,groups.last().unwrap()[0].1) {
                groups.last_mut().unwrap().push((i,cm));
            } else {
                groups.push(vec![(i,cm)]);
            }
        }
        let mut groups:Vec<_>=groups.into_iter().enumerate().filter(|(_,g)|!g.is_empty()).map(|(j,g)| {
            let center=targets.get(j).copied().unwrap_or_else(|| (g[(g.len()-1)/2].1+g[g.len()/2].1)*0.5);
            debug_assert!(g.iter().all(|(_,cm)|within(*cm,center)));
            (center,g,j)
        }).collect();
        groups.sort_by(|a,b|a.0.total_cmp(&b.0));
        exp.planned=vec![None;targets.len()];
        let mut assignment=vec![None;exp.runs.len()];
        for (j,(_,group,target)) in groups.iter().enumerate(){
            if let Some(slot)=exp.planned.get_mut(*target){*slot=Some(j);}
            for &(i,_) in group {assignment[i]=Some(j);}
        }
        exp.scored.resize(groups.len(),Vec::new());
        let mut seen=std::collections::HashSet::new();
        let mut previous=None;
        let mut condition=None;
        exp.timed=plan.is_some() && exp.runs.windows(2).all(|w|w[0].epoch_ms<w[1].epoch_ms);
        for (i,r) in exp.runs.iter().enumerate(){
            let Some(j)=assignment[i] else {previous=None; exp.timed=false; continue};
            let key=(j,r.condition());
            exp.mixed |= condition.replace(r.condition()).is_some_and(|c| c!=r.condition());
            exp.timed &= r.has_recorded_start && r.fov>0.0 && r.fov.is_finite()
                && r.calibration.as_ref().is_some_and(|s|s.dpi>0 && !s.sens_scale.is_empty());
            let warmup=if plan.is_some(){previous.replace(key)!=Some(key)}else{seen.insert(key)};
            if warmup {
                exp.visits.push((j,Vec::new()));
            } else {
                exp.scored[j].push(i);
                if plan.is_some(){exp.visits.last_mut().unwrap().1.push(i);}
            }
        }
        for (j,(center,group,_)) in groups.iter().enumerate(){
            let scored:Vec<_>=exp.scored[j].iter().map(|&i|&exp.runs[i]).collect();
            let accel=group.iter().any(|&(i,_)|exp.runs[i].accel_suspected);
            exp.buckets.push(super::buckets::measure(*center,group.len(),&scored,accel));
        }
        exp
    }
}
