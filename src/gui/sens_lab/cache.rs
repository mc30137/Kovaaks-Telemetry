//! A single owned receiver per selection prevents stale results from being displayed.
use std::sync::{Arc,atomic::{AtomicBool,Ordering},mpsc};
use super::{confidence::{estimate,SensRecommendation},experiment::Experiment,TargetGameProfile};
use eframe::egui;

pub(super) fn selection_window(now: u64, starts: impl Iterator<Item = u64>) -> std::ops::Range<u64> {
    starts.fold(0..u64::MAX, |mut range, start| {
        if start <= now {
            range.start = range.start.max(start);
        } else {
            range.end = range.end.min(start);
        }
        range
    })
}

#[derive(PartialEq)]
pub(super) struct Key{
    pub generation:u64,
    pub round:Option<u64>,
    pub scenario:String,
    pub base:f64,
    pub profile:TargetGameProfile,
    pub versions:(u8,u8),
    pub gear_changed:bool,
}

pub(super) struct Cache{
    pub key:Key,
    pub scenarios: std::collections::BTreeMap<String, usize>,
    pub calibration: super::cards::Calibration,
    pub weakest_octant: String,
    pub practice: super::guide::Progress,
    pub window: std::ops::Range<u64>,
    pub exp:Arc<Experiment>,
    pub recommendation:SensRecommendation,
    receiver:Option<mpsc::Receiver<SensRecommendation>>,
    cancel:Arc<AtomicBool>,
}

impl Drop for Cache{
    fn drop(&mut self){self.cancel.store(true,Ordering::Relaxed);}
}

impl Cache{
    pub fn start(
        key: Key, runs: &[&super::CachedSensRun], targets: &[f64], ctx: &egui::Context,
        scenarios: std::collections::BTreeMap<String, usize>, window: std::ops::Range<u64>,
    ) -> Self {
        let calibration = super::cards::summarize_calibration(runs);
        let exp = Experiment::new(runs, key.round.map(|_|targets));
        let practice = super::guide::Progress::new(&exp, key.profile);
        let scored: Vec<_> = exp.scored.iter().flatten().map(|&i| &exp.runs[i]).collect();
        let weakest_octant = super::summarize_weakest_octant(&scored);
        let cancel=Arc::new(AtomicBool::new(false));
        let exp=Arc::new(exp);
        let mut recommendation=SensRecommendation::pending(&exp,targets,key.profile);
        let mut receiver=None;
        if key.gear_changed{
            recommendation.reason=("本轮外设已变更，请重新开始实验。","Gear changed. Start a new round.");
        }else if exp.buckets.len()<3 || exp.mixed || exp.calibration {
            // No regression or resampling is possible. Show progress immediately.
            recommendation=estimate(&exp,key.profile,key.base,recommendation,&cancel);
        }else{
            let (tx,rx)=mpsc::channel();
            let data=exp.clone();
            let stop=cancel.clone();
            let ctx=ctx.clone();
            let profile=key.profile;
            let base=key.base;
            let pending=SensRecommendation{progress:recommendation.progress.clone(),..Default::default()};
            if std::thread::Builder::new().name("senslab-fit".into()).spawn(move||{
                let result=estimate(&data,profile,base,pending,&stop);
                if !stop.load(Ordering::Relaxed) && tx.send(result).is_ok(){ctx.request_repaint();}
            }).is_ok(){receiver=Some(rx);}
            else{recommendation.reason=("计算线程启动失败，请重试。","Unable to start analysis. Retry.");}
        }
        Self{key,exp,recommendation,receiver,cancel,scenarios,calibration,weakest_octant,practice,window}
    }

    pub fn poll(&mut self,ctx:&egui::Context){
        if let Some(rx)=&self.receiver{
            match rx.try_recv(){
                Ok(result)=>self.recommendation=result,
                Err(mpsc::TryRecvError::Empty)=>{ctx.request_repaint_after(std::time::Duration::from_millis(100));return}
                Err(mpsc::TryRecvError::Disconnected)=>self.recommendation.reason=("计算中断，请重试。","Analysis interrupted. Retry."),
            }
            self.receiver=None;
        }
    }
}
