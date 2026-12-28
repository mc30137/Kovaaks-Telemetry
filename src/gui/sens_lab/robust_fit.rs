//! Bounded-influence regression in x = ln(cm / base).
use super::math::solve_3x3;
use crate::diagnosis::stats::{mad,median};

#[derive(Clone,Copy,Debug)]
pub(super) struct Point {
    pub cm:f64,
    pub loss:f64,
    weight:f64,
}

impl Point {
    pub fn new(cm:f64,values:&[f64],n:usize)->Option<Self>{
        let loss=median(values)?;
        let scale=1.4826*mad(values)?;
        Some(Self{cm,loss,weight:(n as f64).sqrt().min(3.0)/(scale*scale+0.0025)})
    }
}

#[derive(Clone,Copy,Debug)]
pub(super) struct Fit{
    pub best:usize,
    pub cm:f64,
    pub neighbors:(f64,f64),
    pub a:f64,
    min:f64,
}

impl Fit{
    pub fn value(self,cm:f64)->f64{self.min+self.a*(cm/self.cm).ln().powi(2)}
    pub fn band(self,delta:f64)->(f64,f64){
        let factor=(delta/self.a).sqrt().exp();
        ((self.cm/factor).max(self.neighbors.0),(self.cm*factor).min(self.neighbors.1))
    }
}

pub(super) fn fit(points:&[Point],base:f64)->Option<Fit>{
    if points.len()<3 || !base.is_finite() || base<=0.0 ||
       points.iter().any(|p|!p.cm.is_finite() || p.cm<=1.0 || p.cm>=250.0 || !p.loss.is_finite() || p.weight<=0.0) ||
       !points.windows(2).all(|w|w[0].cm<w[1].cm){return None}
    let best=(0..points.len()).min_by(|&i,&j|points[i].loss.total_cmp(&points[j].loss))?;
    if best==0 || best+1==points.len() ||
        points[..=best].windows(2).any(|w|w[0].loss<w[1].loss) ||
        points[best..].windows(2).any(|w|w[0].loss>w[1].loss) ||
        points[best-1].loss.min(points[best+1].loss)-points[best].loss<=1e-8{return None}

    let cap=4.0*points.iter().map(|p|p.weight).fold(f64::INFINITY,f64::min);
    let rows:Vec<_>=points.iter().map(|p|{
        let x=(p.cm/base).ln();
        ([x*x,x,1.0],p.loss,p.weight.min(cap))
    }).collect();
    let mut beta=[0.0;3];
    let mut influence=vec![1.0;rows.len()];
    for _ in 0..10 {
        let mut lhs=[[0.0;3];3];
        let mut rhs=[0.0;3];
        for (&(x,y,weight),&factor) in rows.iter().zip(&influence){
            let w=weight*factor;
            for i in 0..3{
                rhs[i]+=w*x[i]*y;
                for j in 0..3 {lhs[i][j]+=w*x[i]*x[j];}
            }
        }
        let next=solve_3x3(lhs,rhs)?;
        let converged=(0..3).all(|i|(next[i]-beta[i]).abs()<1e-10);
        beta=next;
        if converged{break}
        let residuals:Vec<_>=rows.iter().map(|(x,y,_)|x[0]*beta[0]+x[1]*beta[1]+beta[2]-y).collect();
        let cutoff=1.345*(1.4826*mad(&residuals)?).max(0.05);
        for (f,r) in influence.iter_mut().zip(residuals){*f=cutoff/r.abs().max(cutoff);}
    }
    let [a,b,d]=beta;
    if a<=1e-4{return None}
    let cm=base*(-b/(2.0*a)).exp();
    let neighbors=(points[best-1].cm,points[best+1].cm);
    let min=d-b*b/(4.0*a);
    (neighbors.0<cm && cm<neighbors.1 && min.is_finite()).then_some(Fit{best,cm,neighbors,a,min})
}
