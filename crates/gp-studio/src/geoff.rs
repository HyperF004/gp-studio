//! Geoff's Guitar DI, per-string playback of the bundled CC BY 4.0 samples.
use gp_render::model::HarmonicType;
use gp_sound::{MidiEvent, MidiMessage};
use std::sync::OnceLock;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub struct Articulation(u16);

impl Articulation {
    pub fn string(self) -> u8 { (self.0 & 7) as u8 }
    pub fn facet_string(self) -> i32 {
        match self.string() { s @ 1..=6 => 6 - i32::from(s), _ => -1 }
    }

    // Bits 10..15 carry finger contact and slide time in 4 ms units.
    pub fn with_contact(mut self, tapped: bool, slide_ms: f32) -> Self {
        let steps = (slide_ms / 4.).round().clamp(0., 31.) as u16;
        self.0 = (self.0 & 0x03ff) | ((tapped as u16) << 10) | (steps << 11);
        self
    }
    pub fn is_tapped(self) -> bool { self.0 & (1 << 10) != 0 }
    pub fn slide_ms(self) -> f32 { (self.0 >> 11) as f32 * 4. }

    fn code(kind: HarmonicType) -> u16 {
        match kind {
            HarmonicType::Natural => 1,
            HarmonicType::Artificial => 2,
            HarmonicType::Pinch => 3,
            HarmonicType::Tap => 4,
            HarmonicType::Semi => 5,
            HarmonicType::Feedback => 6,
        }
    }
    pub fn new(string: i32, mute: bool, legato: bool, dead: bool) -> Self {
        // GPIF counts up from the lowest string; the SFZ uses guitar numbering.
        let s = if (0..6).contains(&string) { (6-string) as u16 } else { 0 };
        Self(s | (mute as u16)<<3 | (legato as u16)<<4 | (dead as u16)<<5)
    }

    /// Tag the harmonic family alongside the string/legato flags. The harmonic
    /// renderer reads this from the note id on the audio thread; Facet and the
    /// sampled guitar ignore harmonic events and leave them to that renderer.
    pub fn with_harmonic(mut self, kind: Option<HarmonicType>) -> Self {
        self.0 = (self.0 & !(0x0f << 6)) | (kind.map(Self::code).unwrap_or(0) << 6);
        self
    }

    pub fn harmonic(self) -> Option<HarmonicType> {
        match (self.0 >> 6) & 0x0f {
            1 => Some(HarmonicType::Natural),
            2 => Some(HarmonicType::Artificial),
            3 => Some(HarmonicType::Pinch),
            4 => Some(HarmonicType::Tap),
            5 => Some(HarmonicType::Semi),
            6 => Some(HarmonicType::Feedback),
            _ => None,
        }
    }

    pub fn is_mute(self) -> bool { self.0 & 8 != 0 }
    pub fn is_legato(self) -> bool { self.0 & 16 != 0 }
    pub fn is_dead(self) -> bool { self.0 & 32 != 0 }
    /// Mark a generated continuation (trill return, legato slide) as a
    /// hammer-on/pull-off rather than a fresh pick.
    pub fn with_legato(mut self, legato: bool) -> Self {
        self.0 = (self.0 & !16) | ((legato as u16) << 4);
        self
    }

    // Reserve the top 16 bits for performance articulation; low 48 identify attack.
    pub fn tag(self, id: u64) -> u64 {
        (id & 0x0000_ffff_ffff_ffff) | ((self.0 as u64) << 48)
    }

    pub fn from_tag(id: u64) -> Self {
        Self(((id >> 48) & 0xffff) as u16)
    }
}

/// True for a harmonic attack/release (both carry the same tagged note id).
pub fn event_is_harmonic(message: &MidiMessage) -> bool {
    match message {
        MidiMessage::NoteOn { note_id: Some(id), .. } | MidiMessage::NoteOff { note_id: Some(id), .. } => {
            Articulation::from_tag(*id).harmonic().is_some()
        }
        _ => false,
    }
}

struct Sample {
    string: u8,
    kind: u8,
    key: u8,
    tune: f32,
    gain: f32,
    pcm: Vec<f32>,
}

static BANK: OnceLock<Vec<Sample>> = OnceLock::new();

// Restore the finger transient before matching sample levels. The two
// low-pass filters (5 kHz and 1.25 kHz at 48 kHz) isolate the upper mids.
// Fade the lift out completely over 75 ms, leaving the sustain untouched.
fn finger_attack(pcm: &mut [f32]) {
    let (mut fast, mut slow) = (0., 0.);
    for (i, sample) in pcm.iter_mut().take(3600).enumerate() {
        fast += 0.4803 * (*sample - fast);
        slow += 0.1509 * (*sample - slow);
        let fade = 1. - i as f32 / 3600.;
        *sample += 0.65 * fade * fade * (fast - slow);
    }
}

pub fn prepare() {
    BANK.get_or_init(|| {
        let files: &[(u8,u8,u8,f32,f32,&[u8])] = include!(concat!(env!("OUT_DIR"),"/geoff.rs"));
        files.iter().map(|&(string,kind,key,db,tune,data)| {
            let mut flac = claxon::FlacReader::new(data).expect("bundled FLAC");
            let info = flac.streaminfo();
            assert_eq!((info.channels,info.sample_rate),(1,48000));
            let scale = 2f32.powi(1-info.bits_per_sample as i32);
            let mut pcm: Vec<f32> = flac.samples().map(|s| s.expect("FLAC frame") as f32 * scale).collect();
            let mut gain = 10f32.powf(db/20.);
            if matches!(kind, 5 | 6) {
                finger_attack(&mut pcm);
                // Match the first 100 ms of the finger samples at load time.
                // Keep part of each recording's level variation and cap the lift.
                let onset = &pcm[..pcm.len().min(4800)];
                let rms = gain * (onset.iter().map(|x| x*x).sum::<f32>() / onset.len().max(1) as f32).sqrt();
                if rms > 0. {
                    let correction_db = ((-8.5 - 20. * rms.log10()) * 0.78).clamp(-5., 5.);
                    gain *= 10f32.powf(correction_db / 20.);
                }
            }
            Sample { string,kind,key,tune,gain,pcm }
        }).collect()
    });
}

#[derive(Clone,Copy)]
struct Voice {
    sample: &'static Sample,
    pos: f64,
    step: f64,
    wheel: f64,
    glide_from: f64,
    glide_left: f32,
    glide_speed: f32,
    attack: f32,
    attack_step: f32,
    gain: f32,
    channel: usize,
    key: u8,
    id: u64,
    fade: f32,
    decay: f32,
    dead: bool,
}

#[derive(Default)]
pub struct Player {
    voices: [Option<Voice>;12],
    bend: [f64;16],
}

impl Voice {
    fn playback_step(&self) -> f64 {
        if self.glide_left <= 0. { return self.step; }
        let t = self.glide_left as f64;
        self.step + (self.glide_from - self.step) * t * t * (3. - 2. * t)
    }
}

impl Player {
    fn event(&mut self, message: MidiMessage, rate: f32) {
        match message {
            MidiMessage::NoteOn { channel,key,velocity,note_id } if velocity>0 => {
                let id=note_id.unwrap_or_default();
                let art=Articulation::from_tag(id);
                if art.harmonic().is_some() { return; }
                let string=match art.string() {
                    s @ 1..=6=>s,
                    _=>[64,59,55,50,45,40].iter().position(|&k|key>=k).unwrap_or(5) as u8+1,
                };
                let i=(string-1) as usize;
                let dead=art.is_dead();
                // Only a still-ringing string can transfer energy to a new fret.
                let previous = self.voices[i].filter(|v| !v.dead && v.fade > 0.94);
                let connected = art.is_legato() && !art.is_mute() && !dead;
                if let Some(mut v) = previous.filter(|v| connected && art.slide_ms() > 0.
                    && v.key != key && v.key.abs_diff(key) <= 12) {
                    // Carry the recording through the slide without a second pick.
                    v.glide_from = v.playback_step();
                    v.step *= 2f64.powf((key as f64 - v.key as f64) / 12.);
                    v.glide_left = 1.;
                    v.glide_speed = 1000. / (rate * art.slide_ms());
                    v.key = key;
                    v.channel = channel as usize;
                    v.id = id;
                    v.decay = 0.;
                    self.voices[i] = Some(v);
                    return;
                }
                let picked=match velocity {1..=42=>0,43..=84=>1,_=>2};
                let kind=if dead {4} else if art.is_mute() {
                    if velocity>=50 {4} else {3}
                } else if art.is_tapped() {5}
                else if let Some(old) = previous.filter(|v| connected && v.key != key) {
                    if key > old.key {5} else {6}
                } else {picked};
                let bank=BANK.get().expect("prepared guitar bank");
                let nearest=|k|bank.iter().filter(|s|s.string==string && s.kind==k)
                    .min_by_key(|s|s.key.abs_diff(key));
                let Some(sample)=nearest(kind).or_else(||nearest(picked)) else {return};
                if let Some(mut old)=self.voices[i].take() {
                    old.decay=1./(rate * if kind >= 5 {0.009} else {0.005});
                    self.voices[i+6]=Some(old);
                }
                let shift=key as f32-sample.key as f32+sample.tune/100.;
                // Compress louder attacks gently so accents still differ above 95.
                let amp = (velocity.min(95) as f32 / 95.) + velocity.saturating_sub(95) as f32 * 0.004;
                // Lift the softer score HOPO velocity slightly, leaving taps alone.
                let trim = if sample.kind >= 5 && !art.is_tapped() { 0.23 } else { 0.20 };
                self.voices[i]=Some(Voice {
                    sample,pos:0.,step:48000./rate as f64*2f64.powf(shift as f64/12.),
                    wheel:self.bend[channel as usize],
                    glide_from:0., glide_left:0., glide_speed:0.,
                    attack:if kind >= 5 {0.} else {1.}, attack_step:1./(rate*0.002),
                    gain:sample.gain * trim *(0.0397+0.9603*amp),channel:channel as usize,
                    key,id,fade:1.,decay:0.,dead
                });
            }
            MidiMessage::NoteOff{channel,key,note_id,..} | MidiMessage::NoteOn{channel,key,note_id,..} => {
                for v in self.voices.iter_mut().flatten() {
                    if v.key==key && v.channel==channel as usize && note_id.is_none_or(|id|id==v.id) {
                        v.decay=v.decay.max(1./(rate*0.2));
                    }
                }
            }
            MidiMessage::PitchBend{channel,value} => {
                self.bend[channel as usize]=2f64.powf((value as f64-8192.)/8192.)-1.;
            }
            _=>{}
        }
    }

    pub fn process(&mut self, events:&[MidiEvent], left:&mut [f32], right:&mut [f32], rate:f32) {
        // Interpolate control-rate wheel changes at audio rate. A released
        // string keeps its own pitch when the next attack resets the channel.
        let follow = 1. - (-1. / (rate as f64 * 0.0025)).exp();
        let mut next=0;
        for (frame,(l,r)) in left.iter_mut().zip(right).enumerate() {
            while next<events.len() && events[next].sample_offset as usize<=frame {
                self.event(events[next].message.clone(),rate);
                next+=1;
            }
            let mut sum=0.;
            for slot in &mut self.voices {
                let Some(v)=slot else {continue};
                let pcm=&v.sample.pcm;
                let i=v.pos as usize;
                if i+1>=pcm.len() || v.fade<=0. { *slot=None; continue; }
                sum+=(pcm[i]+(pcm[i+1]-pcm[i])*v.pos.fract() as f32)*v.gain*v.fade*v.attack;
                v.attack = (v.attack + v.attack_step).min(1.);
                if v.decay == 0. {
                    v.wheel += (self.bend[v.channel] - v.wheel) * follow;
                }
                v.pos+=v.playback_step()*(1.+v.wheel);
                if v.glide_left > 0. { v.glide_left = (v.glide_left - v.glide_speed).max(0.); }
                if v.dead && v.pos>960. {v.decay=v.decay.max(1./(rate*0.03));}
                v.fade-=v.decay;
            }
            *l=sum;
            *r=sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finger_attack_favors_presence_and_leaves_the_tail_intact() {
        let boost = |hz: f32| {
            let mut pcm: Vec<_> = (0..4800).map(|i| (std::f32::consts::TAU * hz * i as f32 / 48000.).sin()).collect();
            let original = pcm.clone();
            finger_attack(&mut pcm);
            assert_eq!(&pcm[3600..], &original[3600..]);
            let energy = |v: &[f32]| v[..1200].iter().map(|x| x*x).sum::<f32>();
            10. * (energy(&pcm) / energy(&original)).log10()
        };
        assert!(boost(200.).abs() < 0.3);
        assert!((1.0..3.0).contains(&boost(2500.)));
    }

    #[test]
    fn slide_keeps_phase_and_does_not_reuse_a_released_string() {
        prepare();
        let mut player = Player::default();
        let trigger = |key, art: Articulation, id| MidiMessage::NoteOn {
            channel: 0, key, velocity: 86, note_id: Some(art.tag(id)),
        };
        let pick = Articulation::new(0, false, false, false);
        let slide = pick.with_legato(true).with_contact(false, 48.);
        let mut l = [0.; 4096];
        let mut r = [0.; 4096];
        player.event(trigger(44, pick, 1), 48000.);
        player.process(&[], &mut l, &mut r, 48000.);
        let before = player.voices[5].unwrap();
        player.event(trigger(47, slide, 2), 48000.);
        let start = player.voices[5].unwrap();
        assert_eq!(start.pos, before.pos);
        assert!((start.playback_step() - before.step).abs() < 1e-8);
        player.process(&[], &mut l, &mut r, 48000.);
        let end = player.voices[5].unwrap();
        assert!((end.playback_step() / before.step - 2f64.powf(3. / 12.)).abs() < 1e-8);
        player.event(MidiMessage::NoteOff {
            channel: 0, key: 47, velocity: 0, note_id: Some(slide.tag(2)),
        }, 48000.);
        player.process(&[], &mut l, &mut r, 48000.);
        player.event(trigger(44, slide, 3), 48000.);
        assert_eq!(player.voices[5].unwrap().sample.kind, 2);
    }

    #[test]
    fn recorded_strings_and_articulations() {
        prepare();
        assert_eq!(BANK.get().unwrap().len(),366);
        let mut player = Player::default();
        let mut left = vec![0.; 8192];
        let mut right = left.clone();
        for (i,(key,vel,mute,legato,kind)) in [
            (44,38,false,false,0),(44,73,false,false,1),(44,100,false,false,2),
            (47,68,false,true,5),(44,68,false,true,6),(44,58,true,false,4),
        ].into_iter().enumerate() {
            let id=Articulation::new(0,mute,legato,false).tag(i as u64+1);
            let on=MidiMessage::NoteOn{channel:0,key,velocity:vel,note_id:Some(id)};
            player.process(&[MidiEvent::new(24,on)],&mut left,&mut right,44100.);
            let voice=player.voices[5].unwrap();
            assert_eq!((voice.sample.string,voice.sample.kind),(6,kind));
            assert!(left.iter().all(|v| v.is_finite()));
            assert!(left.iter().any(|v| v.abs()>0.001));
            assert_eq!(left,right);
        }
    }
}
