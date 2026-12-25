//! Geoff's Guitar DI, per-string playback of the bundled CC BY 4.0 samples.
use gp_render::model::HarmonicType;
use gp_sound::{MidiEvent, MidiMessage};
use std::sync::OnceLock;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub struct Articulation(u16);

impl Articulation {
    pub fn string(self) -> u8 { (self.0 & 7) as u8 }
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

pub fn prepare() {
    BANK.get_or_init(|| {
        let files: &[(u8,u8,u8,f32,f32,&[u8])] = include!(concat!(env!("OUT_DIR"),"/geoff.rs"));
        files.iter().map(|&(string,kind,key,db,tune,data)| {
            let mut flac = claxon::FlacReader::new(data).expect("bundled FLAC");
            let info = flac.streaminfo();
            assert_eq!((info.channels,info.sample_rate),(1,48000));
            let scale = 2f32.powi(1-info.bits_per_sample as i32);
            let pcm = flac.samples().map(|s| s.expect("FLAC frame") as f32 * scale).collect();
            Sample { string,kind,key,tune,gain:10f32.powf(db/20.),pcm }
        }).collect()
    });
}

#[derive(Clone,Copy)]
struct Voice {
    sample: &'static Sample,
    pos: f64,
    step: f64,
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
    previous: [u8;6],
    bend: [f64;16],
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
                let picked=match velocity {1..=42=>0,43..=84=>1,_=>2};
                let kind=if dead {4} else if art.is_mute() {
                    if velocity>=50 {4} else {3}
                } else if art.is_legato() && self.previous[i]!=0 {
                    if key>self.previous[i] {5} else {6}
                } else {picked};
                self.previous[i]=key;
                let bank=BANK.get().expect("prepared guitar bank");
                let nearest=|k|bank.iter().filter(|s|s.string==string && s.kind==k)
                    .min_by_key(|s|s.key.abs_diff(key));
                let Some(sample)=nearest(kind).or_else(||nearest(picked)) else {return};
                if let Some(mut old)=self.voices[i].take() {
                    old.decay=1./(rate*0.005);
                    self.voices[i+6]=Some(old);
                }
                let shift=key as f32-sample.key as f32+sample.tune/100.;
                let amp=(velocity as f32/95.).min(1.);
                self.voices[i]=Some(Voice {
                    sample,pos:0.,step:48000./rate as f64*2f64.powf(shift as f64/12.),
                    gain:sample.gain*0.20*(0.0397+0.9603*amp),channel:channel as usize,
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
                sum+=(pcm[i]+(pcm[i+1]-pcm[i])*v.pos.fract() as f32)*v.gain*v.fade;
                v.pos+=v.step*(1.+self.bend[v.channel]);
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
