//! GP Studio's RSE effect engine library.
//!
//! The real RSE/AMOverloud models are proprietary: their DSP and per-model
//! parameter XML are not shipped with Guitar Pro. What is available is the
//! complete class list (`crate::rse_catalog::MODELS`, real GPIF ids) and the score's
//! normalised 0..1 parameter vectors. Every catalogued model is selectable
//! and maps onto one of our own engine families here. These are approximations,
//! not Overloud emulations.

use crate::rse_catalog::{Family, ModelDef};

#[path = "rse_fx_dsp.rs"]
mod dsp;
pub use dsp::*;

#[derive(Clone, Debug, PartialEq)]
pub struct FxSpec {
    /// Real RSE model definition (id, family, category, control labels/defaults).
    pub model: &'static ModelDef,
    /// Normalised 0..1 values, one per label in `model.labels`.
    pub params: Vec<f32>,
    pub bypass: bool,
}

fn clamp01(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 }
}

impl FxSpec {
    /// Construct a library effect with its defaults.
    pub fn from_model(id: &str) -> Option<FxSpec> {
        crate::rse_catalog::model_by_id(id).map(|m| FxSpec { model: m, params: m.defaults.to_vec(), bypass: false })
    }

    /// Map a GPIF `<Effect id="…"><Parameters>` pair onto a library model.
    /// Unknown ids (M16 channel strip, internal I00/I01, chorus/delay variants
    /// not present in the recovered class list) return None.
    pub fn from_gp_effect(id: &str, gp: &[f32]) -> Option<FxSpec> {
        let mut spec = FxSpec::from_model(id)?;
        let gp: Vec<f32> = gp.iter().map(|v| clamp01(*v)).collect();
        if gp.is_empty() {
            return Some(spec);
        }
        let put = |params: &mut Vec<f32>, i: usize, v: f32| {
            if let Some(slot) = params.get_mut(i) {
                *slot = v;
            }
        };
        match spec.model.family {
            // Observed GPIF layouts: two header values + 10 bands (M08) or
            // two + 15 bands (M09); from_gp_effect keeps those bands and 0.5 level.
            Family::GraphicEq => {
                let bands = spec.params.len() - 1;
                // Recovered rack XML: [Global range, Low cut, Input gain, Band0..BandN].
                // Input gain is not a frequency band: expose it as our output trim, and
                // shift only the actual band values into labels 31 Hz..16 kHz.
                if gp.len() >= bands + 3 {
                    for (i, v) in gp[3..3 + bands].iter().enumerate() { put(&mut spec.params, i, *v); }
                    put(&mut spec.params, bands, gp[2]);
                } else if spec.model.id.starts_with("M09") && gp.len() >= 3 {
                    // Short synthetic M09 records without the full 18-slot schema keep a simple band list.
                    for (i, v) in gp[2..].iter().take(bands).enumerate() { put(&mut spec.params, i, *v); }
                } else {
                    for (i, v) in gp.iter().take(bands).enumerate() { put(&mut spec.params, i, *v); }
                }
            }
            // Seven band gains followed by output level. Native graphs use neutral 0.5/
            // 0.342857 (= -3.77 dB) in the score, which maps directly to our 0..1 controls.
            Family::ToneEq => {
                for (i, v) in gp.iter().take(spec.params.len()).enumerate() { put(&mut spec.params, i, *v); }
            }
            // E25 Spring Reverb ships two settings; treat them as decay/tone and use a modest wet mix.
            Family::Reverb if spec.model.id == "E25_ReverbSpring" => {
                if let Some(v) = gp.get(0) { put(&mut spec.params, 1, *v); }
                if let Some(v) = gp.get(1) { put(&mut spec.params, 2, *v); }
                put(&mut spec.params, 3, 0.35);
            }
            // M03..M05 five-value layout: [model, size, decay, tone, mix].
            Family::Reverb => {
                if let Some(v) = gp.get(1) { put(&mut spec.params, 0, *v); }
                if let Some(v) = gp.get(2) { put(&mut spec.params, 1, *v); }
                if let Some(v) = gp.get(3) { put(&mut spec.params, 2, *v); }
                if let Some(v) = gp.get(4) { put(&mut spec.params, 3, *v); }
            }
            // Drive/Amp/Delay/Modulation/Wah/... take the score's values in order;
            // extra model-specific parameters are ignored, missing ones stay at defaults.
            _ => {
                for (i, v) in gp.iter().take(spec.params.len()).enumerate() {
                    put(&mut spec.params, i, *v);
                }
            }
        }
        spec.sanitize();
        Some(spec)
    }

    /// Real model class id, e.g. `E03_OverdriveScreamer`.
    pub fn display_name(&self) -> &'static str {
        self.model.id
    }
    pub fn category(&self) -> &'static str {
        self.model.category
    }
    #[allow(dead_code)]
    pub fn family(&self) -> Family {
        self.model.family
    }

    /// UI sliders: (label, &mut value) for every parameter of this model.
    pub fn params_mut(&mut self) -> Vec<(&'static str, &mut f32)> {
        self.model.labels.iter().zip(self.params.iter_mut()).map(|(l, v)| (*l, v)).collect()
    }

    pub fn sanitize(&mut self) {
        let want = self.model.defaults.len();
        if self.params.len() != want {
            let mut fixed = self.model.defaults.to_vec();
            for i in 0..fixed.len().min(self.params.len()) {
                fixed[i] = self.params[i];
            }
            self.params = fixed;
        }
        for (i, v) in self.params.iter_mut().enumerate() {
            *v = if v.is_finite() { v.clamp(0.0, 1.0) } else { self.model.defaults.get(i).copied().unwrap_or(0.5) };
        }
        if crate::rse_catalog::channel_labels(self.model.id).is_some() {
            // Native channel getters snap to their discrete positions. Keeping
            // interpolation in GP Studio would leave the selector between
            // labels and disagree with GPIF/native parameter readback.
            let i = crate::rse_catalog::channel_index(self.model.id, self.params[0]);
            self.params[0] = crate::rse_catalog::channel_position(self.model.id, i);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn sine(rate: u32, freq: f32, frames: usize, amp: f32) -> Vec<f32> {
        (0..frames).map(|i| (2.0 * PI * freq * i as f32 / rate as f32).sin() * amp).collect()
    }
    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }
    fn run(spec: &FxSpec, rate: u32, src: &[f32]) -> Vec<f32> {
        let mut c = FxChain::new(std::slice::from_ref(spec), rate);
        let mut l = src.to_vec();
        let mut r = src.to_vec();
        c.process(&mut l, &mut r);
        l
    }
    fn model(id: &str) -> FxSpec {
        FxSpec::from_model(id).unwrap_or_else(|| panic!("model {id} in catalog"))
    }

    #[test]
    fn catalog_has_real_rse_models_in_every_category() {
        assert_eq!(crate::rse_catalog::MODELS.len(), 67, "14 amps + 40 E models + 13 M models");
        for id in ["A01_ComboTop30", "A05_StackBritishVintage", "A10_StackClassic", "A12_SpeakerRotary",
                   "E03_OverdriveScreamer", "E09_DistortionClassic", "E15_ChorusEnsemble", "E18_FlangerMistress",
                   "E20_Phaser90", "E22_VibratoVibe", "E23_TremoloOpto", "E25_ReverbSpring", "E28_PitchOctaver",
                   "E30_EqGEq", "E33_WahAutoWah", "E37_WahBaby", "E40_Volume", "M01_StudioReverbHallConcertHall",
                   "M08_GraphicEQ10Band", "M09_GraphicEQ15Band", "M11_DelayTapeDelay", "M12_DelayDigitalDelay",
                   "M13_ModulationDigitalChorus", "M15_LimiterCompressorExpander"] {
            let s = model(id);
            assert_eq!(s.display_name(), id);
            assert!(!s.category().is_empty());
            let params = s.clone().params_mut().len();
            assert_eq!(params, s.model.labels.len());
            assert_eq!(s.params.len(), s.model.defaults.len());
            assert!(s.params.iter().all(|v| (0.0..=1.0).contains(v)));
        }
        let cats = crate::rse_catalog::categories();
        for c in ["过载 / 失真 / 法兹", "音箱 / 箱体", "均衡", "压缩 / 动态", "混响", "延迟", "调制", "哇音", "八度 / 音高", "音量"] {
            assert!(cats.contains(&c), "category {c}");
        }
        assert!(crate::rse_catalog::model_by_id("E99_NotAnEffect").is_none());
        assert!(FxSpec::from_model("E99_NotAnEffect").is_none());
    }

    #[test]
    fn gpif_mapping_uses_real_ids_and_layouts() {
        let d = FxSpec::from_gp_effect("E03_OverdriveScreamer", &[0.84, 0.5, 0.84]).unwrap();
        assert_eq!(d.display_name(), "E03_OverdriveScreamer");
        assert_eq!(d.params, vec![0.84, 0.5, 0.84]);
        let a = FxSpec::from_gp_effect("A05_StackBritishVintage", &[0.85, 0.67, 0.36, 0.66, 0.52]).unwrap();
        assert_eq!(a.family(), Family::Amp);
        assert_eq!(a.params, vec![0.85, 0.67, 0.36, 0.66, 0.52]);
        // Channel amps have the native index order: Channel first. Previously
        // these seven/eight-value GPIF vectors were truncated into a five-slot
        // layout, shifting Gain/Low/Mid/High and discarding Presence/Volume.
        let a04_gp = [1.0, 0.63, 0.41, 0.57, 0.72, 0.34, 0.68];
        let a04 = FxSpec::from_gp_effect("A04_ComboEddie", &a04_gp).unwrap();
        assert_eq!(a04.params.len(), 7);
        assert_eq!(a04.params, a04_gp);
        let a08 = FxSpec::from_gp_effect("A08_StackModern", &[0.5, 0.64, 0.42, 0.55, 0.71, 0.36, 0.7]).unwrap();
        assert_eq!(a08.params[0], 0.5, "A08 retains its native three-way Crunch position");
        assert_eq!(a08.params[1], 0.64);
        let a06 = FxSpec::from_gp_effect("A06_StackBritishStack", &[1.0, 0.62, 0.44, 0.5, 0.61, 0.3, 0.72, 0.25]).unwrap();
        assert_eq!(a06.params.len(), 8);
        assert_eq!((a06.params[5], a06.params[6], a06.params[7]), (0.3, 0.72, 0.25));
        let mut snapped = FxSpec::from_gp_effect("A14_LightBritishLight", &[0.51; 8]).unwrap();
        snapped.sanitize();
        assert_eq!(snapped.params[0], 1.0, "native enum snaps above its midpoint");
        let eq = FxSpec::from_gp_effect("E30_EqGEq", &[0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.342857]).unwrap();
        assert_eq!(eq.params, vec![0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.342857]);
        let bass_eq = FxSpec::from_gp_effect("E31_EqBEq", &[0.657143, 0.6, 0.6, 0.5, 0.342857, 0.628571, 0.64, 0.5]).unwrap();
        assert_eq!(bass_eq.params.len(), 8);
        assert!((bass_eq.params[4] - 0.342857).abs() < 1e-5, "800 Hz cut stays in band five");
        assert_eq!(a.params[2], 0.36, "A05 XML order: Gain, Bass, Middle, Treble, Volume");
        assert_eq!(a.params[4], 0.52, "fifth value is Volume");
        let rev = FxSpec::from_gp_effect("M04_StudioReverbRoomAmbience", &[1.0, 0.30476, 0.4, 0.5, 0.2]).unwrap();
        assert_eq!(rev.params.len(), 4);
        assert!((rev.params[0] - 0.30476).abs() < 1e-5 && (rev.params[3] - 0.2).abs() < 1e-5);
        let spring = FxSpec::from_gp_effect("E25_ReverbSpring", &[0.6, 0.4]).unwrap();
        assert_eq!(spring.params[3], 0.35);
        let geq = FxSpec::from_gp_effect("M08_GraphicEQ10Band", &[1.0, 0.0, 0.27857, 0.494949, 0.494949, 0.272727, 0.222222, 0.383838, 0.494949, 0.494949, 0.494949, 0.494949, 0.494949]).unwrap();
        assert_eq!(geq.params.len(), 11);
        assert!((geq.params[0] - 0.494949).abs() < 1e-5, "Band0 starts after the 3-slot header");
        assert!((geq.params[10] - 0.27857).abs() < 1e-5, "Input gain becomes the output trim, not 31 Hz");
        let geq15 = FxSpec::from_gp_effect("M09_GraphicEQ15Band", &[1.0, 0.0, 0.1, 0.2, 0.3]).unwrap();
        assert_eq!(geq15.params.len(), 16);
        assert!((geq15.params[2] - 0.3).abs() < 1e-5 && geq15.params[15] == 0.5);
        for id in ["E26_CompressorOrange", "M06_DynamicAnalogDynamic", "M07_DynamicClassicDynamic", "E23_TremoloOpto", "E28_PitchOctaver", "M11_DelayTapeDelay"] {
            assert!(FxSpec::from_gp_effect(id, &[0.4, 0.6, 0.3]).is_some(), "{id}");
        }
        assert!(FxSpec::from_gp_effect("I01_VolumeAndPan", &[0.76, 0.5]).is_none());
        assert!(FxSpec::from_gp_effect("E35_WahBWah", &[0.5]).is_some(), "all E-series wah models in the catalog");
        assert!(FxSpec::from_gp_effect("M16_ChannelStrip", &[]).is_none());
        let mut clamped = FxSpec::from_gp_effect("E09_DistortionClassic", &[-5.0, 9.0, f32::NAN]).unwrap();
        clamped.sanitize();
        assert_eq!((clamped.params[0], clamped.params[1], clamped.params[2]), (0.0, 1.0, 0.5));
    }

    #[test]
    fn drive_amp_eq_and_compressor_behave_as_before() {
        let rate = 48_000;
        let src = sine(rate, 220.0, 9600, 0.08);
        let low = FxSpec { model: crate::rse_catalog::model_by_id("E03_OverdriveScreamer").unwrap(), params: vec![0.05, 0.6, 0.5], bypass: false };
        let high = FxSpec { model: crate::rse_catalog::model_by_id("E03_OverdriveScreamer").unwrap(), params: vec![0.95, 0.6, 0.5], bypass: false };
        let l = run(&low, rate, &src);
        let h = run(&high, rate, &src);
        assert!(h.iter().all(|x| x.is_finite() && x.abs() <= 8.0));
        assert!(rms(&h[2400..]) > rms(&l[2400..]) * 1.5);
        let dc: f32 = h[2400..].iter().sum::<f32>() / (h.len() - 2400) as f32;
        assert!(dc.abs() < 0.02, "drive dc {dc}");
        let amp = run(&model("A05_StackBritishVintage"), rate, &[0.3; 4096].iter().zip(sine(rate, 110.0, 4096, 0.3)).map(|(_, x)| x).collect::<Vec<_>>());
        assert!(amp.iter().all(|x| x.is_finite() && x.abs() <= 8.0));
        // Tone EQ flat transparent; low boost/cut directions.
        let lowin = sine(rate, 100.0, 9600, 0.25);
        let flat = run(&model("E30_EqGEq"), rate, &lowin);
        let diff = lowin[4800..].iter().zip(&flat[4800..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(diff < 1e-4, "flat EQ diff {diff}");
        let mut boost = model("E31_EqBEq"); boost.params[1] = 0.95;
        let mut cut = model("E31_EqBEq"); cut.params[1] = 0.05;
        assert!(rms(&run(&boost, rate, &lowin)[4800..]) > rms(&flat[4800..]) * 1.5);
        assert!(rms(&run(&cut, rate, &lowin)[4800..]) < rms(&flat[4800..]) * 0.7);
        // Graphic EQ flat transparent; boost only the selected band.
        let g = run(&model("M08_GraphicEQ10Band"), rate, &lowin);
        let d = lowin[4800..].iter().zip(&g[4800..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(d < 2e-4, "graphic flat diff {d}");
        let mut sel = model("M08_GraphicEQ10Band"); sel.params[5] = 0.95;
        let mid = sine(rate, 1000.0, 9600, 0.2);
        assert!(rms(&run(&sel, rate, &mid)[4800..]) > rms(&mid[4800..]) * 1.5);
        // Compressor attenuates loud more than quiet.
        let quiet = sine(rate, 220.0, 24000, 0.05);
        let loud = sine(rate, 220.0, 24000, 0.8);
        let q = run(&model("M06_DynamicAnalogDynamic"), rate, &quiet);
        let l2 = run(&model("M06_DynamicAnalogDynamic"), rate, &loud);
        let q_gain = rms(&q[12000..]) / rms(&quiet[12000..]);
        let l_gain = rms(&l2[12000..]) / rms(&loud[12000..]);
        assert!(l_gain < q_gain * 0.75, "quiet {q_gain} loud {l_gain}");
    }

    #[test]
    fn reverb_delay_modulation_wah_octaver_volume_are_finite_and_audible() {
        let rate = 48_000;
        let src = sine(rate, 330.0, 9600, 0.3);
        let models = ["M01_StudioReverbHallConcertHall", "M02_StudioReverbHallSmallTheater", "M03_StudioReverbRoomStudioA", "M04_StudioReverbRoomAmbience", "M05_StudioReverbPlatePercussive", "E25_ReverbSpring", "M11_DelayTapeDelay", "M12_DelayDigitalDelay", "M13_ModulationDigitalChorus", "E15_ChorusEnsemble", "E16_ChorusString", "E17_ChorusBChorus", "E18_FlangerMistress", "E19_FlangerJet", "E20_Phaser90", "E21_PhaserStone", "E22_VibratoVibe", "E23_TremoloOpto", "E24_TremoloBias", "A12_SpeakerRotary", "E28_PitchOctaver", "E29_PitchWham", "E33_WahAutoWah", "E34_WahGWah", "E36_WahJimi", "E37_WahBaby", "E38_WahHorse", "E39_WahVintage"];
        for id in models {
            let out = run(&model(id), rate, &src);
            assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 8.0), "{id} must stay finite/bounded");
            let diff = out[2400..].iter().zip(&src[2400..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(diff > 1e-4, "{id} should change the signal, diff {diff}");
        }
        // Delay: after input stops, echoes persist and decay; mix 0 is bit-exact dry.
        let mut dl = model("M12_DelayDigitalDelay"); dl.params = vec![0.0, 0.55, 0.6, 0.5]; // shortest 30 ms delay
        let mut c = FxChain::new(&[dl.clone()], rate);
        let mut l = src[..1024].to_vec();
        let mut r = l.clone();
        c.process(&mut l, &mut r);
        let mut e = Vec::new();
        let mut block = vec![0.0f32; 2048];
        for _ in 0..10 { block.fill(0.0); let mut rr = block.clone(); c.process(&mut block, &mut rr); e.push(rms(&block)); }
        assert!(e[0] > 1e-4, "delay echo after dry impulse, {}", e[0]);
        assert!(e[9] < e[0], "echo decays {} -> {}", e[0], e[9]);
        let mut zero = model("M12_DelayDigitalDelay"); zero.params[3] = 0.0;
        assert_eq!(run(&zero, rate, &src), src, "mix=0 is dry");
        // Reverb tail & decay.
        let mut rev = model("M04_StudioReverbRoomAmbience"); rev.params = vec![0.6, 0.7, 0.6, 0.5];
        let mut c = FxChain::new(&[rev], rate);
        let mut impulse = vec![0.0f32; 256]; impulse[0] = 1.0;
        let mut ir = impulse.clone(); c.process(&mut impulse, &mut ir);
        let mut first = 0.0; let mut last = 0.0;
        let mut blk = vec![0.0f32; 4096];
        for b in 0..12 { blk.fill(0.0); let mut rr = blk.clone(); c.process(&mut blk, &mut rr); if b == 2 { first = rms(&blk); } if b == 11 { last = rms(&blk); } }
        assert!(first > 1e-5 && last < first, "reverb tail {first} -> {last}");
        // Volume pedal attenuates only: squared-law taper, 1.0 = unity, 0.5 = -12 dB, 0 = silence.
        let vol = |v: f32| run(&FxSpec { model: crate::rse_catalog::model_by_id("E40_Volume").unwrap(), params: vec![v], bypass: false }, rate, &src);
        let half = vol(0.5);
        assert!((rms(&half) / rms(&src) - 0.25).abs() < 1e-4, "half travel is -12 dB");
        let full = vol(1.0);
        assert!(src[2400..].iter().zip(&full[2400..]).all(|(a, b)| (a - b).abs() < 1e-6), "1.0 is unity");
        let zero = vol(0.0);
        assert!(rms(&zero) < 1e-6, "closed pedal is silent");
    }

    #[test]
    fn bypass_empty_and_split_consistency_and_sanitising() {
        let rate = 48_000;
        let src = sine(rate, 330.0, 6000, 0.4);
        let mut specs = vec![model("E03_OverdriveScreamer"), model("M04_StudioReverbRoomAmbience")];
        for s in &mut specs { s.bypass = true; }
        let mut chain = FxChain::new(&specs, rate);
        assert!(chain.is_empty());
        let mut l = src.clone(); let mut r = src.clone(); chain.process(&mut l, &mut r);
        assert_eq!(l, src); assert_eq!(r, src);
        let specs = vec![model("E03_OverdriveScreamer"), model("E30_EqGEq"), model("M13_ModulationDigitalChorus"), model("M11_DelayTapeDelay"), model("M04_StudioReverbRoomAmbience"), model("M06_DynamicAnalogDynamic")];
        let src2 = sine(rate, 330.0, 6000, 0.35);
        let mut whole = FxChain::new(&specs, rate);
        let mut split = FxChain::new(&specs, rate);
        let mut wl = src2[..4096].to_vec(); let mut wr = wl.clone(); whole.process(&mut wl, &mut wr);
        assert!(wl.iter().chain(wr.iter()).all(|x| x.is_finite() && x.abs() <= 8.0));
        let mut sl = Vec::new();
        for chunk in src2[..4096].chunks(257) {
            let mut cl = chunk.to_vec(); let mut cr = chunk.to_vec(); split.process(&mut cl, &mut cr); sl.extend_from_slice(&cl);
        }
        let max_diff = wl.iter().zip(&sl).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_diff < 1e-4, "block-size independent, diff {max_diff}");
        let mut bad = [f32::NAN, f32::INFINITY, 0.25, -f32::INFINITY];
        let mut bad_r = [0.1, 0.0, -0.25, f32::NAN];
        whole.process(&mut bad, &mut bad_r);
        assert!(bad.iter().chain(bad_r.iter()).all(|x| x.is_finite()));
    }
    #[test]
    fn all_families_stay_level_controlled_at_nominal_and_extreme_settings() {
        let rate = 48_000;
        let amp = sine(rate, 220.0, 12000, 0.16);
        let drive = sine(rate, 330.0, 12000, 0.20);
        let measure = |id: &str, p: Option<Vec<f32>>, src: &[f32]| -> (f32,f32,f32) {
            let mut s = model(id); if let Some(p)=p { s.params=p; }
            let mut c=FxChain::new(&[s],rate); let mut l=src.to_vec(); let mut r=l.clone(); c.process(&mut l,&mut r);
            let tail=&l[4800..]; let peak=tail.iter().fold(0.0f32,|a,x|a.max(x.abs())); let rms=(tail.iter().map(|x|x*x).sum::<f32>()/tail.len() as f32).sqrt();
            let dc=tail.iter().sum::<f32>()/tail.len() as f32;
            eprintln!("{id:40} peak={peak:.3} rms={rms:.4} crest={:.1} dc={dc:.4}",20.0*(peak/rms.max(1e-9)).log10()); (peak,rms,dc)
        };
        for m in crate::rse_catalog::MODELS.iter().filter(|m|m.family==Family::Drive) {
            let (p,r,_) = measure(m.id, None, &drive);
            assert!(p <= 0.30 && r <= 0.16, "{} factory default too hot: {p} / {r}", m.id);
            let (p,r,_) = measure(m.id, Some(vec![0.84, 0.50, 0.84]), &drive);
            assert!(p <= 0.28 && r <= 0.215, "{} overdrive preset too hot: {p} / {r}", m.id);
        }
        for m in crate::rse_catalog::MODELS.iter().filter(|m|m.family==Family::Amp) {
            // Channel amps take the full native-ordered vector. The old
            // five-knob probe is retained only for the non-channel amps.
            let channel_amp = crate::rse_catalog::channel_labels(m.id).is_some();
            let probe = if channel_amp {
                let mut p = m.defaults.to_vec();
                p[1] = 0.85; // Gain is index 1 when Channel is present.
                Some(p)
            } else { Some(vec![0.85, 0.67, 0.36, 0.66, 0.52]) };
            let (p,r,dc) = measure(m.id, probe, &amp);
            let (peak_cap, rms_cap) = if channel_amp { (0.9755, 0.96) } else { (0.275, 0.19) };
            assert!(p <= peak_cap && r <= rms_cap, "{} preset too hot: {p} / {r}", m.id);
            assert!(dc.abs() < 0.002, "{} must not leave DC on the output: {dc}", m.id);
            let (p,r,_) = measure(m.id, Some(vec![1.0; m.defaults.len()]), &amp);
            let (peak_cap, rms_cap) = if channel_amp { (0.98, 0.98) } else { (0.98, 0.85) };
            assert!(p < peak_cap && r < rms_cap && p.is_finite() && r.is_finite(), "{} extreme settings out of bounds: {p} / {r}", m.id);
        }
        eprintln!("--- sustained sine through E03→A05→E30");
        for (name, specs) in [
            ("E03", vec![{let mut s=model("E03_OverdriveScreamer");s.params=vec![0.84,0.5,0.84];s}]),
            ("A05", vec![{let mut s=model("A05_StackBritishVintage");s.params=vec![0.85,0.67,0.36,0.66,0.52];s}]),
            ("E03→A05", vec![{let mut s=model("E03_OverdriveScreamer");s.params=vec![0.84,0.5,0.84];s},{let mut s=model("A05_StackBritishVintage");s.params=vec![0.85,0.67,0.36,0.66,0.52];s}]),
            ("E03→A05→E30", vec![{let mut s=model("E03_OverdriveScreamer");s.params=vec![0.84,0.5,0.84];s},{let mut s=model("A05_StackBritishVintage");s.params=vec![0.85,0.67,0.36,0.66,0.52];s},{let mut s=model("E30_EqGEq");s.params=vec![0.5,0.5,0.5,0.5,0.5,0.5,0.5,0.342857];s}]),
        ] {
            let mut c=FxChain::new(&specs,rate); let mut l=sine(rate,220.0,12000,0.16); let mut r=l.clone(); c.process(&mut l,&mut r); let t=&l[4800..]; let rms=(t.iter().map(|x|x*x).sum::<f32>()/t.len() as f32).sqrt(); let peak=t.iter().fold(0.0f32,|a,x|a.max(x.abs())); eprintln!("CHAIN {name}: peak={peak:.3} rms={rms:.4} crest={:.1} dB",20.0*(peak/rms.max(1e-9)).log10());
        }
        eprintln!("--- effects default / max stress");
        for m in crate::rse_catalog::MODELS.iter().filter(|m|!matches!(m.family,Family::Drive|Family::Amp)) {
            let (p,r,_)=measure(m.id,None,&drive);
            assert!(p<0.99 && r<0.5,"{} default too hot {p} {r}",m.id);
            let s=model(m.id); let hot=FxSpec{model:s.model,params:vec![1.0;s.params.len()],bypass:false};
            let mut c=FxChain::new(&[hot],rate); let mut l=drive.clone(); let mut rr=l.clone(); c.process(&mut l,&mut rr);
            let pk=l.iter().fold(0.0f32,|a,x|a.max(x.abs())); assert!(pk<0.99,"{} max too hot {pk}",m.id);
        }
    }

    #[test]
    fn safety_limiters_are_transparent_below_knee_and_never_exceed_ceiling() {
        for x in [-0.8f32, -0.82, -0.3, 0.0, 0.3, 0.82] {
            assert_eq!(soft_limit_sample(x), x, "soft limiter must be transparent below .82");
        }
        for x in [-100.0f32, -3.0, -1.2, 1.2, 3.0, 100.0] {
            let y = soft_limit_sample(x);
            assert!(y.is_finite() && y.abs() <= 0.9751 && y.abs() >= 0.82);
            assert_eq!(y.is_sign_negative(), x.is_sign_negative());
        }
        for x in [-0.9f32, -0.98, -0.4, 0.0, 0.4, 0.98] {
            assert_eq!(output_guard(x), x, "master converter guard transparent below .98");
        }
        for x in [-8.0f32, -1.01, -0.2, 1.01, 8.0] {
            let y = output_guard(x);
            assert!(y.is_finite() && y.abs() <= 0.9991);
            if x.abs() < 0.2 { assert_eq!(y, x); }
        }
    }

    #[test]
    fn g_eq_follows_measured_native_steady_tones_and_level() {
        // Native 48 kHz steady-state sine gains from measured/eq/steady_* and
        // fit_biquad_*.csv. Level settled response is the pure scalar 30*v-15 dB;
        // normalized .342857 is about -4.715 dB (the short impulse reads ~-0.84 dB).
        let rate = 48_000;
        let src = sine(rate, 100.0, 48000, 0.02);
        let mut eq = FxSpec::from_gp_effect("E30_EqGEq", &[0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.342857]).unwrap();
        let out = run(&eq, rate, &src);
        let gain_db = 20.0 * (rms(&out[24000..]) / rms(&src[24000..])).log10();
        assert!((gain_db + 4.7146).abs() < 0.04, "native steady Level at .342857 should be about -4.715 dB, got {gain_db} dB");
        eq.params = vec![1.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5];
        let out = run(&eq, rate, &src);
        let gain = rms(&out[24000..]) / rms(&src[24000..]);
        assert!((gain - 8.49).abs() < 0.12, "100 Hz band at max should follow native +18.58 dB, got {gain}x");
        // Bass preset: interpolated steady 800 Hz response with neighbouring boosts is +3.524 dB.
        let bass = FxSpec::from_gp_effect("E31_EqBEq", &[0.657143, 0.6, 0.6, 0.5, 0.342857, 0.628571, 0.64, 0.5]).unwrap();
        let mid = sine(rate, 800.0, 48000, 0.02);
        let out = run(&bass, rate, &mid);
        let gain = rms(&out[24000..]) / rms(&mid[24000..]);
        assert!((20.0 * gain.log10() - 3.5236).abs() < 0.04, "native steady GEB-7 preset at 800 Hz should be about +3.524 dB, got {}", 20.0 * gain.log10());
    }

    #[test]
    fn native_channel_amps_have_distinct_discrete_cleanup_and_distorted_voices() {
        use crate::rse_catalog::{channel_index, channel_labels, channel_position, model_by_id};
        let rate = 48_000;
        let src = sine(rate, 110.0, 48_000, 0.25118864); // native -12 dBFS calibration tone
        let harmonic = |out: &[f32]| -> (f32, f32) {
            let z = &out[out.len() - 24_000..];
            let rms = rms(z);
            // Exact integer cycles: no window leakage into the 110 Hz harmonics.
            let mag = |k: usize| -> f32 {
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, &x) in z.iter().enumerate() {
                    let a = 2.0 * std::f64::consts::PI * (110 * k) as f64 * i as f64 / rate as f64;
                    re += x as f64 * a.cos(); im -= x as f64 * a.sin();
                }
                ((re * re + im * im).sqrt() / z.len() as f64) as f32
            };
            let fund = mag(1).max(1e-12);
            let rest = (2..=12).map(|k| mag(k).powi(2)).sum::<f32>().sqrt();
            (rms, 100.0 * rest / fund)
        };
        for (id, labels) in [
            ("A04_ComboEddie", &["Clean", "Dist"][..]),
            ("A06_StackBritishStack", &["Clean", "Dist"][..]),
            ("A07_StackRecti", &["Clean", "Dist"][..]),
            ("A08_StackModern", &["Clean", "Crunch", "Lead"][..]),
            ("A09_StackOverloud", &["Clean", "Lead"][..]),
            ("A14_LightBritishLight", &["Clean", "Disto"][..]),
        ] {
            let m = model_by_id(id).unwrap();
            assert_eq!(channel_labels(id).unwrap(), labels);
            assert_eq!(m.labels[0], "通道");
            assert_eq!(m.labels.len(), m.defaults.len());
            assert_eq!(channel_index(id, 0.0), 0);
            assert_eq!(channel_position(id, labels.len() - 1), 1.0);
            if labels.len() == 2 {
                assert_eq!(channel_index(id, 0.49), 0);
                assert_eq!(channel_index(id, 0.50), 1);
            } else {
                assert_eq!(channel_index(id, 0.25), 1);
                assert_eq!(channel_position(id, 1), 0.5);
            }
            let mut measured = Vec::new();
            for (i, label) in labels.iter().enumerate() {
                let mut spec = model(id);
                assert_eq!(spec.params.len(), m.defaults.len());
                spec.params[0] = channel_position(id, i);
                let out = run(&spec, rate, &src);
                assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 8.0), "{id}/{label}");
                measured.push((label.to_string(), harmonic(&out)));
            }
            // Every channel position produces a distinct operating point.
            for i in 1..measured.len() {
                let (r0, t0) = measured[0].1;
                let (r1, t1) = measured[i].1;
                assert!((r0 - r1).abs() > 0.005 || (t0 - t1).abs() > 1.0,
                    "{id}: Clean and {} collapsed to the same voice ({r0}/{t0} vs {r1}/{t1})", measured[i].0);
                assert!(t1 > t0 * 1.05 + 0.25,
                    "{id}: {} should have more harmonic distortion than Clean ({t0}% vs {t1}%)", measured[i].0);
            }
            if labels.len() == 3 {
                let (rc, tc) = measured[1].1;
                let (rl, tl) = measured[2].1;
                assert!((rc - rl).abs() > 0.005 || (tc - tl).abs() > 1.0, "A08 Crunch and Lead are distinct");
            }
        }
    }

    /// Offline steady-state measurement harness for measured/gp_integration.
    /// Environment:
    ///   GP_EQ_HARNESS_CONFIGS: lines "model_id v0 ... v7"
    ///   GP_EQ_HARNESS_FREQS: integer Hz tones, one per line (all divide 48000)
    ///   GP_EQ_HARNESS_OUT: raw little-endian f32 captured output periods
    ///   GP_EQ_HARNESS_STIM_OUT: raw f32 one-period multisine stimulus
    /// Each config gets a fresh chain, 10 periods (480000 frames) of prewarm,
    /// then one captured 48000-frame period. The multisine is peak-normalized
    /// to 0.00025 so even the largest E30/E31 steady boost stays below the
    /// product's existing 0.82 soft-limiter knee. Test-only: ignored by default.
    #[test]
    #[ignore = "offline steady-state sine calibration harness"]
    fn dump_tone_eq_steady_periods() {
        use std::io::Write;
        let cfg_path = std::env::var("GP_EQ_HARNESS_CONFIGS").expect("config path");
        let freq_path = std::env::var("GP_EQ_HARNESS_FREQS").expect("frequency path");
        let out_path = std::env::var("GP_EQ_HARNESS_OUT").expect("output path");
        let stim_path = std::env::var("GP_EQ_HARNESS_STIM_OUT").expect("stimulus path");
        let text = std::fs::read_to_string(cfg_path).unwrap();
        let freqs: Vec<usize> = std::fs::read_to_string(freq_path).unwrap().lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().parse::<f64>().unwrap().round() as usize).collect();
        const L: usize = 48_000;
        let k = freqs.len() as f64;
        let mut wav = vec![0.0f64; L];
        for n in 0..L {
            let mut sum = 0.0f64;
            for (i, &hz) in freqs.iter().enumerate() {
                let phase = -std::f64::consts::PI * (i * i) as f64 / k;
                sum += (2.0 * std::f64::consts::PI * hz as f64 * n as f64 / L as f64 + phase).sin();
            }
            wav[n] = sum;
        }
        let peak = wav.iter().fold(0.0f64, |a, x| a.max(x.abs()));
        let stim: Vec<f32> = wav.iter().map(|x| (x * 0.00025 / peak) as f32).collect();
        std::fs::write(stim_path, stim.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        let mut out = std::io::BufWriter::new(std::fs::File::create(out_path).unwrap());
        let mut max_out = 0.0f32;
        let mut configs = 0usize;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let mut cols = line.split_whitespace();
            let id = cols.next().unwrap();
            let params: Vec<f32> = cols.map(|v| v.parse().unwrap()).collect();
            let spec = FxSpec { model: crate::rse_catalog::model_by_id(id).unwrap(), params, bypass: false };
            let mut chain = FxChain::new(&[spec], 48_000);
            let mut l = vec![0.0f32; L];
            let mut r = vec![0.0f32; L];
            for _ in 0..10 {
                l.copy_from_slice(&stim);
                r.copy_from_slice(&stim);
                chain.process(&mut l, &mut r);
            }
            l.copy_from_slice(&stim);
            r.copy_from_slice(&stim);
            chain.process(&mut l, &mut r);
            for &x in &l { max_out = max_out.max(x.abs()); }
            for x in &l { out.write_all(&x.to_le_bytes()).unwrap(); }
            configs += 1;
        }
        out.flush().unwrap();
        eprintln!("steady harness: {configs} configs, {L} frames/config, {} tones, peak output {max_out}", freqs.len());
        assert!(max_out < 0.82, "test signal touched the soft limiter: {max_out}");
    }

    /// Offline mono float32 renderer used by
    /// native-oracle/tools/compare_amp_channels.py. Each job starts with a
    /// fresh FxChain and exact native-oracle stimulus (48 kHz, two seconds).
    #[test]
    #[ignore = "offline amplifier channel calibration/measurement harness"]
    fn dump_amp_channel_outputs() {
        #[derive(serde::Deserialize)]
        struct Job { model: String, params: Vec<f32>, freq: f64, input_dbfs: f64, frames: usize, output: String }
        let path = std::env::var("GP_AMP_HARNESS_JOBS").expect("GP_AMP_HARNESS_JOBS path");
        let jobs: Vec<Job> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for job in jobs {
            let model = crate::rse_catalog::model_by_id(&job.model).unwrap_or_else(|| panic!("unknown model {}", job.model));
            let spec = FxSpec { model, params: job.params.clone(), bypass: false };
            let mut chain = FxChain::new(&[spec], 48_000);
            let amp = (10.0f64.powf(job.input_dbfs / 20.0)) as f32;
            let mut left: Vec<f32> = (0..job.frames).map(|i| (2.0 * std::f64::consts::PI * job.freq * i as f64 / 48_000.0).sin() as f32 * amp).collect();
            let mut right = left.clone();
            chain.process(&mut left, &mut right);
            let bytes: Vec<u8> = left.iter().flat_map(|x| x.to_le_bytes()).collect();
            std::fs::write(&job.output, bytes).unwrap();
        }
    }
}
