//! A comparison has one fixed denominator. No score or PB enters these functions.
use super::{CachedSensRun, TargetGameProfile};
use crate::diagnosis::stats::median;

// F M D J A G E R T K. A is split equally over the supported angle segments.
const F:usize=0;
const M:usize=1;
const A:usize=4;
const G:usize=5;
const E:usize=6;
const T:usize=8;

fn weights(p:TargetGameProfile)->[u8;10]{
    match p {
        TargetGameProfile::TacticalFlick=>[30,20,10,15,25,0,0,0,0,0],
        TargetGameProfile::HybridArena=>[15,10,5,10,10,15,10,10,10,5],
        TargetGameProfile::PureTracking=>[0,0,0,10,0,25,25,20,20,0],
    }
}

fn terms(r:&CachedSensRun)->[Option<f64>;10] {
    let click=r.has_click_data();
    let track=r.tracking_applicable;
    let rev=r.tracking_reversal_ms;
    [
        click.then_some((1.15*r.overshoot_pct+0.85*r.undershoot_pct)/100.0),
        (click && r.micro_corr_ms>0.0).then_some(r.micro_corr_ms/150.0),
        click.then_some(r.click_drift_norm/0.15),
        Some(r.tremor_8_25hz_ratio/0.12),
        None,
        r.tracking_gain_mean.filter(|g|track && *g>=0.0).map(|g|(g-1.0).abs()/0.25),
        track.then_some(r.tracking_rmse_deg/3.5),
        (track && rev>0.0).then_some(((rev-140.0)/140.0).max(0.0)),
        r.tot.filter(|t|track && (0.0..=100.0).contains(t)).map(|t|1.0-t/100.0),
        r.overkill.filter(|_|!r.is_beam_tracking).map(|ms|ms/150.0),
    ].map(|v|v.filter(|x|x.is_finite() && *x>=0.0).map(|x|x.min(2.5)))
}

fn gains(r:&CachedSensRun,strict:bool)->[Option<f64>;3]{
    if r.is_beam_tracking {return [None;3]}
    [if strict {r.strict_micro}else{r.gain_micro_under_3deg},r.gain_wrist_3_to_18deg,r.gain_arm_over_18deg]
}

pub(super) fn eligible(r:&CachedSensRun,profile:TargetGameProfile)->bool{
    let t=terms(r);
    let click=t[F].is_some() && t[M].is_some();
    let track=t[G].is_some() && t[E].is_some() && t[T].is_some();
    match profile{
        TargetGameProfile::TacticalFlick=>click,
        TargetGameProfile::HybridArena=>click || track,
        TargetGameProfile::PureTracking=>track,
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) struct Mask {
    weights:[u8;10],
    pub angles:[bool;3],
    strict:bool,
}

impl Mask{
    pub fn common(runs:&[CachedSensRun],steps:&[Vec<usize>],p:TargetGameProfile,strict:bool)->Option<Self>{
        let mut w=weights(p);
        let mut angles=[w[A]!=0;3];
        for ids in steps{
            let mut count=[0;10];
            let mut samples=[0;3];
            let mut events=[0;3];
            for &i in ids{
                let r=&runs[i];
                for (n,t) in count.iter_mut().zip(terms(r)){*n+=usize::from(t.is_some());}
                for (k,g) in gains(r,strict).iter().enumerate(){
                    if g.is_some(){
                        samples[k]+=1;
                        events[k]+=if k==0 && strict{r.strict_events}else{r.events[k]};
                    }
                }
            }
            for k in 0..3 {angles[k]&=samples[k]>=3 && events[k]>=[20,30,15][k];}
            for k in 0..10{
                if k!=A && count[k]<2 { w[k]=0; }
            }
        }
        if !angles.contains(&true){w[A]=0;}
        let click=w[F]>0 && w[M]>0;
        let track=w[G]>0 && w[E]>0 && w[T]>0;
        if w.iter().sum::<u8>()<75 || !p.has_evidence(click,track){return None}
        Some(Self{weights:w,angles,strict})
    }

    /// Fixed component medians allow sparse angle events without imputing absent runs.
    pub fn evaluate(&self,runs:&[CachedSensRun],ids:&[usize])->Option<f64>{
        let mut cols:[Vec<f64>;10]=Default::default();
        let mut angles:[Vec<f64>;3]=Default::default();
        for &i in ids {
            for (col,x) in cols.iter_mut().zip(terms(&runs[i])) {col.extend(x);}
            for (col,g) in angles.iter_mut().zip(gains(&runs[i],self.strict)){
                col.extend(g.map(|x|((x-1.0).abs()/0.20).min(2.5)));
            }
        }
        let mut sum=0.0;
        for (k,&w) in self.weights.iter().enumerate(){
            if w==0{continue}
            let x=if k==A{
                let mut a=0.0;
                for (j,col) in angles.iter().enumerate(){
                    if self.angles[j]{a+=median(col)?;}
                }
                a/self.angles.iter().filter(|&&x|x).count() as f64
            }else{median(&cols[k])?};
            sum+=w as f64*x;
        }
        Some(sum/self.weights.iter().sum::<u8>() as f64)
    }

    pub fn conflict(&self,runs:&[CachedSensRun],ids:&[usize])->bool{
        let mut supported=Vec::new();
        for k in 0..3{
            if self.angles[k] {
                let values:Vec<_>=ids.iter().filter_map(|&i|gains(&runs[i],self.strict)[k]).collect();
                supported.extend(median(&values));
            }
        }
        supported.iter().any(|&g|g>1.0) && supported.iter().any(|&g|g<1.0)
            && supported.iter().copied().fold(0.0,f64::max)-supported.iter().copied().fold(f64::INFINITY,f64::min)>=0.12
    }
}
