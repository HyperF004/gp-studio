//! Score loading and native rasterisation for GP Studio.

use std::path::{Path, PathBuf};
use anyhow::{Context, Result};
use egui::{ColorImage, TextureHandle, TextureOptions};
use gp_layout::PageStyle;
use gp_render::timeline::{Playback, Timeline};
use gp_render::{model, render_page, svg, RenderOptions, StaffChoice, PLAYER_DEFAULT_STRETCH};
use serde::{Deserialize, Serialize};

use crate::rse_fx::FxSpec;

/// 5 px per paper millimetre: sharp at 100% zoom and reasonable at 150%.
const RASTER_PX_PER_MM: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaffView {
    Auto,
    Tab,
    Notation,
}

impl StaffView {
    pub fn label(self) -> &'static str {
        match self { StaffView::Auto => "自动", StaffView::Tab => "TAB", StaffView::Notation => "五线谱" }
    }
    pub fn from_index(i: usize) -> Self {
        match i { 1 => StaffView::Tab, 2 => StaffView::Notation, _ => StaffView::Auto }
    }
    pub fn choice(self) -> StaffChoice {
        match self {
            StaffView::Auto => StaffChoice::Auto,
            StaffView::Tab => StaffChoice::Tab,
            StaffView::Notation => StaffChoice::Notation,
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

pub struct PageTex {
    pub texture: TextureHandle,
    pub width_mm: f32,
    pub height_mm: f32,
}

/// One sounding pitch plus the articulations needed by the playback scheduler.
#[derive(Clone, Debug)]
pub struct TrackPitch {
    pub midi: i32,
    /// Velocity scale (1.0 = normal pluck). Legato destinations, taps and palm
    /// mutes use softer attacks where the SoundFont has no dedicated sample.
    pub velocity: f32,
    /// Bend curve from the score, if this note is bent.
    pub bend: Option<model::BendData>,
    /// Duration of the originating rhythmic beat, used for bend timing offsets.
    pub beat_sec: f64,
}

#[derive(Clone, Debug)]
pub struct TrackNote {
    pub start: f64,
    pub dur: f64,
    pub pitches: Vec<TrackPitch>,
}

#[derive(Clone, Debug)]
struct PitchEvent {
    start: f64,
    dur: f64,
    pitch: i32,
    velocity: f32,
    bend: Option<model::BendData>,
    beat_sec: f64,
}

#[derive(Clone, Debug)]
pub struct TrackAudio {
    pub notes: Vec<TrackNote>,
    pub program: u8,
    pub drum: bool,
    pub instrument: String,
}

pub struct LoadedDoc {
    pub info: DocInfo,
    pub timeline: Timeline,
    pub pages: Vec<PageTex>,
    pub tracks_audio: Vec<TrackAudio>,
    /// Per-track RSE patch/pickup references, aligned with `tracks_audio`.
    pub rse_tracks: Vec<TrackRse>,
}

/// One selectable GP8 RSE sound preset (`<Sounds><Sound>`).
///
/// Modern `.gp` files store a whole preset per sound: name, RSE bank patch,
/// pickup position and its own `<EffectChain>` (direct `<Effect>` children,
/// no rail wrapper). A track can have several presets (e.g. Clean/Overdrive/
/// Tremolo) that were previously invisible because only `<Track><RSE>` was read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RseSound {
    pub name: String,
    pub bank: Option<String>,
    pub pickup: Option<String>,
    pub fx: Vec<FxSpec>,
}

/// One track's RSE references, covering both GPIF generations.
///
/// * Old `.gpx`: `<Track><RSE><BankChanges><BankChange bankId=…>` plus
///   `<EffectChains><EffectChain>` variations. Pickup ids 0/1/2 =
///   neck/middle/bridge.
/// * Modern `.gp`: `<Track><Sounds><Sound><Name>` + `<RSE><SoundbankPatch>`,
///   `<Pickups><OverloudPosition>` and a flat `<EffectChain>`. Every Sound is
///   exposed in `sounds`; the initial/forced sound becomes the active one.
///
/// `bank` / `pickup` / `fx` mirror the active preset for the playback path.
/// GP8's AMOverloud DSP is proprietary; `fx` holds GP Studio's approximations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackRse {
    pub bank: Option<String>,
    pub pickup: Option<String>,
    pub fx: Vec<FxSpec>,
    /// All RSE sound presets found for the track (at least one when a bank/fx
    /// reference exists). Modern GP8 files commonly have 2–4.
    pub sounds: Vec<RseSound>,
    /// Index of the active preset (0 unless `<ForcedSound>` selects another).
    pub active_sound: usize,
}

fn pickup_from_id(id: &str) -> Option<&'static str> {
    match id.trim() {
        "0" => Some("neck"),
        "1" => Some("middle"),
        "2" => Some("bridge"),
        _ => None,
    }
}

fn pickup_from_pickups(pickups: &gp_gpif::Element) -> Option<String> {
    if let Some(pos) = pickups.child_text_ref("OverloudPosition") {
        if let Some(p) = pickup_from_id(pos) {
            return Some(p.to_string());
        }
    }
    pickups
        .children_named("Pickup")
        .find_map(|p| p.attr("id").and_then(pickup_from_id))
        .map(str::to_string)
}

fn collect_effects(el: &gp_gpif::Element, out: &mut Vec<FxSpec>) {
    for child in &el.children {
        if child.name == "Effect" {
            let Some(id) = child.attr("id").map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let params: Vec<f32> = child
                .child_text_ref("Parameters")
                .map(|t| t.split_whitespace().filter_map(|x| x.parse::<f32>().ok()).collect())
                .unwrap_or_default();
            let Some(mut spec) = FxSpec::from_gp_effect(id, &params) else { continue; };
            spec.bypass = child
                .child("ByPass")
                .or_else(|| child.child("Bypass"))
                .map(|b| {
                    let t = b.text.trim();
                    !(t.eq_ignore_ascii_case("false") || t == "0")
                })
                .unwrap_or(false);
            spec.sanitize();
            out.push(spec);
        } else {
            collect_effects(child, out);
        }
    }
}

fn parse_effect_chain(chain: &gp_gpif::Element) -> Vec<FxSpec> {
    let mut fx = Vec::new();
    collect_effects(chain, &mut fx);
    fx
}

/// Read the active effect chain of an RSE block. Supports both the modern flat
/// `<EffectChain><Effect …>` and the legacy `<EffectChains><EffectChain>`.
fn parse_rse_fx(rse: &gp_gpif::Element) -> Vec<FxSpec> {
    if let Some(chain) = rse.child("EffectChain") {
        let fx = parse_effect_chain(chain);
        if !fx.is_empty() {
            return fx;
        }
    }
    if let Some(chains) = rse.child("EffectChains") {
        for chain in chains.children_named("EffectChain") {
            let fx = parse_effect_chain(chain);
            if !fx.is_empty() {
                return fx;
            }
        }
    }
    Vec::new()
}

fn sound_from_element(sound: &gp_gpif::Element, index: usize) -> RseSound {
    let name = sound
        .child_text_ref("Name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("音色 {}", index + 1));
    let Some(rse) = sound.child("RSE") else {
        return RseSound { name, ..RseSound::default() };
    };
    let bank = rse
        .child_text_ref("SoundbankPatch")
        .or_else(|| rse.child_text_ref("Bank"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let pickup = rse.child("Pickups").and_then(pickup_from_pickups);
    let fx = parse_rse_fx(rse);
    RseSound { name, bank, pickup, fx }
}

/// Legacy track-level RSE fields (old `.gpx` with no `<Sounds>`).
fn legacy_track_rse(rse: &gp_gpif::Element) -> (Option<String>, Option<String>, Vec<FxSpec>) {
    let mut bank = rse
        .child_text_ref("Bank")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut pickup = rse.child("Pickups").and_then(pickup_from_pickups);
    if let Some(bc) = rse.child("BankChanges") {
        if let Some(change) = bc.children_named("BankChange").next() {
            if let Some(id) = change.attr("bankId").map(str::trim).filter(|s| !s.is_empty()) {
                bank = Some(id.to_string());
            }
            if let Some(pickups) = change.child("Pickups") {
                if let Some(p) = pickup_from_pickups(pickups) {
                    pickup = Some(p);
                }
            }
        }
    }
    let fx = parse_rse_fx(rse);
    (bank, pickup, fx)
}

/// Read the per-track RSE references from GPIF. Non-GPIF inputs yield an empty
/// list, and the caller falls back to the SoundFont engine for those tracks.
pub(crate) fn extract_rse_tracks(data: &[u8]) -> Vec<TrackRse> {
    let Ok(xml) = gp_gpif::extract_score_xml(data) else { return Vec::new(); };
    let Ok(root) = gp_gpif::xml::parse(&xml) else { return Vec::new(); };
    let Some(tracks) = root.child("Tracks") else { return Vec::new(); };
    tracks
        .children_named("Track")
        .map(|tr| {
            let track_rse = tr.child("RSE");
            let mut sounds: Vec<RseSound> = track_rse
                .and_then(|_| tr.child("Sounds"))
                .map(|sounds| {
                    sounds
                        .children_named("Sound")
                        .enumerate()
                        .map(|(i, s)| sound_from_element(s, i))
                        .collect()
                })
                .unwrap_or_default();
            let (legacy_bank, legacy_pickup, legacy_fx) = match track_rse {
                Some(rse) => legacy_track_rse(rse),
                None => (None, None, Vec::new()),
            };
            // Old .gpx files have no <Sounds>: expose a synthetic single preset so
            // the rest of the app always sees a uniform preset list.
            if sounds.is_empty() && (legacy_bank.is_some() || legacy_pickup.is_some() || !legacy_fx.is_empty()) {
                sounds.push(RseSound {
                    name: "默认 RSE 音色".into(),
                    bank: legacy_bank.clone(),
                    pickup: legacy_pickup.clone(),
                    fx: legacy_fx.clone(),
                });
            }
            let forced = tr
                .child_text_ref("ForcedSound")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(-1);
            let active_sound = if forced >= 0 { forced as usize } else { 0 }.min(sounds.len().saturating_sub(1));
            let active = sounds.get(active_sound);
            let bank = active.and_then(|s| s.bank.clone()).or(legacy_bank);
            let pickup = active.and_then(|s| s.pickup.clone()).or(legacy_pickup);
            let fx = active.map(|s| s.fx.clone()).filter(|fx| !fx.is_empty()).unwrap_or(legacy_fx);
            TrackRse { bank, pickup, fx, sounds, active_sound }
        })
        .collect()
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

/// GP6/GP7/GP8 percussion element id -> GM drum note, indexed by Variation.
/// Mapping derived from the community GPIF reverse-engineering work in alphaTab
/// (PercussionMapper._gp6ElementAndVariationToArticulation).
const DRUM_ELEMENTS: &[&[i32]] = &[
    &[35, 35, 35],       // 0  Kick
    &[38, 91, 37],       // 1  Snare: hit, rim shot, side stick
    &[99, 100, 99],      // 2  Cowbell low
    &[56, 100, 56],      // 3  Cowbell medium
    &[102, 103, 102],    // 4  Cowbell high
    &[43, 43, 43],       // 5  Tom very low
    &[45, 45, 45],       // 6  Tom low
    &[47, 47, 47],       // 7  Tom medium
    &[48, 48, 48],       // 8  Tom high
    &[50, 50, 50],       // 9  Tom very high
    &[42, 92, 46],       // 10 Hi-Hat: closed, half, open
    &[44, 44, 44],       // 11 Pedal Hi-Hat
    &[57, 98, 57],       // 12 Crash medium
    &[49, 97, 49],       // 13 Crash high
    &[55, 95, 55],       // 14 Splash
    &[51, 93, 53],       // 15 Ride: middle, edge, bell
    &[52, 96, 52],       // 16 China
];

fn drum_note(element: Option<i32>, variation: Option<i32>) -> Option<i32> {
    let row = DRUM_ELEMENTS.get(element? as usize)?;
    let var = variation.unwrap_or(0).max(0) as usize;
    Some(row[var.min(row.len() - 1)])
}

/// Resolve a sounding pitch from whichever representation a GPIF flavour uses:
/// explicit Midi (GP8 .gp), string+fret with the track tuning (GPX guitars and
/// basses), Tone+Octave (GPX synth/voice/piano), or TransposedPitch (older GPIF).
fn note_sounding_midi(n: &model::NoteModel, tuning: &[i32], transposition: i32, drum: bool) -> Option<i32> {
    if let Some(m) = n.midi {
        return Some(m);
    }
    if drum {
        if let Some(gm) = drum_note(n.element, n.variation) {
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

fn build_track_audio(
    layout: &gp_layout::Score,
    model: &model::ScoreModel,
    timeline: &Timeline,
    names: &[String],
) -> Vec<TrackAudio> {
    let mut result = Vec::with_capacity(names.len());
    for (ti, name) in names.iter().enumerate() {
        let slot = layout.staff_slot_of_track(ti);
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
        // One active tie map per voice index, persistent across performed bars.
        let mut ties: Vec<std::collections::HashMap<i32, usize>> = Vec::new();
        for (instance, step) in timeline.order.iter().enumerate() {
            let Some(clock) = timeline.bars.get(instance) else { continue; };
            if !(clock.bpm > 0.0) { continue; }
            let Some(mb) = model.master_bars.get(step.mb) else { continue; };
            let Some(bar_id) = mb.bar_ids.get(slot) else { continue; };
            let Some(bar) = model.bars.get(bar_id) else { continue; };
            if ties.len() < bar.voices.len() {
                ties.resize(bar.voices.len(), std::collections::HashMap::new());
            }
            for (vi, voice) in bar.voices.iter().enumerate() {
                // Beat offsets in seconds relative to the start of this bar.
                let mut offsets: Vec<f64> = Vec::with_capacity(voice.len());
                let mut relative = 0.0f64;
                for beat in voice {
                    offsets.push(relative);
                    relative += beat.duration.to_f64() * 60.0 / clock.bpm;
                }
                let bar_end = clock.start_sec + relative;
                for (bi, beat) in voice.iter().enumerate() {
                    let dur_sec = beat.duration.to_f64() * 60.0 / clock.bpm;
                    if beat.rest || dur_sec <= 0.0 {
                        continue;
                    }
                    let beat_start = clock.start_sec + offsets[bi];
                    for n in &beat.notes {
                        if n.ghost {
                            continue;
                        }
                        let Some(pitch) = note_sounding_midi(n, &tuning, transposition, drum)
                            .filter(|m| (0..=127).contains(m))
                        else {
                            continue;
                        };
                        if n.tie_destination {
                            // Continue an already sounding note: no second attack.
                            if let Some(&idx) = ties[vi].get(&pitch) {
                                let end = beat_start + dur_sec;
                                let sounding_until = pitch_notes[idx].start + pitch_notes[idx].dur;
                                if end > sounding_until {
                                    pitch_notes[idx].dur = end - pitch_notes[idx].start;
                                }
                                if !n.tie_origin {
                                    ties[vi].remove(&pitch);
                                }
                                continue;
                            }
                            // Orphan destination (missing origin): play as a normal note.
                        }
                        let mut dur = dur_sec;
                        // Guitar Pro's Let Ring: keep the note sounding until the
                        // next note on the same string in this voice, or the bar end.
                        if n.let_ring && !drum {
                            let mut ring_end = bar_end;
                            'ring: for bj in (bi + 1)..voice.len() {
                                for future in &voice[bj].notes {
                                    if future.string == n.string && !future.ghost {
                                        ring_end = clock.start_sec + offsets[bj];
                                        break 'ring;
                                    }
                                }
                            }
                            if ring_end > beat_start + dur {
                                dur = ring_end - beat_start;
                            }
                        }
                        // Technique-sensitive attack and lifetime. These are
                        // applied to each pitch independently so bends/taps can
                        // coexist with normal notes in a chord.
                        let mut velocity = 1.0f32;
                        let palm_muted = n.palm_muted && !drum;
                        let tapped = n.tapped && !drum;
                        let hopo_destination = n.hopo_destination && !drum;
                        if palm_muted {
                            // P.M.: softer, damped chug rather than full ringing sustain.
                            velocity *= 0.58;
                            dur = (dur * 0.70).max(0.06);
                        } else if tapped {
                            velocity *= 0.90;
                        } else if hopo_destination {
                            // Hammer-on/pull-off is not a fresh pick attack: use a
                            // softer legato attack over the previous note's release.
                            velocity *= 0.68;
                        }
                        let idx = pitch_notes.len();
                        pitch_notes.push(PitchEvent {
                            start: beat_start,
                            dur,
                            pitch,
                            velocity,
                            bend: if drum { None } else { n.bend },
                            beat_sec: dur_sec,
                        });
                        if n.tie_origin {
                            ties[vi].insert(pitch, idx);
                        } else {
                            ties[vi].remove(&pitch);
                        }
                    }
                }
            }
        }
        // Re-group simultaneous pitches with the same lifetime into chord events,
        // preserving each pitch's articulation metadata.
        let mut grouped: std::collections::BTreeMap<(u64, u64), Vec<TrackPitch>> = std::collections::BTreeMap::new();
        for e in pitch_notes {
            let p = TrackPitch {
                midi: e.pitch,
                velocity: e.velocity,
                bend: e.bend,
                beat_sec: e.beat_sec,
            };
            grouped.entry((e.start.to_bits(), e.dur.to_bits())).or_default().push(p);
        }
        let mut notes: Vec<TrackNote> = grouped
            .into_iter()
            .map(|((start_bits, dur_bits), mut pitches)| {
                pitches.sort_by_key(|p| p.midi);
                pitches.dedup_by_key(|p| p.midi);
                TrackNote { start: f64::from_bits(start_bits), dur: f64::from_bits(dur_bits), pitches }
            })
            .collect();
        notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
        let instrument = if drum { "Drum Kit".to_string() } else { instrument_label(program).to_string() };
        result.push(TrackAudio { notes, program, drum, instrument });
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

fn song_meta(data: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(xml) = gp_gpif::extract_score_xml(data) else { return (None, None); };
    let Ok(root) = gp_gpif::xml::parse(&xml) else { return (None, None); };
    let Some(score) = root.child("Score") else { return (None, None); };
    let text = |name: &str| {
        score.child(name).and_then(|c| {
            let t = c.text.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        })
    };
    (text("Title"), text("Artist"))
}

/// Render one page SVG to an opaque RGBA pixmap at a fixed paper density.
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
pub fn load_document(ctx: &egui::Context, path: &Path, track: usize, voice: usize, staff: StaffView) -> Result<LoadedDoc> {
    let data = std::fs::read(path).with_context(|| format!("读取 {}", path.display()))?;
    let ext = extension_of(path);
    let format = detect_format(&data, &ext)?;
    let (layout, model) = model::load(path).context("解析乐谱失败")?;
    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "score.gp".into());
    let song = song_meta(&data);
    let title = song.0.unwrap_or_else(|| Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.clone()));
    let artist = song.1.unwrap_or_default();
    let tracks: Vec<String> = layout.tracks.iter().enumerate().map(|(i, t)| {
        t.name.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("轨道 {}", i + 1))
    }).collect();
    if tracks.is_empty() {
        anyhow::bail!("文件里没有可显示的轨道");
    }
    let track = track.min(tracks.len() - 1);
    let mut opts = RenderOptions::default();
    opts.stretch = PLAYER_DEFAULT_STRETCH;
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
    let tracks_audio = build_track_audio(&layout, &model, &timeline, &tracks);
    let rse_tracks = extract_rse_tracks(&data);
    Ok(LoadedDoc {
        info: DocInfo { path: path.to_path_buf(), name, title, artist, format, bars: layout.master_bars.len(), tracks },
        timeline,
        pages: pages_tex,
        tracks_audio,
        rse_tracks,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rse_bank_and_pickup_are_extracted_from_real_gpx() {
        // Machine-local Guitar Pro fixture; other checkouts simply skip.
        let path = Path::new(r"E:\re-guitarpro\samples\言って.gpx");
        let Ok(data) = std::fs::read(path) else {
            eprintln!("跳过：缺少样本 {}", path.display());
            return;
        };
        let rse = extract_rse_tracks(&data);
        assert_eq!(rse.len(), 6, "six tracks in the fixture");
        assert_eq!(rse[0].bank.as_deref(), Some("Vox-Pad"));
        assert_eq!(rse[1].bank.as_deref(), Some("Strat-Guitar"));
        assert_eq!(rse[1].pickup.as_deref(), Some("bridge"));
        assert_eq!(rse[2].bank.as_deref(), Some("Classic-Guitar"));
        assert_eq!(rse[2].pickup.as_deref(), Some("neck"));
        assert_eq!(rse[3].bank.as_deref(), Some("Pre-Bass"));
        assert_eq!(rse[3].pickup.as_deref(), Some("neck"));
        assert_eq!(rse[4].bank.as_deref(), Some("Strat-Guitar"));
        assert_eq!(rse[4].pickup.as_deref(), Some("neck"));
        assert_eq!(rse[5].bank.as_deref(), Some("Drumkit-Master"));
        // Old GPX has no <Sounds>; a synthetic single preset keeps the API uniform.
        assert!(rse.iter().all(|t| t.sounds.len() == 1 && t.active_sound == 0));
        assert_eq!(rse[0].sounds[0].name, "默认 RSE 音色");
        // GPIF RSE effect chains are mapped to our own approximations, in rail order.
        let names = |i: usize| rse[i].fx.iter().map(|f| f.display_name()).collect::<Vec<_>>();
        assert_eq!(names(0), ["M08_GraphicEQ10Band", "M04_StudioReverbRoomAmbience", "M07_DynamicClassicDynamic"], "Voice chain M08/M04/M07");
        assert_eq!(names(1), ["E03_OverdriveScreamer", "A05_StackBritishVintage", "E30_EqGEq"], "Lead chain E03/A05/E30");
        assert_eq!(names(2), ["E03_OverdriveScreamer", "A05_StackBritishVintage", "E30_EqGEq"], "Rhythm chain");
        assert_eq!(names(3), ["A10_StackClassic", "E31_EqBEq", "E26_CompressorOrange"], "Bass chain A10/E31/E26");
        assert_eq!(names(4), ["A01_ComboTop30", "E30_EqGEq"], "Clean chain A01/E30");
        assert!(rse[1].fx.iter().all(|f| !f.bypass));
        // Drumkit chain is parsed but the drum track is not routed to RSE samples.
        assert_eq!(names(5), ["M06_DynamicAnalogDynamic", "M08_GraphicEQ10Band", "M05_StudioReverbPlatePercussive"]);
    }

    #[test]
    fn plain_bytes_yield_no_rse_references() {
        assert!(extract_rse_tracks(b"not a guitar pro document").is_empty());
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
        assert!(!doc.rse_tracks.is_empty(), "GP8 container still exposes RSE references");
        let mut found = false;
        for w in track.notes.windows(3) {
            let p: Vec<i32> = w.iter().map(|n| n.pitches[0].midi).collect();
            let v: Vec<f32> = w.iter().map(|n| n.pitches[0].velocity).collect();
            if p == [66, 68, 66] && (v[0] - 1.0).abs() < 1e-4 && (v[1] - 0.68).abs() < 1e-4 && (v[2] - 0.68).abs() < 1e-4 {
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
    #[test]
    fn modern_gp_sound_presets_and_chains_are_extracted_and_map_samples() {
        let path = Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
        let Ok(data) = std::fs::read(path) else {
            eprintln!("跳过：缺少样本 {}", path.display());
            return;
        };
        let rse = extract_rse_tracks(&data);
        assert_eq!(rse.len(), 5, "five tracks in the fixture");
        assert_eq!(rse[0].bank.as_deref(), Some("Classic-Lead"));
        assert_eq!(rse[0].sounds.len(), 1);
        assert_eq!(rse[0].fx[0].display_name(), "M08_GraphicEQ10Band");
        // Modern .gp stores multiple sound presets per track under <Sounds>.
        let guitar = &rse[1];
        assert_eq!(guitar.sounds.len(), 2, "Clean + Overdrive presets");
        assert_eq!(guitar.sounds[0].name, "Clean");
        assert_eq!(guitar.sounds[1].name, "Overdrive");
        assert_eq!(guitar.sounds[0].bank.as_deref(), Some("Tele-Guitar"));
        assert_eq!(guitar.sounds[0].pickup.as_deref(), Some("middle"));
        assert_eq!(guitar.sounds[1].pickup.as_deref(), Some("bridge"));
        let ids = |s: &RseSound| s.fx.iter().map(|f| f.display_name()).collect::<Vec<_>>();
        assert_eq!(ids(&guitar.sounds[0]), ["A08_StackModern", "E30_EqGEq", "M03_StudioReverbRoomStudioA"]);
        assert_eq!(guitar.active_sound, 0);
        assert_eq!(guitar.fx.len(), 3, "active preset chain mirrored for playback");
        // A4-ish OverloudPosition (4) has no direct neck/middle/bridge mapping;
        // the sample chooser falls back to the first wave, but the bank still loads.
        assert_eq!(rse[2].bank.as_deref(), Some("Strat-Guitar"));
        assert_eq!(rse[2].sounds.len(), 1);
        assert_eq!(rse[2].sounds[0].bank.as_deref(), Some("Strat-Guitar"));
        assert_eq!(rse[3].fx.iter().map(|f| f.display_name()).collect::<Vec<_>>(), ["A10_StackClassic", "E31_EqBEq", "M06_DynamicAnalogDynamic", "M09_GraphicEQ15Band"]);
        // End-to-end: the modern preset bank now maps real RSE samples (this was
        // the path that previously stayed silent and made effects inaudible).
        let sound = rse[2].sounds.get(rse[2].active_sound).expect("active sound");
        let Some(bank) = sound.bank.clone() else { return; };
        let dir = crate::rse_engine::default_soundbank_dir();
        if !dir.join(format!("{bank}.gp7bank")).exists() {
            eprintln!("跳过：缺少真实音色库 {bank}");
            return;
        }
        let req = crate::rse_engine::RseTrackRequest {
            channel: 0,
            bank,
            pickup: sound.pickup.clone(),
            pitches: vec![52, 55, 59, 64],
        };
        let engine = crate::rse_engine::RseEngine::load(&[req], 48_000, &dir);
        assert!(engine.mapped_channels >= 1, "modern .gp RSE bank should map: {:?}", engine.notes);
        assert!(engine.decoded_samples > 0);
        assert!(!sound.fx.is_empty(), "preset chain available for playback");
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
            for n in &t.notes {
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
}
