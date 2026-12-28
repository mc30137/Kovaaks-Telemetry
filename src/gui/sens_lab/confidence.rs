//! Local-only recommendation. The held-out pass never contributes to training or resampling.
use super::{
    experiment::{within,Experiment}, loss::{eligible,Mask}, math::SensHeroViewModel,
    robust_fit::{fit,Fit,Point}, CachedSensRun,TargetGameProfile,
};
use crate::diagnosis::stats::{median,mad,quantile};
use std::sync::atomic::{AtomicBool,Ordering};

#[derive(Debug,Clone,Copy,Default,PartialEq,Eq)]
pub(super) enum SensEstimateStatus {
    #[default] Explore, Candidate, Confirmed,
}

#[derive(Default,Debug)]
pub(super) struct SensEstimateEvidence {
    pub effective_blocks:usize,
    pub eligible_buckets:usize,
    pub scored_runs:usize,
    pub confidence_interval_cm:Option<(f64,f64)>,
    pub observed_range_cm:Option<(f64,f64)>,
    pub valid_fit_ratio:f64,
    pub neighborhood_ratio:f64,
    pub leave_one_out_shift_pct:Option<f64>,
    pub status:SensEstimateStatus,
    pub mask:Option<Mask>,
}

#[derive(Debug)]
pub(super) struct SensCurveModel{
    pub measured:Vec<(f64,f64)>,
    pub line:Vec<(f64,f64)>,
}

type Reason=(&'static str,&'static str);
const MORE:Reason=("请在同一场景完成至少 3 档，每次换档先热身 1 局，再计分至少 2 局。均衡目标需要定位和跟枪两类数据。","Test 3 steps in one scenario. Warm up once per change, then score at least twice. Balanced needs both clicking and tracking.");
const RETEST:Reason=("仅作候选复测。如需强确认，五档轮换五组，再另做一组换序确认。","Candidate only. Rotate five steps for five passes to cover every order position, then confirm in a different-order pass.");
const UNSTABLE:Reason=("重复测量未能稳定定位谷底，请补测完整交错组。","The minimum is unstable. Repeat full interleaved passes.");
const CONFLICT:Reason=("微调、手腕或手臂角度段的增益方向有分歧，请分段复测。角度段仅表示动作幅度。","Micro, wrist or arm angle bands disagree. Retest separately. Angles describe amplitude only.");

#[derive(Default,Debug)]
pub(super) struct SensRecommendation{
    pub hero:SensHeroViewModel,
    pub evidence:SensEstimateEvidence,
    pub curve:Option<SensCurveModel>,
    pub next_probe_cm:Option<f64>,
    pub reason:Reason,
    pub progress:Vec<(usize,usize)>,
    /// Only ordinary sample collection and optional candidate follow-up may offer a next run.
    pub allow_practice: bool,
}

impl SensRecommendation{
    pub fn pending(exp:&Experiment,targets:&[f64],profile:TargetGameProfile)->Self{
        let mut progress=vec![(0,0);targets.len()];
        for (b,ids) in exp.buckets.iter().zip(&exp.scored){
            if let Some(j)=super::experiment::nearest(b.cm_per_360,targets){
                let (total,scored)=&mut progress[j];
                *total+=b.total_runs;
                let count = |p| ids.iter().filter(|&&i| eligible(&exp.runs[i], p)).count();
                *scored += match profile {
                    TargetGameProfile::HybridArena => count(TargetGameProfile::TacticalFlick)
                        .min(count(TargetGameProfile::PureTracking)),
                    _ => count(profile),
                };
            }
        }
        Self{progress,reason:("正在核验实验数据…","Checking experiment data…"),..Default::default()}
    }

    fn stop(mut self,reason:Reason)->Self{
        self.reason=reason;
        self
    }
}

type Block=Vec<Vec<usize>>;

// Retain the actual order separately from the sorted physical setting IDs.
// An unrelated visit or repeated step breaks only the partial pass, not
// already completed passes. Off-plan observations remain available for exploration.
pub(super) type Pass = (Vec<usize>, Block);

// The final visit can still gain scored runs. Keep its prefix for the guide only.
pub(super) fn passes(exp: &Experiment, ids: &[Vec<usize>], steps: &[usize]) -> (Vec<Pass>, Vec<usize>) {
    let n = steps.len();
    if !exp.timed || n != 5 {
        return (vec![], vec![]);
    }
    let mut complete = Vec::new();
    let mut order = Vec::new();
    let mut block = vec![vec![]; n];
    for (index, (bucket, visit)) in exp.visits.iter().enumerate() {
        let Some(j) = steps.iter().position(|x| x == bucket) else {
            order.clear();
            block.iter_mut().for_each(Vec::clear);
            continue;
        };
        let valid: Vec<_> = visit.iter().copied()
            .filter(|i| ids[*bucket].binary_search(i).is_ok()).collect();
        if index + 1 == exp.visits.len() && valid.len() < 2 && !order.contains(&j) {
            break;
        }
        if order.contains(&j) || valid.len() < 2 {
            order.clear();
            block.iter_mut().for_each(Vec::clear);
        }
        if valid.len() < 2 {
            continue;
        }
        order.push(j);
        block[j] = valid;
        if order.len() == n {
            complete.push((std::mem::take(&mut order), std::mem::replace(&mut block, vec![vec![]; n])));
        }
    }
    (complete, order)
}

pub(super) fn balanced_cycle(cycle: &[Pass]) -> bool {
    (0..5).all(|position| {
        let mask = cycle.iter().fold(0u8, |m, (order, _)| m | (1 << order[position]));
        mask == 0b11111
    })
}

// A fixed permutation repeated in every pass is perfectly confounded with
// time-in-pass. Before confirmation use complete cycles of five passes where
// every setting occupies every ordinal position exactly once (a Latin square).
// Choose cycles by order alone, never by performance; reserve the latest pass.
pub(super) fn balanced_training(passes: &[Pass]) -> Option<(Vec<Block>, Block)> {
    let (last, earlier) = passes.split_last()?;
    let mut training = Vec::new();
    let mut i = 0;
    while i + 5 <= earlier.len() {
        let cycle = &earlier[i..i+5];
        if balanced_cycle(cycle) {
            training.extend_from_slice(cycle);
            i += 5;
        } else {
            i += 1;
        }
    }
    if training.last().is_none_or(|(order, _)| order == &last.0) {
        return None;
    }
    Some((training.into_iter().map(|(_, block)| block).collect(), last.1.clone()))
}

struct Dataset<'a>{
    runs:&'a [CachedSensRun],
    cm:Vec<f64>,
    blocks:Vec<Block>,
    mask:Mask,
    base:f64,
}

impl Dataset<'_>{
    fn losses(&self,block:&Block,mask:Mask)->Option<Vec<f64>>{
        block.iter().map(|ids|mask.evaluate(self.runs,ids)).collect()
    }

    fn points(&self,losses:&[Vec<f64>],sample:&[usize],omitted_step:Option<usize>)->Option<Vec<Point>>{
        self.cm.iter().enumerate().map(|(j,&cm)|{
            let values:Vec<_>=sample.iter().map(|&b|losses[b][j]).collect();
            let n:usize=sample.iter().map(|&b|self.blocks[b][j].len()).sum();
            // A leave-one-run refit must reduce both the measurement set and its weight.
            Point::new(cm,&values,n - usize::from(omitted_step == Some(j)))
        }).collect()
    }

    fn fit_sample(&self,losses:&[Vec<f64>],sample:&[usize])->Option<Fit>{
        fit(&self.points(losses,sample,None)?,self.base)
    }

    fn validate(&self,losses:&[Vec<f64>],model:Fit,e:&mut SensEstimateEvidence,cancel:&AtomicBool)->bool{
        let n=losses.len();
        let mut seed=0x9e3779b97f4a7c15u64;
        let mut sample=vec![0;n];
        let mut valleys=Vec::with_capacity(1000);
        let mut same=0;
        for _ in 0..1000{
            if cancel.load(Ordering::Relaxed){return false}
            for i in &mut sample{
                seed^=seed<<13;
                seed^=seed>>7;
                seed^=seed<<17;
                *i=seed as usize%n;
            }
            if let Some(f)=self.fit_sample(losses,&sample){
                valleys.push(f.cm);
                same+=usize::from(f.cm>model.neighbors.0 && f.cm<model.neighbors.1);
            }
        }
        e.valid_fit_ratio=valleys.len() as f64/1000.0;
        e.neighborhood_ratio=same as f64/valleys.len().max(1) as f64;
        e.confidence_interval_cm=quantile(&valleys,0.025).zip(quantile(&valleys,0.975));
        if !stable_interval(e,model.cm){return false}

        let all:Vec<_>=(0..n).collect();
        let mut shift=0.0_f64;
        let mut reduced=losses.to_vec();
        for (b,block) in self.blocks.iter().enumerate(){
            let sample:Vec<_>=all.iter().copied().filter(|&i|i!=b).collect();
            let Some(f)=self.fit_sample(losses,&sample) else{return false};
            if reversed(model.cm,f.cm,self.base){return false}
            for (j,ids) in block.iter().enumerate(){
                for &removed in ids{
                    if cancel.load(Ordering::Relaxed){return false}
                    let keep:Vec<_>=ids.iter().copied().filter(|&i|i!=removed).collect();
                    let Some(x)=self.mask.evaluate(self.runs,&keep) else{return false};
                    reduced[b][j]=x;
                    let Some(points) = self.points(&reduced, &all, Some(j)) else { return false };
                    let Some(f) = fit(&points, self.base) else { return false };
                    shift=shift.max(100.0*(f.cm/model.cm-1.0).abs());
                    reduced[b][j]=losses[b][j];
                }
            }
        }
        e.leave_one_out_shift_pct=Some(shift);
        shift<=5.0
    }

    // Repeated deterioration relative to a measured baseline can veto, never rank, a fit.
    fn guard(&self,baseline:usize,best:usize)->bool{
        let measures:[fn(&CachedSensRun)->Option<f64>;3]=[|r|Some(r.official_score),|r|r.hits_per_sec,|r|r.tot];
        measures.iter().any(|metric|{
            self.blocks.iter().filter(|block|{
                let summaries:Vec<_>=block.iter().map(|ids|median(&ids.iter().filter_map(|&i|metric(&self.runs[i])).collect::<Vec<_>>())).collect();
                let Some((before,after))=summaries[baseline].zip(summaries[best]) else{return false};
                let scale=1.4826*mad(&summaries.into_iter().flatten().collect::<Vec<_>>()).unwrap_or_default();
                before-after>0.5*scale.max(1e-6)
            }).count()>=2
        })
    }
}

fn reversed(cm:f64,other:f64,base:f64)->bool{
    !within(cm,base) && !within(other,base) && (cm-base)*(other-base)<0.0
}

pub(super) fn stable_interval(e:&SensEstimateEvidence,cm:f64)->bool{
    e.valid_fit_ratio>=0.85 && e.neighborhood_ratio>=0.8 &&
    e.confidence_interval_cm.is_some_and(|(lo,hi)|lo<=hi && (hi-lo)/cm<=0.12)
}

pub(super) fn estimate(exp:&Experiment,profile:TargetGameProfile,base:f64,mut out:SensRecommendation,cancel:&AtomicBool)->SensRecommendation {
    if exp.calibration{return out.stop(("疑似加速、实测不可靠或与配置冲突，请先校准灵敏度。","Check calibration first. Acceleration, unreliable measurements or a settings mismatch detected."))}
    if exp.mixed || exp.runs.iter().any(|r|r.scenario_name.trim().is_empty()){
        return out.stop(("请限定同一场景、DPI、FOV 和灵敏度比例后重测。","Retest with one scenario, DPI, FOV and scale."))
    }
    let ids:Vec<Vec<_>>=exp.scored.iter().map(|step|step.iter().copied().filter(|&i|eligible(&exp.runs[i],profile)).collect()).collect();
    let qualified:Vec<_>=ids.iter().enumerate().filter(|(_,step)|step.len()>=2 && Mask::common(&exp.runs,std::slice::from_ref(step),profile,false).is_some()).map(|(i,_)|i).collect();
    out.evidence.eligible_buckets=qualified.len();
    if qualified.len()<3{
        if !qualified.is_empty(){
            out.next_probe_cm=super::math::next_probe(&qualified.iter().map(|&i|exp.buckets[i].clone()).collect::<Vec<_>>(),profile,base);
        }
        out.allow_practice = true;
        return out.stop(MORE)
    }
    let planned = exp.planned.iter().copied().collect::<Option<Vec<_>>>()
        .filter(|steps| steps.len() == 5 && steps.iter().all(|i| qualified.contains(i)))
        .map(|mut steps| { steps.sort_unstable(); steps });
    let steps = planned.as_ref().unwrap_or(&qualified);
    let cm:Vec<_>=steps.iter().map(|&i|exp.buckets[i].cm_per_360).collect();
    let complete = planned.as_ref().map_or_else(Vec::new, |steps| passes(exp, &ids, steps).0);
    let (blocks, confirmation) = if let Some((blocks, confirm)) = balanced_training(&complete) {
        out.evidence.effective_blocks = blocks.len();
        (blocks, Some(confirm))
    } else if !complete.is_empty() {
        // Still provide a candidate using equally represented visits/passes,
        // not a single pooled estimate that lets a long visit dominate.
        out.evidence.effective_blocks = complete.len();
        (complete.into_iter().map(|(_, block)| block).collect(), None)
    } else {
        (vec![steps.iter().map(|&i|ids[i].clone()).collect()], None)
    };
    let training:Vec<Vec<_>>=(0..cm.len()).map(|j|blocks.iter().flat_map(|b|b[j].iter().copied()).collect()).collect();
    out.evidence.scored_runs=training.iter().map(Vec::len).sum();
    let Some(mask)=Mask::common(&exp.runs,&training,profile,false) else{return out.stop(MORE)};
    out.evidence.mask=Some(mask);
    out.evidence.observed_range_cm=Some((cm[0],cm[cm.len()-1]));
    let data=Dataset{runs:&exp.runs,cm,blocks,mask,base};
    for (j,ids) in training.iter().enumerate(){
        if mask.conflict(data.runs,ids) && (data.blocks.len()==1 || data.blocks.iter().filter(|b|mask.conflict(data.runs,&b[j])).count()>=2){
            return out.stop(CONFLICT)
        }
    }
    let Some(losses)=data.blocks.iter().map(|b|data.losses(b,mask)).collect::<Option<Vec<_>>>() else{return out.stop(MORE)};
    let all:Vec<_>=(0..losses.len()).collect();
    let Some(points)=data.points(&losses,&all,None) else{return out.stop(MORE)};
    let Some(model)=fit(&points,base) else{return out.stop(("未观察到稳定的内部单谷，请复测两侧档位。","No single interior minimum. Repeat both sides."))};
    if mask.angles[0] && training.iter().flatten().any(|&i|exp.runs[i].events[0]!=exp.runs[i].strict_events){
        let strict_fit=Mask::common(data.runs,&training,profile,true).and_then(|m|{
            let rows=data.blocks.iter().map(|b|data.losses(b,m)).collect::<Option<Vec<_>>>()?;
            data.fit_sample(&rows,&all)
        });
        if strict_fit.is_none_or(|f|reversed(model.cm,f.cm,base) || f.best!=model.best){return out.stop(CONFLICT)}
    }
    out.evidence.status=SensEstimateStatus::Candidate;
    out.next_probe_cm=Some(data.cm[model.best]);
    out.reason=RETEST;
    let Some(confirm)=confirmation else{
        out.allow_practice = true;
        return out
    };
    if training.iter().any(|s|s.len()<6){return out}
    let Some(baseline)=data.cm.iter().position(|&cm|within(cm,base)) else{return out.stop(MORE)};
    if data.guard(baseline,model.best){
        return out.stop(("多组官方表现、命中吞吐或在靶率下降，请先复测。","Repeated score, hit rate or on-target declines. Retest first."))
    }
    let held=data.losses(&confirm,mask).and_then(|row|{
        let pts=data.cm.iter().zip(row).map(|(&cm,y)|Point::new(cm,&[y],1)).collect::<Option<Vec<_>>>()?;
        fit(&pts,base)
    });
    if held.is_none_or(|f|f.best!=model.best || reversed(model.cm,f.cm,base) || f.cm<=model.neighbors.0 || f.cm>=model.neighbors.1){
        return out.stop(("独立确认组未支持同一谷底，请复测。","The held-out pass did not confirm this neighborhood."))
    }
    if !data.validate(&losses,model,&mut out.evidence,cancel){return out.stop(UNSTABLE)}
    let paired:Vec<_>=losses.iter().map(|row|row[baseline]-row[model.best]).collect();
    let delta=(1.4826*mad(&paired).unwrap_or_default()/(paired.len() as f64).sqrt()).max(0.03);
    let band=model.band(delta);
    if band.0>=band.1 || out.evidence.confidence_interval_cm.is_none_or(|(lo,hi)|lo<band.0 || hi>band.1)
        || points[0].loss.min(points[points.len()-1].loss)-points[model.best].loss<=delta {
        return out.stop(UNSTABLE)
    }
    out.evidence.status=SensEstimateStatus::Confirmed;
    out.next_probe_cm=None;
    out.hero=SensHeroViewModel{has_sweet_spot:true,optimal_cm:Some(model.cm),recommended_band_cm:Some(band)};
    out.curve=Some(SensCurveModel{
        measured:points.iter().map(|p|(p.cm,p.loss)).collect(),
        line:(0..48).map(|i|{let cm=model.neighbors.0+(model.neighbors.1-model.neighbors.0)*i as f64/47.0;(cm,model.value(cm))}).collect(),
    });
    out.reason=if (band.0..=band.1).contains(&base) || median(&paired).is_some_and(|x|x<=delta){
        ("当前值已在稳定范围内，无需微调。","Current setting is within the stable range. No fine adjustment needed.")
    }else{("独立确认组支持该区间，仅适用于本轮条件。","Confirmed under the conditions of this round only.")};
    out
}
