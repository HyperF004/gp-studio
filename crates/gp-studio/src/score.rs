//! Score loading and native rasterisation for GP Studio.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use anyhow::{Context, Result};
use egui::{ColorImage, TextureHandle, TextureOptions};
use gp_layout::PageStyle;
use gp_render::timeline::{Playback, Timeline};
use gp_render::{model, render_page, svg, RenderOptions, StaffChoice, PLAYER_DEFAULT_STRETCH};
use serde::{Deserialize, Serialize};

/// 5 px per paper millimetre: sharp at 100% zoom and reasonable at 150%.
#[allow(dead_code)]
const RASTER_PX_PER_MM: f32 = 5.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaffView {
    #[default]
    Auto,
    Tab,
    Notation,
    Dual,
    Drums,
}

impl StaffView {
    pub fn label(self) -> &'static str {
        match self { StaffView::Auto => "自动", StaffView::Tab => "TAB", StaffView::Notation => "五线谱", StaffView::Dual => "五线谱 + TAB", StaffView::Drums => "鼓谱" }
    }
    pub fn instrument(name: &str, program: u8, drum: bool, kind: &str) -> Self {
        let lower = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        if drum || kind == "drumkit" || has(&["drum", "percussion", "鼓组", "架子鼓", "ドラム"]) {
            Self::Drums
        } else if has(&["vocal", "voice", "choir", "piano", "keyboard", "keys", "钢琴", "键盘",
                       "主唱", "人声", "ボーカル", "ピアノ", "キーボード"]) {
            Self::Notation
        } else if kind.contains("piano") || kind.contains("keyboard") || kind.contains("voice") || kind.contains("vocal") {
            Self::Notation
        } else if kind.contains("guitar") || kind.ends_with("bass") || kind.contains("gtr") || has(&["guitar", "bass", "吉他", "贝斯", "贝司", "ギター", "ベース"])
            || (kind.is_empty() && matches!(program, 24..=39)) {
            Self::Tab
        } else {
            Self::Notation
        }
    }

    pub fn choice(self) -> StaffChoice {
        match self {
            StaffView::Auto => StaffChoice::Auto,
            StaffView::Tab => StaffChoice::Tab,
            StaffView::Notation | StaffView::Dual | StaffView::Drums => StaffChoice::Notation,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocInfo {
    pub path: PathBuf,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub format: String,
    pub bars: usize,
    pub tracks: Vec<String>,
}

#[allow(dead_code)]
pub struct PageTex {
    pub texture: TextureHandle,
    pub width_mm: f32,
    pub height_mm: f32,
}

/// One sounding pitch plus the articulations needed by the playback scheduler.
#[derive(Clone, Debug)]
pub struct TrackPitch {
    pub expression: expression::Envelope,
    pub guitar: crate::geoff::Articulation,
    pub midi: i32,
    /// Velocity scale (1.0 = normal pluck). Legato destinations, taps and palm
    /// mutes use softer attacks where the SoundFont has no dedicated sample.
    pub velocity: f32,
    /// Bend curve from the score, if this note is bent.
    pub bend: Option<model::BendData>,
    /// Duration of the originating rhythmic beat, used for bend timing offsets.
    pub beat_sec: f64,
    /// Dead / muted (x-notehead) guitar hit: unpitched percussive string attack.
    /// It is routed to the GM Muted Guitar channel as a short, soft sound.
    pub dead: bool,
    pub vibrato: model::Vibrato,
    pub trill: Option<TrillPlay>,
    pub tremolo: Option<TremoloPlay>,
    pub arpeggio: Option<model::ArpeggioDirection>,
    pub pick_stroke: Option<model::PickStroke>,
}

/// Rapid upper-neighbour alternation for a trill. `step_sec` is measured in
/// original score seconds; the scheduler divides it by playback speed.
#[derive(Clone, Copy, Debug)]
pub struct TrillPlay { pub alternate: u8, pub step_sec: f64 }

/// Repeated plucks for beat-level tremolo picking.
#[derive(Clone, Copy, Debug)]
pub struct TremoloPlay { pub step_sec: f64 }

#[derive(Clone, Debug)]
pub struct TrackNote {
    pub start: f64,
    pub dur: f64,
    pub pitches: Vec<TrackPitch>,
}

#[derive(Clone, Debug)]
struct PitchEvent {
    expression: expression::Envelope,
    guitar: crate::geoff::Articulation,
    start: f64,
    dur: f64,
    pitch: i32,
    velocity: f32,
    bend: Option<model::BendData>,
    beat_sec: f64,
    dead: bool,
    vibrato: model::Vibrato,
    trill: Option<TrillPlay>,
    tremolo: Option<TremoloPlay>,
    arpeggio: Option<model::ArpeggioDirection>,
    pick_stroke: Option<model::PickStroke>,
}

#[derive(Clone, Debug)]
pub struct TrackAudio {
    pub notes: Arc<[TrackNote]>,
    pub program: u8,
    pub drum: bool,
    pub instrument: String,
}

mod draft;
pub(crate) use draft::Draft;

pub struct LoadedDoc {
    pub source: Arc<Draft>,
    pub info: DocInfo,
    pub timeline: Timeline,
    #[allow(dead_code)]
    pub pages: Vec<PageTex>,
    pub tracks_audio: Vec<TrackAudio>,
    /// Parsed layout model, shared with the background adaptive renderer.
    pub layout: Arc<gp_layout::Score>,
    /// Parsed engraving model, shared with the background adaptive renderer.
    pub score_model: Arc<model::ScoreModel>,
}

/// Instrument programs selectable in the track mixer. All are General MIDI
/// programs present in GeneralUser GS, grouped like a Guitar Pro instrument list.
pub const INSTRUMENT_GROUPS: &[(&str, &[(u8, &str)])] = &[
    ("GUITARS", &[
        (24, "Nylon Guitar"),
        (25, "Steel Guitar"),
        (26, "Jazz Guitar"),
        (27, "Clean Guitar"),
        (28, "Muted Guitar"),
        (29, "Overdrive Guitar"),
        (30, "Distortion Guitar"),
        (31, "Guitar Harmonics"),
    ]),
    ("BASSES", &[
        (32, "Acoustic Bass"),
        (33, "Electric Bass"),
        (34, "Pick Bass"),
        (35, "Fretless Bass"),
        (36, "Slap Bass 1"),
        (37, "Slap Bass 2"),
        (38, "Synth Bass 1"),
        (39, "Synth Bass 2"),
    ]),
    ("KEYS & ORGAN", &[
        (0, "Grand Piano"),
        (1, "Bright Piano"),
        (4, "Electric Piano 1"),
        (5, "Electric Piano 2"),
        (6, "Harpsichord"),
        (7, "Clavinet"),
        (16, "Drawbar Organ"),
        (17, "Percussive Organ"),
        (18, "Rock Organ"),
        (19, "Church Organ"),
        (21, "Accordion"),
        (22, "Harmonica"),
    ]),
    ("STRINGS & VOICES", &[
        (40, "Violin"),
        (42, "Cello"),
        (45, "Pizzicato Strings"),
        (46, "Harp"),
        (48, "String Ensemble"),
        (49, "Slow Strings"),
        (50, "Synth Strings 1"),
        (51, "Synth Strings 2"),
        (52, "Choir Aahs"),
        (53, "Voice Oohs"),
        (54, "Synth Voice"),
    ]),
    ("BRASS & WINDS", &[
        (56, "Trumpet"),
        (57, "Trombone"),
        (58, "Tuba"),
        (60, "French Horn"),
        (61, "Brass Section"),
        (65, "Alto Sax"),
        (66, "Tenor Sax"),
        (68, "Oboe"),
        (71, "Clarinet"),
        (73, "Flute"),
        (75, "Pan Flute"),
    ]),
    ("SYNTH & WORLD", &[
        (80, "Square Lead"),
        (81, "Saw Lead"),
        (85, "Lead 6 (Voice)"),
        (88, "New Age Pad"),
        (89, "Warm Pad"),
        (90, "Polysynth Pad"),
        (94, "Halo Pad"),
        (98, "Crystal"),
        (104, "Sitar"),
        (105, "Banjo"),
        (106, "Shamisen"),
        (107, "Koto"),
    ]),
];

pub fn is_known_instrument(program: u8) -> bool {
    INSTRUMENT_GROUPS.iter().any(|(_, items)| items.iter().any(|(p, _)| *p == program))
}

pub fn instrument_label(program: u8) -> &'static str {
    INSTRUMENT_GROUPS
        .iter()
        .flat_map(|(_, items)| items.iter())
        .find(|(p, _)| *p == program)
        .map(|(_, n)| *n)
        .unwrap_or("Clean Guitar")
}

fn default_track_instrument(name: &str, tab: bool) -> (u8, bool) {
    let lower = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["drum", "percussion", "battery", "kit", "鼓", "打击"]) {
        return (0, true);
    }
    if has(&["bass", "贝斯", "贝司"]) {
        return (33, false);
    }
    if has(&["distort", "heavy", "metal", "失真", "重金属"]) {
        return (30, false);
    }
    if has(&["lead", "solo", "主音", "主旋律"]) {
        return (30, false);
    }
    if has(&["overdrive", "crunch", "过载"]) {
        return (29, false);
    }
    if has(&["rhythm", "riff", "节奏吉他"]) {
        return (29, false);
    }
    if has(&["muted", "mute", "palm", "闷音"]) {
        return (28, false);
    }
    if has(&["nylon", "classical", "尼龙", "古典"]) {
        return (24, false);
    }
    if has(&["steel", "acoustic", "folk", "民谣", "木吉他", "原声"]) {
        return (25, false);
    }
    if has(&["voice", "vocal", "choir", "人声", "主唱", "和声"]) {
        return (53, false);
    }
    if has(&["piano", "keyboard", "keys", "钢琴", "键盘"]) {
        return (0, false);
    }
    if has(&["organ", "风琴"]) {
        return (16, false);
    }
    if has(&["string", "弦乐"]) {
        return (48, false);
    }
    if has(&["electric", "clean", "guitar", "吉他"]) || tab {
        return (27, false);
    }
    (0, false)
}

const STEP_SEMITONES: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];

/// Resolve a sounding pitch from whichever representation a GPIF flavour uses:
/// explicit Midi (GP8 .gp), string+fret with the track tuning (GPX guitars and
/// basses), Tone+Octave (GPX synth/voice/piano), or TransposedPitch (older GPIF).
fn note_sounding_midi(n: &model::NoteModel, tuning: &[i32], transposition: i32, drum: bool) -> Option<i32> {
    // A harmonic's GPIF Midi is the stopped/open string before the overtone.
    // Compute the audible pitch from the touched node just as Guitar Pro does:
    // natural harmonics count from the open string, all other families from the
    // fretted note. Low-E fret 7 natural => B3 (59), not stopped B2 (47); a
    // B-string fret-4 pinch at HFret 24 => D#6 (87), not D#4 (63).
    if let (Some(h), false) = (n.harmonic, drum) {
        let interval = model::harmonic_interval(h.fret.unwrap_or(0.0));
        let open = tuning.get(n.string.max(0) as usize).copied();
        let sounded = if h.kind == model::HarmonicType::Natural {
            open.map(|base| base + interval)
                .or_else(|| n.midi.zip(n.fret).map(|(m, f)| m - f + interval))
        } else {
            open.zip(n.fret).map(|(base, fret)| base + fret + interval)
                .or_else(|| n.midi.map(|m| m + interval))
        };
        if let Some(midi) = sounded {
            return Some(midi);
        }
    }
    if let Some(m) = n.midi {
        return Some(m);
    }
    if drum {
        if let Some(gm) = model::drum_note(n.element, n.variation) {
            return Some(gm);
        }
    }
    if let Some(fret) = n.fret {
        if let Some(base) = tuning.get(n.string.max(0) as usize) {
            return Some(base + fret);
        }
    }
    if let (Some(tone), Some(octave)) = (n.tone, n.octave) {
        return Some(12 * (octave + 1) + tone + transposition);
    }
    if let Some((step, octave, acc)) = n.written {
        return Some(12 * (octave + 1) + STEP_SEMITONES[step.rem_euclid(7) as usize] + acc + transposition);
    }
    None
}

// Keep the usual MF level and leave headroom for accents.
fn guitar_dynamic(mark: Option<&str>) -> f32 {
    match mark.map(str::trim) {
        Some("PPP") => 0.40,
        Some("PP") => 0.55,
        Some("P") => 0.70,
        Some("MP") => 0.83,
        Some("F") => 1.06,
        Some("FF") => 1.13,
        Some("FFF") => 1.20,
        _ => 1.0,
    }
}

pub(crate) mod expression;
fn build_track_audio(
    layout: &gp_layout::Score,
    model: &model::ScoreModel,
    timeline: &Timeline,
    names: &[String],
    reuse: Option<&AudioReuse>,
) -> Vec<TrackAudio> {
    let reuse = reuse.filter(|prev|prev.clock==timeline.bars && prev.tracks.len()==names.len());
    let mut result = Vec::with_capacity(names.len());
    for (ti, name) in names.iter().enumerate() {
        if let Some(prev) = reuse {
            if !gp_render::staff_slots_of_track(layout, ti).iter().any(|s|prev.touched.contains(s)){
                result.push(prev.tracks[ti].clone());
                continue;
            }
        }
        let track_meta = model.tracks.get(ti);
        let tab = track_meta.map(|t| t.tab).unwrap_or(false);
        let (mut program, mut drum) = default_track_instrument(name, tab);
        let tuning: Vec<i32> = track_meta.map(|t| t.tuning.clone()).unwrap_or_default();
        let transposition = track_meta.map(|t| t.transposition).unwrap_or(0);
        if let Some(t) = track_meta {
            if t.percussion {
                drum = true;
                program = 0;
            } else if let Some(p) = t.midi_program {
                if is_known_instrument(p) {
                    program = p;
                    drum = false;
                }
            }
        }
        // Extract one event per pitch. Ties are merged into the originating
        // event's duration (across beats, bars, and unrolled repeats), so a
        // tied note really sustains until the final tied destination ends.
        let mut pitch_notes: Vec<PitchEvent> = Vec::new();
        // A piano track owns several physical staves (right hand treble and
        // left hand bass). Every one of them is part of the same instrument
        // and plays through its mix track; collecting only the first slot
        // would render the bass staff but leave it silent.
        for slot in gp_render::staff_slots_of_track(layout, ti) {
          // One active tie map per voice index, persistent across performed bars.
          // Ties must stay independent for each hand, so start a fresh map per staff.
          let mut ties: Vec<std::collections::HashMap<(i32, i32), usize>> = Vec::new();
          // The source and destination can straddle a barline.
          // Each vibrating string survives barlines, but only while the marked
          // passage continues in the same staff and voice.
          let mut ringing = std::collections::HashMap::<(usize, i32), usize>::new();
          let mut slides = std::collections::HashMap::new();
          for (instance, step) in timeline.order.iter().enumerate() {
            let Some(clock) = timeline.bars.get(instance) else { continue; };
            if !(clock.bpm > 0.0) { continue; }
            // Simile bars carry no voices of their own; playback follows the
            // repeated written bar (one-bar or two-bar pattern), recursively.
            let Some(bar) = model.performed_bar(step.mb, slot) else { continue; };
            if ties.len() < bar.voices.len() {
                ties.resize(bar.voices.len(), std::collections::HashMap::new());
            }
            for (vi, voice) in bar.voices.iter().enumerate() {
                // Beat offsets in seconds relative to the start of this bar.
                let mut offsets: Vec<f64> = Vec::with_capacity(voice.len());
                let mut relative = 0.0f64;
                for beat in voice {
                    offsets.push(clock.offset(relative));
                    relative += beat.duration.to_f64();
                }
                offsets.push(clock.offset(relative));
                expression::grace_offsets(voice,&mut offsets);

                for (bi, beat) in voice.iter().enumerate() {
                    let mut dur_sec = offsets[bi+1]-offsets[bi];
                    if beat.performance.grace.is_some() { dur_sec = dur_sec.min(0.085); }
                    let quarter_sec = if beat.duration.to_f64() > 0.0 { dur_sec / beat.duration.to_f64() } else { 0.5 };
                    let fx=&beat.performance;
                    if !drum && fx.golpe.is_some() && dur_sec>0. {
                        pitch_notes.push(expression::body_hit(clock.start_sec+offsets[bi],fx.golpe.as_deref()==Some("Thumb")));
                    }
                    let beat_start = clock.start_sec + offsets[bi];
                    if !ringing.is_empty() {
                        let continues = !beat.rest && !beat.dead_slapped && beat.notes.iter().any(|n| n.let_ring);
                        ringing.retain(|&(v, string), idx| {
                            if v != vi { return true; }
                            let old = &mut pitch_notes[*idx];
                            if !continues || old.start + old.dur < beat_start - 1e-5
                                || beat.notes.iter().any(|n| n.string == string) {
                                return false;
                            }
                            old.dur = old.dur.max(beat_start + dur_sec - old.start);
                            true
                        });
                    }
                    if beat.rest || dur_sec <= 0.0 {
                        continue;
                    }
                    // A GP slap can live on a beat with no <Notes> reference at
                    // all (just <DeadSlapped/>). Turn that notation-only event
                    // into a damped three-low-string body hit so it is audible
                    // on the guitar sources instead of disappearing as a rest.
                    if beat.dead_slapped && beat.notes.is_empty() && !drum {
                        let strings = tuning.len().min(3);
                        for string in 0..strings {
                            pitch_notes.push(PitchEvent {
                                expression:Default::default(),
                                start: beat_start, dur: dur_sec.min(0.12),
                                pitch: tuning[string], velocity: 1.05, bend: None, beat_sec: dur_sec, dead: true,
                                guitar: crate::geoff::Articulation::new(string as i32, false, false, true),
                                vibrato: model::Vibrato::None, trill: None, tremolo: None,
                                arpeggio: beat.arpeggio, pick_stroke: beat.pick_stroke,
                            });
                        }
                    }
                    for n in &beat.notes {
                        let Some(pitch) = note_sounding_midi(n, &tuning, transposition, drum)
                            .map(|m|m+if drum{0}else{fx.octave})
                            .filter(|m| (0..=127).contains(m))
                        else {
                            continue;
                        };
                        let slide_from = slides.remove(&(vi, n.string))
                            .filter(|&(_, end): &(i32, f64)| (end - beat_start).abs() < 0.001);
                        if !drum && !n.dead && n.slide.is_some_and(|s| s.legato) {
                            slides.insert((vi, n.string), (pitch, beat_start + dur_sec));
                        }
                        // Dead / muted (x-notehead) guitar notes are unpitched
                        // percussive hits, not open strings and not silence. Keep
                        // the original string's pitch as the trigger key and emit
                        // a short, soft damped-string attack on the Muted Guitar
                        // channel. Ties, bends and Let Ring do not apply to it.
                        if (n.dead || beat.dead_slapped) && !drum {
                            let key = tuning
                                .get(n.string.max(0) as usize)
                                .copied()
                                .unwrap_or(45)
                                .clamp(0, 127);
                            pitch_notes.push(PitchEvent {
                                expression:Default::default(),
                                start: beat_start,
                                dur: dur_sec.clamp(0.055, 0.14),
                                pitch: key,
                                velocity: if beat.dead_slapped { 1.05 } else { 0.78 },
                                bend: None,
                                beat_sec: dur_sec,
                                dead: true,
                                guitar: crate::geoff::Articulation::new(n.string as i32, false, false, true),
                                vibrato: model::Vibrato::None, trill: None,
                                tremolo: if drum { None } else { beat.tremolo.map(|t| TremoloPlay { step_sec: (quarter_sec / t.strokes_per_quarter.max(1) as f64).clamp(0.012, 0.5) }) },
                                arpeggio: beat.arpeggio, pick_stroke: beat.pick_stroke,
                            });
                            continue;
                        }
                        // Two strings can sustain the same pitch independently.
                        let tie_key = (pitch, n.string);
                        let sustain = n.let_ring && !drum && n.string >= 0 && !n.palm_muted
                            && !n.accent.is_staccato() && !n.accent.is_staccatissimo();
                        if n.tie_destination {
                            // Continue an already sounding note: no second attack.
                            if let Some(&idx) = ties[vi].get(&tie_key) {
                                let end = beat_start + dur_sec;
                                let sounding_until = pitch_notes[idx].start + pitch_notes[idx].dur;
                                if end > sounding_until {
                                    pitch_notes[idx].dur = end - pitch_notes[idx].start;
                                }
                                if sustain { ringing.insert((vi, n.string), idx); }
                                if !n.tie_origin {
                                    ties[vi].remove(&tie_key);
                                }
                                continue;
                            }
                            // Orphan destination (missing origin): play as a normal note.
                        }
                        let mut dur = dur_sec * n.relative_duration.unwrap_or(1.0) as f64;
                        // Technique-sensitive attack and lifetime. These are
                        // applied to each pitch independently so bends/taps can
                        // coexist with normal notes in a chord.
                        let guitar_track = !drum && matches!(program, 24..=31);
                        let mut velocity = if !drum { guitar_dynamic(beat.dynamic.as_deref()) } else { 1.0 };
                        if !drum{
                            if fx.slap{velocity*=1.20;dur*=0.64}
                            if fx.pop{velocity*=1.16;dur*=0.83}
                            if fx.grace.is_some(){velocity*=0.72}
                            if n.right_finger=="P"{velocity*=1.045}
                            else if !n.right_finger.is_empty(){velocity*=0.96}
                        }
                        if n.ghost {
                            // Ghost note: audible pitch, very soft attack.
                            velocity *= 0.32;
                        }
                        let palm_muted = n.palm_muted && !drum;
                        let tapped = n.tapped && !drum;
                        let hopo_destination = n.hopo_destination && !drum;
                        let beat_legato = beat.legato_destination && !drum;
                        let slide_ms = slide_from.map_or(0., |(from, _)| {
                            (32. + 6. * pitch.abs_diff(from) as f32).min(96.).min(dur_sec as f32 * 450.)
                        });
                        if palm_muted {
                            // P.M.: softer, damped chug rather than full ringing sustain.
                            velocity *= if tapped && n.left_tapped { 0.58 * 0.9 } else { 0.58 };
                            dur = (dur * 0.70).max(0.06);
                        } else if tapped {
                            velocity *= if n.left_tapped { 0.81 } else { 0.90 };
                        } else if slide_ms > 0. {
                            velocity *= 0.82;
                        } else if hopo_destination || beat_legato {
                            // Hammer-on/pull-off is not a fresh pick attack: use a
                            // softer legato attack over the previous note's release.
                            velocity *= 0.68;
                        } else if guitar_track && beat.pick_stroke == Some(model::PickStroke::Up) {
                            velocity *= 0.94;
                        }
                        // Expressive note articulations. Staccato shortens the
                        // held lifetime; accents shape attack weight; tenuto keeps
                        // the full written value. The bitmask may combine a dot
                        // with an accent.
                        if n.accent.is_strong() { velocity *= 1.32; }
                        else if n.accent.is_accent() { velocity *= 1.20; }
                        if n.accent.is_tenuto() { velocity *= 1.04; dur = dur.max(dur_sec); }
                        if n.accent.is_staccatissimo() { dur = (dur * 0.25).max(0.045); velocity *= 1.06; }
                        else if n.accent.is_staccato() { dur = (dur * 0.50).max(0.065); velocity *= 1.04; }
                        let vibrato = if drum { model::Vibrato::None } else if fx.bar_vibrato!=model::Vibrato::None{fx.bar_vibrato}else{ n.vibrato };
                        let trill = if drum || pitch == n.trill.unwrap_or(255) as i32 { None } else {
                            n.trill.map(|alternate| TrillPlay { alternate, step_sec: (quarter_sec * 0.25).clamp(0.035, 0.22) })
                        };
                        let tremolo = if drum || trill.is_some() { None } else {
                            beat.tremolo.map(|t| TremoloPlay { step_sec: (quarter_sec / t.strokes_per_quarter.max(1) as f64).clamp(0.012, 0.5) })
                        };
                        let event=PitchEvent {
                            expression:Default::default(),
                            start: beat_start,
                            dur,
                            pitch,
                            velocity,
                            bend: if drum { None } else { n.bend.or(fx.whammy) },
                            beat_sec: dur_sec,
                            dead: false,
                            guitar: crate::geoff::Articulation::new(n.string as i32, palm_muted, hopo_destination || beat_legato || tapped || slide_ms > 0., false)
                                .with_contact(tapped, slide_ms)
                                .with_harmonic(if drum { None } else { n.harmonic.map(|h| h.kind) }),
                            vibrato,
                            trill,
                            tremolo,
                            arpeggio: beat.arpeggio,
                            pick_stroke: beat.pick_stroke,
                        };
                        let idx=if drum{pitch_notes.push(event);pitch_notes.len()-1}else{
                            expression::expand(&mut pitch_notes,event,n,voice,bi,&tuning,transposition)
                        };
                        if sustain { ringing.insert((vi, n.string), idx); }
                        if n.tie_origin {
                            ties[vi].insert(tie_key, idx);
                        } else {
                            ties[vi].remove(&tie_key);
                        }
                    }
                }
            }
          }
        }
        if let Some(track)=track_meta.filter(|t|!t.pedals.is_empty()&&!drum){
            let mut pedal=Vec::new();
            for bar in &timeline.bars{
                if let Some(markers)=track.pedals.get(&bar.mb){
                    for &(p,down) in markers{pedal.push((bar.start_sec+bar.offset(p*bar.quarters),down))}
                }
            }
            pedal.sort_by(|a,b|a.0.total_cmp(&b.0));
            for event in pitch_notes.iter_mut().filter(|e|!e.dead){
                let end=event.start+event.dur;
                let k=pedal.partition_point(|(t,_)|*t<end-1e-7);
                if k>0&&pedal[k-1].1{
                    let release=pedal[k..].iter().find(|(_,down)|!*down).map_or(timeline.total_sec,|p|p.0);
                    event.dur=event.dur.max(release-event.start)
                }
            }
        }
        // Re-group simultaneous pitches with the same lifetime into chord events,
        // preserving each pitch's articulation metadata.
        let mut grouped: std::collections::BTreeMap<(u64, u64), Vec<TrackPitch>> = std::collections::BTreeMap::new();
        for e in pitch_notes {
            let p = TrackPitch {
                expression:e.expression,
                midi: e.pitch,
                velocity: e.velocity,
                bend: e.bend,
                beat_sec: e.beat_sec,
                dead: e.dead,
                guitar: e.guitar,
                vibrato: e.vibrato,
                trill: e.trill,
                tremolo: e.tremolo,
                arpeggio: e.arpeggio,
                pick_stroke: e.pick_stroke,
            };
            grouped.entry((e.start.to_bits(), e.dur.to_bits())).or_default().push(p);
        }
        let mut notes: Vec<TrackNote> = grouped
            .into_iter()
            .map(|((start_bits, dur_bits), mut pitches)| {
                pitches.sort_by_key(|p| (p.midi, p.guitar.string(), p.guitar.harmonic().is_some()));
                pitches.dedup_by_key(|p| (p.midi, p.guitar.string(), p.guitar.harmonic().is_some()));
                TrackNote { start: f64::from_bits(start_bits), dur: f64::from_bits(dur_bits), pitches }
            })
            .collect();
        notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
        let instrument = if drum { "Drum Kit".to_string() } else { instrument_label(program).to_string() };
        result.push(TrackAudio { notes:notes.into(), program, drum, instrument });
    }
    result
}

pub fn extension_of(path: &Path) -> String {
    path.extension().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn detect_format(data: &[u8], ext: &str) -> Result<String> {
    if data.windows(20).any(|w| w == b"FICHIER GUITAR PRO") {
        anyhow::bail!("旧版 Guitar Pro 二进制格式（.gp3/.gp4/.gp5）目前不在 GP Studio 的读取范围内；请用 GP8 另存为 .gp 或 .gpx");
    }
    if data.starts_with(b"PK\x03\x04") && ext == "gp" {
        return Ok("GP8 .gp".to_string());
    }
    if ext == "gpx" {
        return Ok("GPX".to_string());
    }
    if ext == "gpif" || data.starts_with(b"<?xml") || data.starts_with(b"<GPIF") {
        return Ok("GPIF".to_string());
    }
    if ext == "gp" {
        anyhow::bail!("不是有效的 GP8 .gp 容器（应为 ZIP 包）");
    }
    anyhow::bail!("不支持的文件类型 .{ext}；请选择 .gp / .gpx / .gpif")
}

/// Render one page SVG to an opaque RGBA pixmap at a fixed paper density.
#[allow(dead_code)]
fn rasterize(svg_text: &str) -> Result<(Vec<u8>, u32, u32)> {
    let resolver = usvg::FontdbResolver::system();
    let resolvers = usvg::Resolvers { font: &resolver, ..Default::default() };
    let tree = usvg::Tree::from_str(svg_text, &usvg::Options::default(), &resolvers)
        .context("解析 SVG 页面")?;
    let size = tree.size();
    // usvg reports CSS pixels at 96 dpi; convert to our target px/mm.
    let scale = RASTER_PX_PER_MM / (96.0 / 25.4);
    let w = (size.width() * scale).ceil().max(1.0) as u32;
    let h = (size.height() * scale).ceil().max(1.0) as u32;
    if w > 8192 || h > 8192 {
        anyhow::bail!("页面尺寸过大（{w}×{h}）");
    }
    let mut pixmap = tiny_skia::Pixmap::new(w, h).context("分配乐谱页面位图")?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Ok((pixmap.take(), w, h))
}

/// Load a score, render every page, rasterise it and build the transport.
#[allow(dead_code)]
pub fn load_document(ctx: &egui::Context, path: &Path, track: usize, voice: usize, staff: StaffView) -> Result<LoadedDoc> {
    let data = std::fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
    let source=Arc::new(Draft::open(data.into())?);
    let format=source.format(path)?;
    let loaded=source.models(path)?;
    let (layout, model) = (loaded.layout, loaded.model);
    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "score.gp".into());
    let title = loaded.title.unwrap_or_else(|| Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.clone()));
    let artist = loaded.artist.unwrap_or_default();
    let tracks: Vec<String> = layout.tracks.iter().enumerate().map(|(i, t)| {
        t.name.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("轨道 {}", i + 1))
    }).collect();
    if tracks.is_empty() {
        anyhow::bail!("文件里没有可显示的轨道");
    }
    let track = track.min(tracks.len() - 1);
    let mut opts = RenderOptions::default();
    // TAB needs the wider 1.6x spread for legible fret digits. Standard
    // notation is engraved for A4: keep its natural 210 mm width instead of
    // stretching the paper to 324 mm (which shrinks the staff on screen).
    let notation_view = match staff {
        StaffView::Tab => false,
        StaffView::Notation | StaffView::Dual | StaffView::Drums => true,
        StaffView::Auto => !model.tracks.get(track).map(|t| t.tab).unwrap_or(false),
    };
    opts.stretch = if notation_view { 1.0 } else { PLAYER_DEFAULT_STRETCH };
    opts.track = track;
    opts.voice = voice;
    opts.staff = staff.choice();
    let style = PageStyle::a4_10mm();
    let mut pages_geom = Vec::new();
    let mut pages_tex = Vec::new();
    for page in 0..200usize {
        let mut po = opts.clone();
        po.page = page;
        po.all_pages = false;
        po.only_system = None;
        let p = render_page(&layout, &model, &style, &po)?;
        if p.systems.is_empty() { break; }
        let svg_text = svg::to_svg(&p);
        let (pixels, w, h) = rasterize(&svg_text).with_context(|| format!("渲染第 {} 页", page + 1))?;
        let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &pixels);
        let texture = ctx.load_texture(format!("gpstudio-page-{}-{}-{}-{}", page, track, voice, staff.label()), image, TextureOptions::LINEAR);
        pages_tex.push(PageTex { texture, width_mm: p.width_mm as f32, height_mm: p.height_mm as f32 });
        pages_geom.push(p);
    }
    if pages_tex.is_empty() {
        anyhow::bail!("没有渲染出任何页面");
    }
    let timeline = gp_render::timeline::build_with(&layout, &pages_geom, Playback { track, voice })?;
    let tracks_audio = build_track_audio(&layout, &model, &timeline, &tracks, None);
    let layout = Arc::new(layout);
    let model = Arc::new(model);
    Ok(LoadedDoc {
        source,
        info: DocInfo { path: path.to_path_buf(), name, title, artist, format, bars: layout.master_bars.len(), tracks },
        timeline,
        pages: pages_tex,
        tracks_audio,
        layout,
        score_model: model,
    })
}

/// Parse the score once and build only the musical clock + audio events. Page
/// engraving is performed separately by the responsive background renderer,
/// so opening a document never blocks on a fixed-resolution raster pass.
pub fn load_score_for_app(path: &Path) -> Result<LoadedDoc> {
    let data = std::fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
    from_bytes(path, data.into())
}

pub fn from_bytes(path:&Path, data: Arc<[u8]>) -> Result<LoadedDoc> {
    from_draft(path, Arc::new(Draft::open(data)?))
}

pub(crate) fn from_draft(path: &Path, source: Arc<Draft>) -> Result<LoadedDoc> {
    from_revision(path,source,None)
}

/// Only local note edits may reuse other tracks. Adding the first note to
/// an empty bar can move the shared clock, in which case all lanes rebuild.
pub(crate) struct AudioReuse {
    pub clock: Vec<gp_render::timeline::BarClock>,
    pub tracks: Vec<TrackAudio>,
    pub touched: Vec<usize>,
}

pub(crate) fn from_revision(path: &Path, source: Arc<Draft>, reuse:Option<AudioReuse>) -> Result<LoadedDoc> {
    let format=source.format(path)?;
    let loaded=source.models(path)?;
    let (layout, model) = (loaded.layout, loaded.model);
    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "score.gp".into());
    let title = loaded.title.unwrap_or_else(|| Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.clone()));
    let artist = loaded.artist.unwrap_or_default();
    let tracks: Vec<String> = layout.tracks.iter().enumerate().map(|(i, t)| {
        t.name.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("轨道 {}", i + 1))
    }).collect();
    if tracks.is_empty() {
        anyhow::bail!("文件里没有可显示的轨道");
    }
    // Empty pages still produce the complete musical clock (bars/order/tempo);
    // the visible stops are installed when the first track strip arrives.
    let timeline = gp_render::timeline::build_with(&layout, &[], Playback::default())?;
    let tracks_audio = build_track_audio(&layout, &model, &timeline, &tracks, reuse.as_ref());
    let layout = Arc::new(layout);
    let model = Arc::new(model);
    Ok(LoadedDoc {
        source,
        info: DocInfo { path: path.to_path_buf(), name, title, artist, format, bars: layout.master_bars.len(), tracks },
        timeline,
        pages: Vec::new(),
        tracks_audio,
        layout,
        score_model: model,
    })
}

/// Background score loader (same worker+channel pattern as the engraver in
/// `view::RenderService`). Parsing a large score on the UI thread froze the
/// window for hundreds of ms to seconds with no progress or cancel; the
/// parse is pure computation, so it now runs on a daemon worker and the UI
/// polls for its result each frame. Only the newest request is honoured —
/// a slower stale parse is discarded by id.
pub struct ScoreLoader {
    tx: std::sync::mpsc::Sender<(u64, PathBuf)>,
    rx: std::sync::mpsc::Receiver<(u64, Result<LoadedDoc, String>)>,
    next_id: u64,
}

impl ScoreLoader {
    pub fn new() -> Self {
        let (tx, job_rx) = std::sync::mpsc::channel::<(u64, PathBuf)>();
        let (result_tx, rx) = std::sync::mpsc::channel::<(u64, Result<LoadedDoc, String>)>();
        std::thread::Builder::new()
            .name("gp-score-loader".into())
            .spawn(move || {
                let mut job: Option<(u64, PathBuf)> = None;
                loop {
                    if job.is_none() {
                        match job_rx.recv() {
                            Ok(j) => job = Some(j),
                            Err(_) => break,
                        }
                    }
                    // Coalesce: a newer request supersedes a queued one.
                    while let Ok(newer) = job_rx.try_recv() {
                        job = Some(newer);
                    }
                    let Some((id, path)) = job.take() else { continue };
                    let result = load_score_for_app(&path).map_err(|e| format!("{e:#}"));
                    let _ = result_tx.send((id, result));
                }
            })
            .expect("spawn score loader");
        Self { tx, rx, next_id: 0 }
    }

    /// Queue a parse on the worker; returns its request id.
    pub fn submit(&mut self, path: PathBuf) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let _ = self.tx.send((id, path));
        id
    }

    pub fn try_recv(&self) -> Option<(u64, Result<LoadedDoc, String>)> {
        self.rx.try_recv().ok()
    }
}

impl Default for ScoreLoader {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staff_defaults_follow_the_instrument_even_with_placeholder_tuning() {
        for (name, program, kind, expected) in [
            ("Vocal", 27, "leadsynthesizer", StaffView::Notation),
            ("Keys", 27, "electricpiano", StaffView::Notation),
            ("Piano", 0, "", StaffView::Notation),
            ("主音", 30, "electricguitar", StaffView::Tab),
            ("Bass", 33, "", StaffView::Tab),
            ("Clap", 0, "drumkit", StaffView::Drums),
        ] {
            assert_eq!(StaffView::instrument(name, program, false, kind), expected);
        }
    }

    #[test]
    fn written_guitar_dynamics_keep_mf_and_follow_the_score() {
        assert_eq!(guitar_dynamic(None), guitar_dynamic(Some("MF")));
        let levels = ["PPP", "PP", "P", "MP", "MF", "F", "FF", "FFF"].map(|s| guitar_dynamic(Some(s)));
        assert!(levels.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn real_gp8_triplet_hopo_notes_reach_audio_events_with_triplet_timing() {
        let path = Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
        if !path.exists() {
            eprintln!("跳过：缺少 {}", path.display());
            return;
        }
        let ctx = egui::Context::default();
        let doc = load_document(&ctx, path, 2, 0, StaffView::Auto).expect("GP8 triplet fixture loads");
        let track = &doc.tracks_audio[2];
        let mut found = false;
        for w in track.notes.windows(3) {
            let p: Vec<i32> = w.iter().map(|n| n.pitches[0].midi).collect();
            let v: Vec<f32> = w.iter().map(|n| n.pitches[0].velocity).collect();
            if p == [66, 68, 66] && w[1..].iter().all(|n| n.pitches[0].guitar.is_legato()) {
                assert!(v[1] < v[0] && v[2] < v[0], "both finger attacks are softer than the pick");
                // Hammer-on 66->68 and pull-off 68->66: the destination notes are
                // present and marked as soft legato attacks (not dropped).
                let d1 = w[1].start - w[0].start;
                let d2 = w[2].start - w[1].start;
                assert!(d1 > 0.0 && (d1 - d2).abs() < 1e-6, "triplet onsets equally spaced: {d1} vs {d2}");
                for n in w {
                    assert!((n.dur - d1).abs() < 1e-6, "16th-triplet note lasts 1/3 of the old straight-16th value: dur={} step={d1}", n.dur);
                    assert!((n.pitches[0].beat_sec - d1).abs() < 1e-6);
                }
                found = true;
                break;
            }
        }
        assert!(found, "guitar track should contain the 66/68/66 hammer-on/pull-off triplet with all three notes scheduled");
    }
    /// The real fixture has thousands of back-to-back same-pitch cells (the
    /// sequence that used to lose notes): the release of each cell lands on the
    /// exact frame where the next identical pitch starts. Documenting this in a
    /// test makes sure the scheduling regressions stay rooted in real data.
    #[test]
    fn real_score_repeated_pitches_touch_exactly_at_note_boundaries() {
        let path = Path::new(r"E:\re-guitarpro\samples\言って.gpx");
        if !path.exists() { return; }
        let ctx = egui::Context::default();
        let doc = load_document(&ctx, path, 1, 0, StaffView::Auto).expect("load");
        let mut touching_per_track = Vec::new();
        for t in &doc.tracks_audio {
            // Flatten to per-pitch intervals.
            let mut per: std::collections::HashMap<i32, Vec<(f64, f64)>> = std::collections::HashMap::new();
            for n in t.notes.iter() {
                for p in &n.pitches {
                    per.entry(p.midi).or_default().push((n.start, n.start + n.dur));
                }
            }
            let mut touch = 0usize;
            for v in per.values_mut() {
                v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
                for w in v.windows(2) {
                    let gap = w[1].0 - w[0].1;
                    assert!(gap >= -1e-6, "pitched cells should not overlap in this fixture, gap {gap}");
                    if gap.abs() <= 1e-6 { touch += 1; }
                }
            }
            touching_per_track.push(touch);
        }
        assert!(doc.tracks_audio.len() >= 4);
        assert!(touching_per_track[1] >= 100, "clean guitar has many identical back-to-back cells: {touching_per_track:?}");
        assert!(touching_per_track.iter().sum::<usize>() >= 1000, "repeated-pitch cells are pervasive: {touching_per_track:?}");
        // The three consecutive E5 eighths of the clean guitar: 3.0, 3.1667, 3.3333 s.
        let e5: Vec<f64> = doc.tracks_audio[1].notes.iter()
            .filter(|n| n.pitches.iter().any(|p| p.midi == 74) && n.start >= 2.99 && n.start <= 3.34)
            .map(|n| n.start).collect();
        assert!(e5.len() >= 3, "expected three touching E5 cells, got {e5:?}");
        assert!(e5.windows(2).all(|w| (w[1] - w[0] - 1.0 / 6.0).abs() < 0.01));
    }

    /// A GP8 piano owns two physical staves but is one mix track. The bass
    /// clef was engraved without reaching the audio list: opening the piano
    /// produced only the treble right hand. Both hands must feed one track.
    #[test]
    fn real_piano_track_audio_contains_both_treble_and_bass_staves() {
        let path = Path::new(r"F:\guitar tab\Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() { return; }
        let doc = load_score_for_app(path).expect("piano score loads");
        let slots = gp_render::staff_slots_of_track(&doc.layout, 0);
        assert_eq!(slots, vec![0, 1], "piano has right- and left-hand staves");
        let model = &doc.score_model;
        let tuning = &model.tracks[0].tuning;
        let mut written: [std::collections::BTreeSet<i32>; 2] = Default::default();
        let mut bass_onsets: Vec<f64> = Vec::new();
        for (instance, step) in doc.timeline.order.iter().enumerate() {
            let Some(clock) = doc.timeline.bars.get(instance) else { continue; };
            for (hand, slot) in slots.iter().copied().enumerate() {
                let Some(bar) = model.performed_bar(step.mb, slot) else { continue; };
                for voice in &bar.voices {
                    let mut offset = 0.0f64;
                    for beat in voice {
                        let dur = beat.duration.to_f64() * 60.0 / clock.bpm;
                        if !beat.rest && hand == 1 && !beat.notes.is_empty() { bass_onsets.push(clock.start_sec + offset); }
                        for n in &beat.notes {
                            if let Some(p) = note_sounding_midi(n, tuning, 0, false) { written[hand].insert(p); }
                        }
                        offset += dur;
                    }
                }
            }
        }
        assert!(written[0].len() >= 8 && written[1].len() >= 8, "fixture has notes on both hands: {} / {}", written[0].len(), written[1].len());
        let piano = doc.tracks_audio.first().expect("piano mix track");
        let scheduled: std::collections::BTreeSet<i32> = piano.notes.iter().flat_map(|n| n.pitches.iter().map(|p| p.midi)).collect();
        for pitch in written[0].union(&written[1]) {
            assert!(scheduled.contains(pitch), "written piano pitch {pitch} is missing from audio events");
        }
        let left_only: Vec<i32> = written[1].difference(&written[0]).copied().collect();
        assert!(!left_only.is_empty(), "left hand has its own bass-register pitches: {left_only:?}");
        let lowest = *written[1].iter().next().expect("bass pitches");
        assert!(lowest < 60, "left hand reaches below middle C, lowest={lowest}");
        // Left-hand notes also have real onsets within the musical clock, so
        // they actually sound rather than merely decorating the audio pitch set.
        let bass_note_count = piano.notes.iter().filter(|n| n.pitches.iter().any(|p| written[1].contains(&p.midi) && !written[0].contains(&p.midi))).count();
        assert!(bass_note_count >= 10, "bass-only pitches are scheduled as audible events: got {bass_note_count}");
        let first_bass_start = bass_onsets.iter().copied().fold(f64::INFINITY, f64::min);
        let first_bass_audio = piano.notes.iter().filter(|n| n.pitches.iter().any(|p| written[1].contains(&p.midi) && !written[0].contains(&p.midi))).map(|n| n.start).fold(f64::INFINITY, f64::min);
        assert!((first_bass_audio - first_bass_start).abs() < 1e-6, "left-hand first attack is scheduled at its written onset: {first_bass_audio} vs {first_bass_start}");
    }

    #[test]
    fn harmonics_use_the_overtone_pitch_and_carry_their_family_to_the_lane() {
        let tuning = [40, 45, 50, 55, 59, 64];
        let mut natural = model::NoteModel::default();
        natural.string = 0;
        natural.fret = Some(7);
        natural.midi = Some(47); // GPIF's stopped-string Midi, not B3.
        natural.harmonic = Some(model::HarmonicData { kind: model::HarmonicType::Natural, fret: Some(7.0) });
        assert_eq!(note_sounding_midi(&natural, &tuning, 0, false), Some(59), "low E + natural 7th node = B3");
        let natural_art = crate::geoff::Articulation::new(0, false, false, false)
            .with_harmonic(natural.harmonic.map(|h| h.kind));
        assert_eq!(crate::geoff::Articulation::from_tag(natural_art.tag(77)), natural_art);
        assert_eq!(natural_art.harmonic(), Some(model::HarmonicType::Natural));

        let mut pinch = model::NoteModel::default();
        pinch.string = 4; // B string
        pinch.fret = Some(4);
        pinch.midi = Some(63);
        pinch.harmonic = Some(model::HarmonicData { kind: model::HarmonicType::Pinch, fret: Some(24.0) });
        assert_eq!(note_sounding_midi(&pinch, &tuning, 0, false), Some(87), "B3 + fret 4 + HFret24 = D#6");
        let pinch_art = crate::geoff::Articulation::new(4, false, false, false)
            .with_harmonic(pinch.harmonic.map(|h| h.kind));
        assert!(crate::geoff::event_is_harmonic(&gp_sound::MidiMessage::NoteOn { channel: 0, key: 87, velocity: 100, note_id: Some(pinch_art.tag(9)) }));
        assert!(!crate::geoff::event_is_harmonic(&gp_sound::MidiMessage::NoteOn { channel: 0, key: 63, velocity: 100, note_id: Some(crate::geoff::Articulation::new(4, false, false, false).tag(9)) }));
    }

    #[test]
    fn real_guitar_pro_harmonics_survive_into_scheduled_audio() {
        let path = Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
        if !path.exists() { return; }
        let doc = load_score_for_app(path).expect("real harmonic fixture loads");
        let found = doc.tracks_audio.iter().flat_map(|t| t.notes.iter()).flat_map(|n| n.pitches.iter())
            .any(|p| p.midi == 59 && p.guitar.harmonic() == Some(model::HarmonicType::Natural));
        assert!(found, "the low-E natural harmonic must be scheduled as B3 (59), not stopped B2 (47)");
    }

    #[test]
    fn real_guitar_pro_expressive_techniques_reach_scheduled_audio() {
        let path = Path::new(r"F:\guitar tab\Guitar Pro File\星座になれたら.gp");
        if !path.exists() { return; }
        let doc = load_score_for_app(path).expect("expressive real fixture loads");
        let pitches: Vec<&TrackPitch> = doc.tracks_audio.iter().flat_map(|t| t.notes.iter()).flat_map(|n| n.pitches.iter()).collect();
        assert!(pitches.iter().any(|p| p.vibrato == model::Vibrato::Slight), "note vibrato survives parsing");
        assert!(pitches.iter().any(|p| p.trill.is_some_and(|t| t.alternate == 73 && t.step_sec > 0.0)), "trill keeps its absolute alternate MIDI and timing");
        assert!(pitches.iter().any(|p| p.velocity > 1.0), "accent shaping reaches the scheduled velocity");
    }

    #[test]
    fn real_guitar_pro_tremolo_arpeggio_pickstroke_and_slap_reach_audio() {
        let expressive = Path::new(r"F:\guitar tab\Guitar Pro File\さよならテンダー.gp");
        if expressive.exists() {
            let doc = load_score_for_app(expressive).expect("tremolo/arpeggio fixture loads");
            let pitches: Vec<&TrackPitch> = doc.tracks_audio.iter().flat_map(|t| t.notes.iter()).flat_map(|n| n.pitches.iter()).collect();
            assert!(pitches.iter().any(|p| p.arpeggio.is_some()), "explicit rolled chords survive into scheduling");
        }
        let tremolo_file = Path::new(r"F:\guitar tab\Guitar Pro File\Distortion!!.gp");
        if tremolo_file.exists() {
            let doc = load_score_for_app(tremolo_file).expect("tremolo fixture loads");
            let pitches: Vec<&TrackPitch> = doc.tracks_audio.iter().flat_map(|t| t.notes.iter()).flat_map(|n| n.pitches.iter()).collect();
            assert!(pitches.iter().any(|p| p.tremolo.is_some_and(|t| t.step_sec > 0.0)), "guitar tremolo picking becomes repeated attacks");
        }
        let percussion = Path::new(r"F:\guitar tab\カタオモイ kataomoi.gp");
        if percussion.exists() {
            let doc = load_score_for_app(percussion).expect("slap fixture loads");
            let pitches: Vec<&TrackPitch> = doc.tracks_audio.iter().flat_map(|t| t.notes.iter()).flat_map(|n| n.pitches.iter()).collect();
            assert!(pitches.iter().any(|p| p.dead && p.velocity > 1.0), "DeadSlapped is emitted as a harder unpitched hit");
            assert!(pitches.iter().any(|p| p.pick_stroke.is_some()), "PickStroke direction is retained");
        }
    }
}
