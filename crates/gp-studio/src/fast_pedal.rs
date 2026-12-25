//! Gain-staged, low-latency realtime models for the heavy drive/distortion
//! pedals. They keep the Pack ABI's normalized control order, so saved presets
//! and the native Pack UI stay valid. The original DLLs remain the reference
//! for the light effects (delays, reverbs, modulation, compressors, gate).

use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirtKind {
    Ds1, BluesBreaker, Rat, Muff, Ts808, BluesDriver, Od3,
    Plumes, Odr, Centaur, Timmy, JanRay,
}

impl DirtKind {
    pub fn for_stem(stem: &str) -> Option<Self> {
        Some(match stem {
            "Ds1DSP" => Self::Ds1,
            "BluesBreakerDSP" => Self::BluesBreaker,
            "RatDSP" => Self::Rat,
            "MuffDSP" => Self::Muff,
            "Ts808DSP" => Self::Ts808,
            "BluesDriverDSP" => Self::BluesDriver,
            "Od3DSP" => Self::Od3,
            "PlumesDSP" => Self::Plumes,
            "OdrDSP" => Self::Odr,
            "CentaurDSP" => Self::Centaur,
            "TimmyDSP" => Self::Timmy,
            "JanRayDSP" => Self::JanRay,
            _ => return None,
        })
    }
}

fn exp_map(n: f32, lo: f32, hi: f32) -> f32 { lo * (hi / lo).powf(n.clamp(0.0, 1.0)) }
#[derive(Clone, Copy)]
struct Knobs { gain: f32, tone: f32, level: f32, mode: f32, aux1: f32, mix: f32 }

impl Knobs {
    fn read(roles: &[String], controls: &[f32], kind: DirtKind) -> Self {
        let get = |role: &str, fallback: f32| roles.iter().position(|r| r == role)
            .and_then(|i| controls.get(i).copied()).unwrap_or(fallback).clamp(0.0, 1.0);
        let gain = get("gain", 0.5); let tone = get("tone", 0.5);
        let aux1 = get("aux1", 0.5); let aux2 = get("aux2", 0.5);
        let mode = get("mode", get("sw1", 0.0)); let mix = get("mix", 0.5);
        match kind {
            DirtKind::Timmy | DirtKind::JanRay => Self { gain, tone, level: aux2, mode, aux1, mix },
            _ => Self { gain, tone, level: aux1, mode, aux1, mix },
        }
    }
}

#[derive(Clone, Copy)]
struct Coeff { b0:f32,b1:f32,b2:f32,a1:f32,a2:f32 }
impl Coeff {
    const IDENTITY: Self = Self { b0:1.0,b1:0.0,b2:0.0,a1:0.0,a2:0.0 };
    fn lowpass(fc:f32,q:f32,sr:f32)->Self {
        let w=TAU*(fc.clamp(20.0,sr*0.45)/sr); let (s,c)=(w.sin(),w.cos()); let alpha=s/(2.0*q.max(0.1));
        let a0=1.0+alpha;
        Self { b0:(1.0-c)*0.5/a0,b1:(1.0-c)/a0,b2:(1.0-c)*0.5/a0,a1:-2.0*c/a0,a2:(1.0-alpha)/a0 }
    }
    fn highpass(fc:f32,q:f32,sr:f32)->Self {
        let w=TAU*(fc.clamp(20.0,sr*0.45)/sr); let (s,c)=(w.sin(),w.cos()); let alpha=s/(2.0*q.max(0.1));
        let a0=1.0+alpha;
        Self { b0:(1.0+c)*0.5/a0,b1:-(1.0+c)/a0,b2:(1.0+c)*0.5/a0,a1:-2.0*c/a0,a2:(1.0-alpha)/a0 }
    }
    fn peak(fc:f32,q:f32,gain_db:f32,sr:f32)->Self {
        let a=10.0f32.powf(gain_db.clamp(-18.0,18.0)/40.0);
        let w=TAU*(fc.clamp(20.0,sr*0.45)/sr); let (s,c)=(w.sin(),w.cos()); let alpha=s/(2.0*q.max(0.1));
        let a0=1.0+alpha/a;
        Self { b0:(1.0+alpha*a)/a0,b1:-2.0*c/a0,b2:(1.0-alpha*a)/a0,a1:-2.0*c/a0,a2:(1.0-alpha/a)/a0 }
    }
}
#[derive(Clone,Copy,Default)]
struct FilterState { z1:f32,z2:f32 }
impl FilterState {
    #[inline] fn process(&mut self,x:f32,c:Coeff)->f32 {
        let y=c.b0*x+self.z1; if !y.is_finite() { self.z1=0.0;self.z2=0.0;return 0.0; }
        self.z1=c.b1*x-c.a1*y+self.z2; self.z2=c.b2*x-c.a2*y; y
    }
}

#[derive(Clone,Copy)]
struct Cfg {
    kind: DirtKind,
    a:f32, b:f32, bias:f32, dry:f32, mode:i32,
    /// Automatic drive compensation: low drive passes at roughly unity while
    /// high drive converges on a fixed headroom ceiling instead of becoming a
    /// disguised volume knob. The user's Level knob scales that calibrated
    /// output separately (0..1 -> 0..110%).
    norm:f32,
    pre:Coeff, f1:Coeff, f2:Coeff, out_gain:f32, dc_r:f32,
}

impl Cfg {
    fn new(kind:DirtKind,k:Knobs,sr:f32)->Self {
        let mut cfg=Self { kind,a:1.0,b:1.0,bias:0.0,dry:0.0,mode:0,norm:1.0,pre:Coeff::IDENTITY,f1:Coeff::IDENTITY,f2:Coeff::IDENTITY,out_gain:1.1*k.level,dc_r:(-TAU*12.0/sr).exp() };
        match kind {
            DirtKind::Ds1 => {
                cfg.a=exp_map(k.gain,1.15,360.0);
                cfg.pre=Coeff::highpass(70.0,0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,420.0,10500.0),0.82,sr);
                cfg.f2=Coeff::peak(1150.0,0.75,(k.tone-0.5)*3.0,sr);
                cfg.out_gain*=0.96;
            }
            DirtKind::BluesBreaker => {
                cfg.a=exp_map(k.gain,1.25,170.0);
                cfg.pre=Coeff::highpass(70.0,0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,1000.0,10500.0),0.62,sr);
                cfg.f2=Coeff::peak(600.0,0.7,1.5,sr);
                cfg.out_gain*=1.10;
            }
            DirtKind::BluesDriver => {
                cfg.a=exp_map(k.gain,1.25,260.0);
                cfg.pre=Coeff::highpass(65.0,0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,950.0,12500.0),0.68,sr);
                cfg.f2=Coeff::peak(780.0,0.8,2.2,sr);
            }
            DirtKind::Od3 => {
                cfg.a=exp_map(k.gain,1.2,230.0);
                cfg.pre=Coeff::highpass(65.0,0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,1050.0,11000.0),0.72,sr);
                cfg.f2=Coeff::peak(720.0,0.75,2.8,sr);
            }
            DirtKind::Ts808 => {
                cfg.a=exp_map(k.gain,1.45,280.0);
                cfg.pre=Coeff::peak(720.0,0.9,6.0,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,850.0,5600.0),0.86,sr);
                cfg.f2=Coeff::highpass(75.0,0.707,sr);
                cfg.out_gain*=0.92;
            }
            DirtKind::Odr => {
                cfg.a=exp_map(k.gain,1.2,270.0);
                cfg.pre=Coeff::highpass(if k.mode>0.5 {140.0} else {65.0},0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,1350.0,9500.0),0.7,sr);
                cfg.f2=Coeff::peak(680.0,0.78,3.5,sr);
            }
            DirtKind::Rat => {
                cfg.a=exp_map(k.gain,1.3,620.0);
                cfg.pre=Coeff::highpass(60.0,0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,330.0,8800.0),0.9,sr);
                cfg.f2=Coeff::peak(3200.0,0.8,(k.tone-0.5)*4.0,sr);
                cfg.out_gain*=0.92;
            }
            DirtKind::Muff => {
                cfg.a=exp_map(k.gain,1.0,12.0);
                cfg.b=exp_map(k.gain,0.7,12.0);
                cfg.pre=Coeff::highpass(45.0,0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,520.0,13500.0),0.76,sr);
                cfg.f2=Coeff::peak(900.0,0.78,-8.0*4.0*k.tone*(1.0-k.tone),sr);
                cfg.out_gain*=1.0;
            }
            DirtKind::Plumes => {
                cfg.mode=(k.mode*2.0).round() as i32;
                cfg.a=match cfg.mode {1=>exp_map(k.gain,1.15,14.0),_=>exp_map(k.gain,1.35,240.0)};
                cfg.pre=Coeff::highpass(if cfg.mode==1 {45.0} else {85.0},0.707,sr);
                cfg.f1=Coeff::lowpass(exp_map(k.tone,1000.0,14500.0),0.75,sr);
                cfg.f2=Coeff::peak(1800.0,0.75,(k.tone-0.5)*5.0,sr);
                cfg.out_gain*=0.92;
            }
            DirtKind::Centaur => {
                cfg.a=exp_map(k.gain,1.1,115.0);
                cfg.dry=0.44-0.16*k.gain;
                cfg.pre=Coeff::highpass(55.0,0.707,sr);
                cfg.f1=Coeff::peak(2700.0,0.68,(k.tone-0.5)*14.0,sr);
                cfg.f2=Coeff::highpass(60.0,0.707,sr);
                cfg.out_gain*=1.28;
            }
            DirtKind::Timmy => {
                cfg.a=exp_map(k.gain,1.15,165.0);
                cfg.mode=(k.mode*2.0).round() as i32;
                cfg.pre=Coeff::highpass(50.0,0.707,sr);
                cfg.f1=Coeff::peak(145.0,0.68,(k.aux1-0.5)*16.0,sr);
                cfg.f2=Coeff::peak(3400.0,0.68,(k.tone-0.5)*16.0,sr);
            }
            DirtKind::JanRay => {
                cfg.a=exp_map(k.gain,1.1,150.0)*(0.72+0.64*k.mix);
                cfg.bias=(k.mix-0.5)*0.34;
                cfg.pre=Coeff::highpass(55.0,0.707,sr);
                cfg.f1=Coeff::peak(125.0,0.68,(k.aux1-0.5)*15.0,sr);
                cfg.f2=Coeff::peak(3200.0,0.68,(k.tone-0.5)*15.0,sr);
            }
        }
        cfg.norm = match (kind, cfg.mode) {
            // A linear clean-boost mode must actually track input amplitude.
            (DirtKind::Plumes, 1) => 1.0,
            // Blend applied below: keep the clean Klon path at full level.
            (DirtKind::Centaur, _) => 1.0,
            // Three cascaded tanh stages already bound the Muff output.
            (DirtKind::Muff, _) => 0.18 + 0.60 / cfg.a,
            _ => 0.19 + 0.75 / cfg.a,
        };
        cfg
    }

    #[inline]
    fn shape(&self,x:f32)->f32 {
        match self.kind {
            DirtKind::Ds1|DirtKind::Rat => (x*self.a).tanh(),
            DirtKind::BluesBreaker => (x*self.a).tanh(),
            DirtKind::BluesDriver => { let z=x*self.a; if z>=0.0 {(z).tanh()} else {-(1.18*(-z)).tanh()/1.02} }
            DirtKind::Od3 => { let z=x*self.a; ((z+0.16*self.a*0.0).tanh()).tanh() }
            DirtKind::Ts808 => (x*self.a+0.22).tanh(),
            DirtKind::Odr => (x*self.a+0.18).tanh() - 0.178,
            DirtKind::Muff => { let y=(x*self.a+0.06).tanh(); let y=(y*self.b).tanh(); (y*1.6).tanh() }
            DirtKind::Plumes => match self.mode {
                0 => { let z=x*self.a; (1.25*z).tanh() },
                1 => x*self.a,
                // Asymmetrical silicon clipping: soft negative knee, rounded
                // positive shoulder. Produces even-order warmth and a lower
                // ceiling than the symmetrical LED voice.
                _ => { let z=x*self.a; if z>=0.0 {0.72*(z*1.25).tanh()} else {0.95*(z*0.82).tanh()} }
            },
            DirtKind::Centaur => { let wet=(x*self.a+0.08).tanh(); wet*(0.19+0.75/self.a)*(1.0-self.dry)+x*self.dry }
            DirtKind::Timmy => { let z=x*self.a; match self.mode {
                0 => (z*1.0).tanh(),
                1 => (z+0.14).tanh()-0.139,
                _ => (z+0.28).tanh()-0.273,
            }}
            DirtKind::JanRay => (x*self.a+self.bias).tanh()-self.bias.tanh(),
        }
    }
}

const OS_TAPS:usize=17;
struct Os4 { prev:f32, primed:bool, hist:[f32;OS_TAPS], pos:usize, coeff:[f32;OS_TAPS] }
impl Os4 {
    fn new()->Self {
        let mut coeff=[0.0f32;OS_TAPS];
        let m=(OS_TAPS-1) as f32*0.5; let fc=0.117; // ~0.47 fs cutoff at the 4x rate
        let mut sum=0.0;
        for k in 0..OS_TAPS {
            let n=k as f32-m;
            let sinc=if n.abs()<1e-6 {1.0} else {(TAU*fc*n).sin()/(TAU*fc*n)};
            let window=0.5-0.5*(TAU*(k as f32)/(OS_TAPS-1) as f32).cos();
            coeff[k]=2.0*fc*sinc*window; sum+=coeff[k];
        }
        for v in &mut coeff { *v/=sum; }
        Self { prev:0.0,primed:false,hist:[0.0;OS_TAPS],pos:0,coeff }
    }
    #[inline]
    fn process(&mut self,x:f32,cfg:&Cfg)->f32 {
        if !x.is_finite(){return 0.0}
        if !self.primed {self.prev=x;self.primed=true;}
        let mut acc=0.0f32;
        for phase in 1..=4 {
            let t=phase as f32*0.25;
            let xi=self.prev+(x-self.prev)*t;
            let y=cfg.shape(xi);
            if y.is_finite() {self.hist[self.pos]=y.clamp(-4.0,4.0);} else {self.hist[self.pos]=0.0;}
            if phase==4 {
                let mut s=0.0f32;
                for k in 0..OS_TAPS { s+=self.coeff[k]*self.hist[(self.pos+OS_TAPS-k)%OS_TAPS]; }
                acc=s;
            }
            self.pos=(self.pos+1)%OS_TAPS;
        }
        self.prev=x; acc
    }
}

struct Channel {
    os:Os4, pre:FilterState, f1:FilterState, f2:FilterState,
    dc_x:f32, dc_y:f32, wet_mix:f32,
}
impl Channel {
    fn new()->Self { Self {os:Os4::new(),pre:FilterState::default(),f1:FilterState::default(),f2:FilterState::default(),dc_x:0.0,dc_y:0.0,wet_mix:0.0} }
    #[inline]
    fn process(&mut self,input:f32,cfg:&Cfg,enabled:bool,sr:f32)->f32 {
        let pre=self.pre.process(input,cfg.pre);
        let shaped=self.os.process(pre,cfg)*cfg.norm;
        let mut y=self.f1.process(shaped,cfg.f1);
        y=self.f2.process(y,cfg.f2);
        // Remove switching DC from asymmetric stages without affecting the input.
        let hp=y-self.dc_x+cfg.dc_r*self.dc_y; self.dc_x=y; self.dc_y=hp;
        let target_gain=if enabled {cfg.out_gain} else {1.0};
        let step=if enabled {1.0/(sr.max(8000.0)*0.004)} else {-1.0/(sr.max(8000.0)*0.004)};
        self.wet_mix=(self.wet_mix+step).clamp(0.0,1.0);
        let wet=hp*target_gain;
        let out=input+(wet-input)*self.wet_mix;
        if out.is_finite(){out.clamp(-1.5,1.5)} else {0.0}
    }
}

pub struct BuiltinDirt { kind:DirtKind, sr:f32, channels:[Channel;2] }
impl BuiltinDirt {
    pub fn new(kind:DirtKind,sr:f32)->Self { Self {kind,sr,channels:[Channel::new(),Channel::new()]} }
    pub fn process_block(&mut self,left:&mut [f32],right:&mut [f32],roles:&[String],controls:&[f32],enabled:bool) {
        let knobs=Knobs::read(roles,controls,self.kind);
        let cfg=Cfg::new(self.kind,knobs,self.sr);
        let frames=left.len().min(right.len());
        for i in 0..frames {
            left[i]=self.channels[0].process(left[i],&cfg,enabled,self.sr);
            right[i]=self.channels[1].process(right[i],&cfg,enabled,self.sr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(kind: DirtKind)->(Vec<String>,Vec<f32>) {
        let s=|v:&str|v.to_string();
        match kind {
            DirtKind::Plumes => (vec![s("gain"),s("tone"),s("aux1"),s("mode")],vec![0.5,0.5,0.5,0.0]),
            DirtKind::Odr => (vec![s("gain"),s("tone"),s("aux1"),s("sw1")],vec![0.5,0.5,0.5,0.0]),
            DirtKind::Timmy => (vec![s("gain"),s("aux1"),s("tone"),s("aux2"),s("mode")],vec![0.5,0.5,0.2,0.5,0.5]),
            DirtKind::JanRay => (vec![s("gain"),s("aux1"),s("tone"),s("aux2"),s("mix")],vec![0.2,0.5,0.5,0.5,0.5]),
            _ => (vec![s("gain"),s("tone"),s("aux1")],vec![0.5,0.5,0.5]),
        }
    }
    fn render(kind:DirtKind,roles:&[String],controls:&[f32],amp:f32,freq:f32)->Vec<f32> {
        let sr=48000.0f32; let mut d=BuiltinDirt::new(kind,sr);
        let mut hist=Vec::new();
        let blocks=200usize;
        for b in 0..blocks {
            let mut l:Vec<f32>=(0..128).map(|j|{let i=b*128+j; amp*(TAU*freq*i as f32/sr).sin()}).collect();
            let mut r=l.clone(); d.process_block(&mut l,&mut r,roles,controls,true);
            if b>=150 {hist.extend_from_slice(&l);}
        }
        hist
    }
    fn mag(x:&[f32],sr:f32,hz:f32)->f64 { let(mut re,mut im)=(0.0f64,0.0f64); for (i,&v) in x.iter().enumerate(){let p=std::f64::consts::TAU*hz as f64*i as f64/sr as f64; re+=v as f64*p.cos(); im+=v as f64*p.sin();} (re*re+im*im).sqrt()*2.0/x.len() as f64 }
    fn rms_db(x:&[f32])->f64 { let r=(x.iter().map(|&v|(v as f64).powi(2)).sum::<f64>()/x.len() as f64).sqrt(); 20.0*r.max(1e-12).log10() }
    fn thd(x:&[f32],freq:f32)->f64 { let h1=mag(x,48000.0,freq); let hs:f64=(2..=10).map(|k|mag(x,48000.0,freq*k as f32).powi(2)).sum::<f64>().sqrt(); 100.0*hs/h1.max(1e-12) }

    const ALL: [DirtKind; 12] = [
        DirtKind::Ds1, DirtKind::BluesBreaker, DirtKind::BluesDriver, DirtKind::Od3,
        DirtKind::Ts808, DirtKind::Odr, DirtKind::Rat, DirtKind::Muff,
        DirtKind::Plumes, DirtKind::Centaur, DirtKind::Timmy, DirtKind::JanRay,
    ];
    fn with(roles: &[String], base: &[f32], role: &str, value: f32, kind: DirtKind) -> Vec<f32> {
        let mut c = base.to_vec();
        if let Some(i) = roles.iter().position(|r| r == role) { c[i] = value; }
        else { c[match kind { DirtKind::Timmy => 3, DirtKind::JanRay => 3, _ => 2 }] = value; }
        c
    }

    #[test]
    fn gain_changes_distortion_more_than_loudness_for_every_model() {
        for kind in ALL {
            let (roles, base) = setup(kind);
            let mid = render(kind, &roles, &with(&roles, &base, "gain", 0.5, kind), 0.07, 225.0);
            let high = render(kind, &roles, &with(&roles, &base, "gain", 1.0, kind), 0.07, 225.0);
            let low = render(kind, &roles, &with(&roles, &base, "gain", 0.25, kind), 0.07, 225.0);
            let (thd_mid, thd_high, thd_low) = (thd(&mid, 225.0), thd(&high, 225.0), thd(&low, 225.0));
            eprintln!("GAIN {kind:?}: low {:.0}% mid {:.0}% high {:.0}% | RMS low {:.1} mid {:.1} high {:.1}", thd_low, thd_mid, thd_high, rms_db(&low), rms_db(&mid), rms_db(&high));
            assert!(thd_high >= 21.0, "{kind:?} at maximum gain must audibly clip: {thd_high:.1}%");
            assert!(thd_high - thd_low >= 12.0, "{kind:?} drive must change the waveform: {thd_low:.1}% -> {thd_high:.1}%");
            assert!(rms_db(&high) <= rms_db(&mid) + 4.1, "{kind:?} high drive became a loudness boost instead of saturation: {:.1} -> {:.1} dB", rms_db(&mid), rms_db(&high));
            assert!(high.iter().all(|x| x.is_finite()));
        }
    }

    #[test]
    fn level_scales_output_without_changing_clipping_character() {
        for kind in ALL {
            let (roles, base) = setup(kind);
            let controls = with(&roles, &base, "gain", 0.82, kind);
            let level_role = if roles.iter().any(|r| r == "aux2") { "aux2" } else { "aux1" };
            let quiet = render(kind, &roles, &with(&roles, &controls, level_role, 0.5, kind), 0.07, 225.0);
            let loud = render(kind, &roles, &with(&roles, &controls, level_role, 1.0, kind), 0.07, 225.0);
            let delta = rms_db(&loud) - rms_db(&quiet);
            let shape_delta = (thd(&loud, 225.0) - thd(&quiet, 225.0)).abs();
            assert!((delta - 6.02).abs() < 0.4, "{kind:?}: doubling Level should add ~6 dB, got {delta:.2}");
            assert!(shape_delta < 0.5, "{kind:?}: Level must not alter distortion, changed {shape_delta:.2} points");
        }
    }

    #[test]
    fn every_model_is_stable_over_extreme_controls_and_rate() {
        for kind in ALL {
            let (roles, base) = setup(kind);
            let mut d = BuiltinDirt::new(kind, 44_100.0);
            for (ci, _) in roles.iter().enumerate() {
                for extreme in [0.0f32, 1.0] {
                    let mut c = base.clone(); c[ci] = extreme;
                    for block in 0..40 {
                        let mut l: Vec<f32> = (0..128).map(|j| { let i = (block*128+j) as f32; 0.2*(TAU*110.0*i/44100.0).sin() }).collect();
                        let mut r = l.clone();
                        d.process_block(&mut l, &mut r, &roles, &c, true);
                        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() <= 1.5001), "{kind:?} produced invalid output at {ci}:{extreme}");
                    }
                }
            }
        }
    }

    #[test]
    fn bypass_fades_back_to_exact_dry_audio() {
        for kind in ALL {
            let (roles, base) = setup(kind);
            let mut d = BuiltinDirt::new(kind, 48_000.0);
            let input: Vec<f32> = (0..128).map(|j| 0.1*(TAU*225.0*j as f32/48000.0).sin()).collect();
            let mut l = input.clone(); let mut r = input.clone();
            d.process_block(&mut l, &mut r, &roles, &base, true);
            for _ in 0..4 { l.copy_from_slice(&input); r.copy_from_slice(&input); d.process_block(&mut l, &mut r, &roles, &base, false); }
            assert_eq!(l, input, "{kind:?} bypass should leave input bit-identical after the short ramp");
            assert_eq!(r, input);
        }
    }

    #[test]
    fn plumes_three_voices_are_distinct_and_clean_boost_stays_linear() {
        let (roles, base) = setup(DirtKind::Plumes);
        let voice = |mode: f32| { let mut c = with(&roles, &base, "gain", 0.85, DirtKind::Plumes); c = with(&roles, &c, "mode", mode, DirtKind::Plumes); render(DirtKind::Plumes, &roles, &c, 0.07, 225.0) };
        let led = voice(0.0);
        let clean = voice(0.5);
        let silicon = voice(1.0);
        eprintln!("PLUMES voices THD: led {:.1}% clean {:.2}% silicon {:.1}%", thd(&led,225.0), thd(&clean,225.0), thd(&silicon,225.0));
        assert!(thd(&clean, 225.0) < 1.0, "clean boost voice must not clip at nominal input");
        assert!(thd(&led, 225.0) > 20.0 && thd(&silicon, 225.0) > 20.0);
        let difference: Vec<f32> = led.iter().zip(&silicon).map(|(a,b)| a-b).collect();
        assert!(rms_db(&difference) > rms_db(&led) - 20.0, "LED and silicon modes must sound different");
    }

    #[test]
    fn chromatic_tuner_shows_pitch_instead_of_silently_muting() {
        let Some(root) = crate::pedalhost::default_chain_dir() else { return };
        let Some(def) = crate::pedalhost::scan_packs(&root).into_iter().find(|p| p.stem == "TunerDSP") else { return };
        let defaults: Vec<f32> = def.controls.iter().map(|c| c.default_norm).collect();
        let mut unit = crate::pedalhost::PedalUnit::load(def.dll.as_ref().unwrap(), 48_000, 16_384, &defaults).expect("tuner");
        let mut last_peak = 0.0f32;
        for b in 0..360usize {
            let mut l: Vec<f32> = (0..128).map(|j| { let i=b*128+j; 0.07*(TAU*440.0*i as f32/48_000.0).sin() }).collect();
            let mut r=l.clone(); unit.process_block(&mut l,&mut r,None);
            last_peak=l.iter().fold(0.0f32,|a,&x|a.max(x.abs()));
        }
        let d = unit.read_display().expect("native tuner exposes ABI v2 display");
        eprintln!("TUNER display: text={} sub={} hz={} cents={} valid={} muted={} in_tune={} peak={last_peak}",d.text,d.subtext,d.hz,d.cents,d.valid,d.muted,d.in_tune);
        assert!(d.valid && d.muted, "active tuner analyses input and mutes the speaker path");
        assert_eq!(d.text, "A4");
        assert!((d.hz - 440.0).abs() < 3.0, "detected frequency {}", d.hz);
        assert!(d.cents.abs() < 8.0, "detected cents {}", d.cents);
        assert!(last_peak < 0.002, "tuner mute must suppress full-scale note during tuning, got {last_peak}");
        unit.set_control("sw1", 1.0);
        for _ in 0..60 { let mut l: Vec<f32> = (0..128).map(|j| 0.07*(TAU*440.0*j as f32/48_000.0).sin()).collect(); let mut r=l.clone(); unit.process_block(&mut l,&mut r,None); last_peak=l.iter().fold(0.0f32,|a,&x|a.max(x.abs())); }
        assert!(last_peak > 0.06, "thru option must restore monitoring, got {last_peak}");
    }
    #[test]
    #[ignore = "manual realtime budget benchmark; run with cargo test --release ... --ignored --nocapture"]
    fn manual_realtime_cpu_budget() {
        let sr=48_000.0f32;
        let frame_budget_ms=128.0/sr*1000.0;
        let mut l=[0.0f32;128]; let mut r=[0.0f32;128];
        for kind in ALL {
            let (roles,base)=setup(kind); let gain=with(&roles,&base,"gain",0.75,kind);
            let mut d=BuiltinDirt::new(kind,sr); let mut l=[0.0f32;128]; let mut r=[0.0f32;128];
            for b in 0..100 { for j in 0..128 { l[j]=0.07*(TAU*225.0*(b*128+j) as f32/sr).sin(); } r=l; d.process_block(&mut l,&mut r,&roles,&gain,true); }
            let mut samples=Vec::with_capacity(1200);
            for b in 0..1200 { for j in 0..128 { l[j]=0.07*(TAU*225.0*(b*128+j) as f32/sr).sin(); } r=l; let t=std::time::Instant::now(); d.process_block(&mut l,&mut r,&roles,&gain,true); samples.push(t.elapsed().as_secs_f64()*1000.0); }
            samples.sort_by(|a,b|a.partial_cmp(b).unwrap()); let mean=samples.iter().sum::<f64>()/samples.len() as f64; let p95=samples[(samples.len() as f64*0.95) as usize]; let max=*samples.last().unwrap();
            eprintln!("FASTCPU {kind:?} mean {mean:.4} ms p95 {p95:.4} ms max {max:.4} ms = {:.2}% of 128-frame budget",mean/frame_budget_ms as f64*100.0);
        }
        let Some(root)=crate::pedalhost::default_chain_dir() else{return}; let packs=crate::pedalhost::scan_packs(&root);
        let load=|stem:&str,controls:&[f32]| { let def=packs.iter().find(|p|p.stem==stem).unwrap(); crate::pedalhost::PedalUnit::load(def.dll.as_ref().unwrap(),48_000,16_384,controls).unwrap() };
        let mut ares=load("ArrowsDSP",&[0.55]); let mut bb=load("BluesBreakerDSP",&[0.674,0.5,0.96]); let mut ds=load("Ds1DSP",&[0.959,0.657,0.834]);
        for b in 0..100 { for j in 0..128 { l[j]=0.07*(TAU*225.0*(b*128+j) as f32/sr).sin(); } r=l; ares.process_block(&mut l,&mut r,None); bb.process_block(&mut l,&mut r,None); ds.process_block(&mut l,&mut r,None); }
        let mut samples=Vec::with_capacity(1200);
        for b in 0..1200 { for j in 0..128 { l[j]=0.07*(TAU*225.0*(b*128+j) as f32/sr).sin(); } r=l; let t=std::time::Instant::now(); ares.process_block(&mut l,&mut r,None); bb.process_block(&mut l,&mut r,None); ds.process_block(&mut l,&mut r,None); samples.push(t.elapsed().as_secs_f64()*1000.0); }
        samples.sort_by(|a,b|a.partial_cmp(b).unwrap()); let mean=samples.iter().sum::<f64>()/samples.len() as f64; let p95=samples[(samples.len() as f64*0.95) as usize]; let max=*samples.last().unwrap();
        eprintln!("FASTCPU screenshot Ares+BB1+Orange: mean {mean:.3} ms p95 {p95:.3} ms max {max:.3} ms = {:.1}% of 128-frame realtime budget",mean/frame_budget_ms as f64*100.0);
        assert!(mean < frame_budget_ms as f64, "optimized chain must fit inside the realtime deadline");
    }
    #[test]
    fn installed_packs_declare_real_defaults_and_heavy_drives_select_realtime_models() {
        let Some(root) = crate::pedalhost::default_chain_dir() else { return };
        let packs = crate::pedalhost::scan_packs(&root);
        let stems = ["Ds1DSP","BluesBreakerDSP","BluesDriverDSP","Od3DSP","Ts808DSP","OdrDSP","RatDSP","MuffDSP","PlumesDSP","CentaurDSP","TimmyDSP","JanRayDSP"];
        for stem in stems {
            let def = packs.iter().find(|p| p.stem == stem).unwrap_or_else(|| panic!("missing pack {stem}"));
            let dll = def.dll.as_ref().expect("native DLL path");
            let controls: Vec<f32> = def.controls.iter().map(|c| c.default_norm).collect();
            let unit = crate::pedalhost::PedalUnit::load(dll, 48_000, 16_384, &controls).expect("load pack");
            assert!(unit.realtime_optimized(), "{stem} must use the realtime path");
            let declared: Vec<&str> = def.controls.iter().map(|c| c.id.as_str()).collect();
            let hosted: Vec<&str> = unit.roles().iter().map(String::as_str).collect();
            assert_eq!(hosted, declared, "{stem} role order changed");
            if stem == "BluesBreakerDSP" {
                let vol = def.controls.iter().find(|c| c.id == "aux1").unwrap();
                assert!((vol.default_norm - 0.5).abs() < 1e-6, "BB-1 Volume must use declared 50%, not a forced 30%");
            }
        }
        let ares = packs.iter().find(|p| p.stem == "ArrowsDSP").unwrap();
        assert!((ares.controls[0].default_norm - 0.2).abs() < 1e-6, "Ares Level declared default is 20%");
    }

    #[test]
    fn screenshot_chain_of_real_packs_remains_controlled_and_distorted_end_to_end() {
        let Some(root) = crate::pedalhost::default_chain_dir() else { return };
        let packs = crate::pedalhost::scan_packs(&root);
        let load = |stem: &str, controls: &[f32]| {
            let def = packs.iter().find(|p| p.stem == stem).expect("pack present");
            crate::pedalhost::PedalUnit::load(def.dll.as_ref().unwrap(), 48_000, 16_384, controls).expect("load")
        };
        // Ares Boost -> BB-1 Drive -> IRIS Orange DS at the values visible in
        // the user report (knob values normalized 0..1, Ares at a moderate boost).
        let mut ares = load("ArrowsDSP", &[0.55]);
        let mut bb1 = load("BluesBreakerDSP", &[0.674, 0.5, 0.96]);
        let mut orange = load("Ds1DSP", &[0.959, 0.657, 0.834]);
        assert!(!ares.realtime_optimized(), "Ares stays on the native clean boost");
        assert!(bb1.realtime_optimized() && orange.realtime_optimized());
        let mut captured = Vec::new();
        for block in 0..220usize {
            let mut l: Vec<f32> = (0..128).map(|j| { let i=(block*128+j) as f32; 0.07*(TAU*220.0*i/48_000.0).sin() }).collect();
            let mut r=l.clone();
            ares.process_block(&mut l,&mut r,None); bb1.process_block(&mut l,&mut r,None); orange.process_block(&mut l,&mut r,None);
            assert!(l.iter().all(|x|x.is_finite()));
            if block>=160 {captured.extend_from_slice(&l);}
        }
        let peak=captured.iter().fold(0.0f32,|a,&x|a.max(x.abs()));
        eprintln!("SCREENSHOT CHAIN: rms {:.1} dBFS peak {peak:.3} THD {:.1}%", rms_db(&captured), thd(&captured,220.0));
        assert!(peak < 1.0, "chain should stay inside the pedal bus headroom, got peak {peak}");
        assert!(rms_db(&captured) > -32.0, "chain is audible");
        assert!(thd(&captured,220.0) > 20.0, "boost into BB-1 into Orange DS must actually distort");
    }
}
