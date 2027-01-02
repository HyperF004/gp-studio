//! Note-level view of a score: everything the engraver draws, straight from GPIF.
//!
//! [gp_layout::Score] deliberately keeps only the facts that decide *widths*
//! (beat counts, durations, systems). Drawing needs one level more:
//!
//! * per note - string / fret / written pitch / accidental / tie / dead note;
//! * per beat - rest vs notes, beam state, dots, tuplet;
//! * per bar - clef, simile mark, repeat marks;
//! * per track - string count and tuning (the six TAB lines).
//!
//! All of it comes from the same DOM that gp_layout already parses
//! (gp_gpif::xml::Element), so there is exactly one XML parse per member and no
//! second interpretation of the format.
//!
//! Units follow GPIF: Rat (quarter notes) for durations, MIDI numbers for pitch,
//! and 0-based string indices counted from the **lowest** string. That last one is
//! [观测] on samples/六花救场solo.gp: note id=0 carries String=1, Fret=2, Midi=47
//! and the tuning 40 45 50 55 59 64 gives 45 + 2 = 47, i.e. index 1 = A string.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use gp_gpif::Element;
use gp_layout::Rat;

/// Guitar Pro bend shape. Values are percentages of a whole tone
/// (100 = two semitones); offsets are percentages of the note's beat (0..100).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BendData {
    pub origin: f32,
    pub middle: f32,
    pub dest: f32,
    pub origin_offset: f32,
    pub middle_offset1: f32,
    pub middle_offset2: f32,
    pub dest_offset: f32,
}

/// Slide flags from GPIF's `Slide/Flags` bitmask. A note may combine several:
/// for example `OutDownwards | IntoFromBelow` enters from below and slides
/// out downwards after the attack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlideData {
    /// Bit 1: shift slide to the next note on this string (re-picked).
    pub shift: bool,
    /// Bit 2: legato slide to the next note on this string (no re-attack).
    pub legato: bool,
    /// Bit 4: slide out towards a lower fret after this note.
    pub out_downwards: bool,
    /// Bit 8: slide out towards a higher fret after this note.
    pub out_upwards: bool,
    /// Bit 16: slide into this note from a lower fret.
    pub into_from_below: bool,
    /// Bit 32: slide into this note from a higher fret.
    pub into_from_above: bool,
    /// Bit 64: downward pick scrape out of this note.
    pub out_downwards_scrape: bool,
    /// Bit 128: upward pick scrape out of this note.
    pub out_upwards_scrape: bool,
}

impl SlideData {
    /// Decode GPIF `Slide/Flags`. Unknown / empty masks mean no slide.
    pub fn from_flags(raw: i64) -> Option<Self> {
        let f = raw as u32;
        let data = Self {
            shift: f & 1 != 0,
            legato: f & 2 != 0,
            out_downwards: f & 4 != 0,
            out_upwards: f & 8 != 0,
            into_from_below: f & 16 != 0,
            into_from_above: f & 32 != 0,
            out_downwards_scrape: f & 64 != 0,
            out_upwards_scrape: f & 128 != 0,
        };
        (data != Self::default()).then_some(data)
    }

    /// True when the flag describes a slide that connects this note to the
    /// next one on its string (and therefore needs a destination to draw).
    pub fn connects_next(self) -> bool {
        self.shift || self.legato
    }
}

/// Guitar Pro's harmonic families (GPIF `HarmonicType/HType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HarmonicType {
    Natural,
    Artificial,
    Pinch,
    Tap,
    Semi,
    Feedback,
}

impl HarmonicType {
    /// Parse the spelling GP8 writes into `Property name="HarmonicType"`.
    pub fn from_gpif(text: &str) -> Option<Option<Self>> {
        match text.trim().to_ascii_lowercase().as_str() {
            "noharmonic" | "none" | "" => Some(None),
            "natural" => Some(Some(Self::Natural)),
            "artificial" => Some(Some(Self::Artificial)),
            "pinch" => Some(Some(Self::Pinch)),
            "tap" | "tapped" => Some(Some(Self::Tap)),
            "semi" => Some(Some(Self::Semi)),
            "feedback" => Some(Some(Self::Feedback)),
            _ => None,
        }
    }

    /// Conventional label printed above the note.
    pub fn label(self) -> &'static str {
        match self {
            Self::Natural => "N.H.",
            Self::Artificial => "A.H.",
            Self::Pinch => "P.H.",
            Self::Tap => "T.H.",
            Self::Semi => "S.H.",
            Self::Feedback => "Fdbk.",
        }
    }
}

/// A note played as a harmonic and the touch point that selects its overtone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HarmonicData {
    pub kind: HarmonicType,
    /// GPIF `HarmonicFret/HFret`: the node / touch fret used for the overtone.
    pub fret: Option<f32>,
}

/// Note-level left-hand vibrato (GPIF `<Vibrato>` child).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vibrato {
    #[default]
    None,
    Slight,
    Wide,
}

/// GPIF `<Accent>` is a bitmask, not an enum: 1 staccato, 2 staccatissimo,
/// 4 strong accent, 8 normal accent, 16 tenuto. Bits 1/2 and 4/8 are exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccentFlags(pub u8);

impl AccentFlags {
    pub fn is_staccato(self) -> bool { self.0 & 1 != 0 }
    pub fn is_staccatissimo(self) -> bool { self.0 & 2 != 0 }
    pub fn is_strong(self) -> bool { self.0 & 4 != 0 }
    pub fn is_accent(self) -> bool { self.0 & 8 != 0 }
    pub fn is_tenuto(self) -> bool { self.0 & 16 != 0 }
    pub fn is_empty(self) -> bool { self.0 & 0x1f == 0 }
}

/// Beat-level tremolo picking. GPIF names the stroke value `1/4` (four
/// strokes per quarter) or `1/8` (eight), etc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TremoloPicking {
    pub strokes_per_quarter: u8,
}

impl TremoloPicking {
    pub fn from_gpif(text: &str) -> Option<Self> {
        let (num, den) = text.trim().split_once('/')?;
        if num.trim() != "1" { return None; }
        let den: u8 = den.trim().parse().ok()?;
        (2..=32).contains(&den).then_some(Self { strokes_per_quarter: den })
    }
    pub fn marks(self) -> u8 {
        match self.strokes_per_quarter { 2 => 1, 4 => 2, 8 => 3, 16 => 4, _ => 5 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpeggioDirection { Up, Down }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickStroke { Up, Down }

/// Interval in semitones a harmonic sounds above the open string (natural)
/// or above the stopped note (artificial/pinch/etc.). Guitar Pro stores the
/// node as a (sometimes fractional) touch fret; these thresholds mirror its
/// GPIF playback mapping. Unknown touch positions fall back to the stopped
/// fret instead of silently becoming an octave harmonic.
pub fn harmonic_interval(touch_fret: f32) -> i32 {
    let v = touch_fret;
    if !v.is_finite() { return 0; }
    if (v - 2.4).abs() < 0.05 { return 36; }
    if (v - 2.7).abs() < 0.05 { return 34; }
    if v < 3.0 { return 0; }
    if v <= 3.5 { 31 }
    else if v <= 4.0 { 28 }
    else if v <= 5.0 { 24 }
    else if v <= 6.0 { 34 }
    else if v <= 7.0 { 19 }
    else if v <= 8.5 { 36 }
    else if v <= 9.0 { 28 }
    else if v <= 10.0 { 34 }
    else if v <= 11.0 { 0 }
    else if v <= 12.0 { 12 }
    else if v < 14.0 { 0 }
    else if v <= 15.0 { 34 }
    else if v <= 16.0 { 28 }
    else if v <= 17.0 { 36 }
    else if v <= 18.0 { 0 }
    else if v <= 19.0 { 19 }
    else if v <= 21.0 { 0 }
    else if v <= 22.0 { 36 }
    else if v <= 24.0 { 24 }
    else { 0 }
}

/// GP7/8 InstrumentSet uses half-spaces down from the top staff line.
#[derive(Clone, Copy, Debug)]
pub struct DrumMark {
    pub line: i32,
    pub heads: [Option<crate::glyphs::GlyphCode>; 3],
}

fn kit_marks(track: &Element) -> Vec<Option<DrumMark>> {
    use crate::glyphs::GlyphCode::*;
    let Some(elements) = track.child("InstrumentSet").and_then(|s| s.child("Elements")) else {
        return Vec::new();
    };
    let mut marks = Vec::new();
    for element in elements.children_named("Element") {
        let Some(arts) = element.child("Articulations") else { continue };
        for art in arts.children_named("Articulation") {
            let mut heads = [None; 3];
            for (slot, name) in heads.iter_mut().zip(art.child_text_ref("Noteheads").unwrap_or("").split_whitespace()) {
                *slot = match name {
                    "noteheadBlack" => Some(NoteBlack),
                    "noteheadHalf" => Some(NoteHalf),
                    "noteheadWhole" => Some(NoteWhole),
                    "noteheadXBlack" | "noteheadXHalf" | "noteheadXWhole" => Some(NoteX),
                    "noteheadCircleX" => Some(CircleX),
                    "noteheadCircleSlash" => Some(CircleSlash),
                    "noteheadDiamondWhite" => Some(DiamondWhite),
                    "noteheadHeavyX" => Some(HeavyX),
                    "noteheadHeavyXHat" => Some(HeavyXHat),
                    "noteheadTriangleUpBlack" => Some(TriangleUpBlack),
                    _ => None,
                };
            }
            marks.push(art.child_text_ref("StaffLine").and_then(|v| v.trim().parse::<i32>().ok())
                .filter(|v| (-64..=64).contains(v)).map(|line| DrumMark { line, heads }));
        }
    }
    marks
}

/// One drawn note.
#[derive(Clone, Debug, Default)]
pub struct NoteModel {
    pub ornament: Option<String>,
    pub left_finger: String,
    pub right_finger: String,
    pub articulation_index: Option<usize>,
    pub drum_mark: Option<DrumMark>,
    /// 0-based index from the **lowest** string.
    pub string: i32,
    pub fret: Option<i32>,
    /// Sounding pitch (Property name="Midi").
    pub midi: Option<i32>,
    /// Written pitch (Property name="TransposedPitch"): (step 0..6, octave, accidental -1/0/1).
    pub written: Option<(i32, i32, i32)>,
    /// GPX chromatic pitch class from Property name="Tone"/<Step> (0 = C, 11 = B).
    /// Guitar Pro omits Tone for C-based notes; note_from fills it from the
    /// note's Accidental (missing + Natural = 0, missing + Sharp = 1, missing + Flat = 11).
    pub tone: Option<i32>,
    /// GPX written octave from Property name="Octave"/<Number>.
    pub octave: Option<i32>,
    /// GPX percussion element id from Property name="Element"/<Element>.
    pub element: Option<i32>,
    /// GPX percussion variation id from Property name="Variation"/<Variation>.
    pub variation: Option<i32>,
    /// Sharp / Natural / Flat from Property name="Element"; None = nothing drawn.
    pub accidental: Option<String>,
    pub tie_origin: bool,
    pub tie_destination: bool,
    /// Ghost note: played very softly, shown in parentheses in TAB. GPIF marks
    /// it either with a note-level `<AntiAccent>normal</AntiAccent>` child
    /// (what Guitar Pro 8 writes) or a `<Property name="Ghost"><Enable/></Property>`.
    pub ghost: bool,
    /// Dead / muted note: unpitched percussive hit, drawn with an x notehead in
    /// notation and an x in TAB. GPIF stores it as `<Property name="Muted"><Enable/></Property>`
    /// (also tolerate `Dead`).
    pub dead: bool,
    /// Start of a hammer-on / pull-off pair (GPIF HopoOrigin).
    pub hopo_origin: bool,
    /// End of a hammer-on / pull-off pair (GPIF HopoDestination).
    pub hopo_destination: bool,
    /// Sound produced by tapping (GPIF Tapped / LeftHandTapped).
    pub tapped: bool,
    pub left_tapped: bool,
    /// Note may ring across following beats (GPIF <LetRing />).
    pub let_ring: bool,
    /// Resolved display mark on a HOPO origin: "H" or "P".
    pub hopo_mark: Option<&'static str>,
    /// Palm-muted (P.M.) note: GPIF PalmMuted property.
    pub palm_muted: bool,
    /// Harmonic type and touch fret, when this note is played as an overtone.
    /// GPIF stores these as Harmonic/HarmonicType/HarmonicFret properties;
    /// the written fret is the stopped position, not necessarily the sound.
    pub harmonic: Option<HarmonicData>,
    /// Left-hand vibrato child (`None` is represented by `Vibrato::None`).
    pub vibrato: Vibrato,
    /// Staccato / accents / tenuto bitmask from the note's `<Accent>` child.
    pub accent: AccentFlags,
    /// Alternate MIDI pitch for `<Trill>`, if this note is a trill.
    pub trill: Option<u8>,
    /// Per-note relative sounding duration (`<Duration>` child, usually absent).
    pub relative_duration: Option<f32>,
    /// Bend curve, present when GPIF Bended is enabled.
    pub bend: Option<BendData>,
    /// Sliding techniques from GPIF's `Slide/Flags` bitmask (None = no slide).
    pub slide: Option<SlideData>,
}

/// One beat of one voice.
#[derive(Clone, Debug, Default)]
pub struct BeatModel {
    pub rhythm: Option<i64>,
    pub duration: Rat,
    pub dots: i64,
    pub tuplet: Option<(i64, i64)>,
    pub rest: bool,
    pub notes: Vec<NoteModel>,
    /// Beam text: "Begin" / "Continue" / "End" / absent.
    pub beam: Option<String>,
    /// `<TransposedPitchStemOrientation>`: `Upward` / `Downward` / `Undefined`.
    /// This is GP8's own engraving choice, preferred over the staff-position
    /// heuristic when it is present.
    pub stem_orientation: Option<String>,
    pub chord_id: Option<String>,
    pub has_freetext: bool,
    pub text: String,
    pub lyric: String,
    pub annotations: Vec<String>,
    pub performance: Performance,
    pub hairpin: Option<String>,
    pub fade: Option<String>,
    /// GPIF `<Slashed/>`: rhythmic slash notation. Guitar Pro still stores the
    /// sounding notes on these beats; only the engraved noteheads are omitted.
    /// The renderer substitutes a slash while playback uses the real notes.
    pub slashed: bool,
    /// First beat of a continuous palm-mute run (annotated across bars).
    pub palm_mute_start: bool,
    /// Last beat of a continuous palm-mute run.
    pub palm_mute_end: bool,
    /// Beat-level tremolo picking density.
    pub tremolo: Option<TremoloPicking>,
    /// Explicit arpeggiated chord (`<Arpeggio>Up/Down</Arpeggio>`).
    pub arpeggio: Option<ArpeggioDirection>,
    /// Right-hand pick direction hint from Beat/Properties/PickStroke.
    pub pick_stroke: Option<PickStroke>,
    /// Written beat dynamics, independent of local note accents.
    pub dynamic: Option<String>,
    /// Unpitched dead slap / muted strum (`<DeadSlapped />`).
    pub dead_slapped: bool,
    /// Beat-level phrase legato endpoints (`<Legato origin/destination>`).
    pub legato_origin: bool,
    pub legato_destination: bool,
}

#[derive(Default,Clone,Debug)]
pub struct Performance {
    pub slap:bool,pub pop:bool,pub rasgueado:bool,pub brush:Option<ArpeggioDirection>,
    pub golpe:Option<String>,pub grace:Option<String>,pub wah:Option<bool>,
    pub bar_vibrato:Vibrato,pub whammy:Option<BendData>,pub octave:i32,

}
impl Performance{
    fn read(b:&Element)->Self{
        let prop=|k:&str|b.child("Properties")?.children_named("Property").find(|p|p.attr("name")==Some(k));
        Self{
            slap:prop("Slapped").is_some(),pop:prop("Popped").is_some(),rasgueado:prop("Rasgueado").is_some(),
            brush:prop("Brush").and_then(|p|match p.child_text_ref("Direction")?{
                "Up"=>Some(ArpeggioDirection::Up),"Down"=>Some(ArpeggioDirection::Down),_=>None}),
            golpe:b.child_text("Golpe"),grace:b.child_text("GraceNotes"),
            wah:b.child_text_ref("Wah").map(|s|s=="Open"),
            octave:match b.child_text_ref("Ottavia"){Some("8va")=>12,Some("8vb")=>-12,Some("15ma")=>24,Some("15mb")=>-24,_=>0},
            bar_vibrato:match prop("VibratoWTremBar").and_then(|p|p.child_text_ref("Strength")){
                Some("Wide")=>Vibrato::Wide,Some("Slight")=>Vibrato::Slight,_=>Vibrato::None},
            whammy:b.child("Whammy").map(|w|{
                let val=|k:&str,default:f32|w.attr(k).and_then(|s|s.parse::<f32>().ok()).filter(|x|x.is_finite()).unwrap_or(default);
                BendData{origin:val("originValue",0.),middle:val("middleValue",-100.),dest:val("destinationValue",0.),
                    origin_offset:val("originOffset",0.),middle_offset1:val("middleOffset1",50.),middle_offset2:val("middleOffset2",50.),dest_offset:val("destinationOffset",100.)}
            }),

        }
    }
}
fn beat_annotations(b:&gp_gpif::Element)->Vec<String>{
    let mut out=Vec::new();
    for k in ["Hairpin","Fadding","Ottavia","GraceNotes"] {
        if let Some(v)=b.child_text_ref(k){
            out.push(match v.trim(){
                "Crescendo" | "FadeIn"=>"<", "Decrescendo" | "FadeOut"=>">","VolumeSwell"=>"<>",
                "BeforeBeat"=>"gr.", "OnBeat"=>"gr+",s=>s
            }.to_owned());
        }
    }
    if let Some(ms)=b.child_text_ref("Timer").and_then(|s|s.parse::<u64>().ok()){out.push(format!("{}:{:02}",ms/60000,ms/1000%60))}
    if let Some(g)=b.child_text_ref("Golpe"){out.push(if g=="Thumb"{"golpe p"}else{"golpe i"}.into())}
    if let Some(w)=b.child_text_ref("Wah"){out.push(if w=="Open"{"wah o"}else{"wah +"}.into())}
    if b.child("Whammy").is_some(){out.push("dip".into())}
    if let Some(props)=b.child("Properties"){
        for p in props.children_named("Property"){
            match p.attr("name"){
                Some("Slapped")=>out.push("S".into()),Some("Popped")=>out.push("P".into()),
                Some("VibratoWTremBar")=>out.push(if p.child_text_ref("Strength")==Some("Wide"){"bar ~~"}else{"bar ~"}.into()),
                Some("BarreFret")=>{
                    let half=props.children_named("Property").any(|q|q.attr("name")==Some("BarreString") && q.child_text_ref("String")==Some("1"));
                    out.push(format!("{}{}",if half{"1/2 B"}else{"B"},p.child_text_ref("Fret").unwrap_or("")))
                }
                Some("Rasgueado")=>out.push("rasg.".into()),
                Some("Brush")=>out.push(if p.child_text_ref("Direction")==Some("Up"){"↑"}else{"↓"}.into()),
                _=>{}
            }
        }
    }
    out
}
fn measure_marks(m:&Element)->Vec<String>{
    let mut marks=Vec::new();
    if let Some(v)=m.child_text("AlternateEndings"){marks.push(format!("{v}."))}
    if m.child("FreeTime").is_some(){marks.push("Free".into())}
    if m.child_text_ref("TripletFeel").is_some_and(|s|s.trim()!="NoTripletFeel"){marks.push("Swing".into())}
    if let Some(d)=m.child("Directions"){marks.extend(d.children.iter().map(|c|c.text.clone()))}

    marks
}
impl BeatModel {
    /// Written note value before the tuplet scaling, in quarter notes.
    ///
    /// `duration` is the performed length (`nominal * den / num`). Glyph
    /// choice and stem/flag counts must use the written value instead: a
    /// triplet eighth lasts 1/3 of a quarter but is still drawn with an eighth
    /// rest / one beam, and a half-note triplet is still a hollow half note.
    pub fn nominal_quarters(&self) -> f64 {
        let d = self.duration.to_f64();
        match self.tuplet {
            Some((num, den)) if num > 0 && den > 0 => d * num as f64 / den as f64,
            _ => d,
        }
    }
}

/// One bar of one track slot.
#[derive(Clone, Debug, Default)]
pub struct BarModel {
    pub clef: Option<String>,
    pub simile: Option<String>,
    pub voices: Vec<Vec<BeatModel>>,
}

/// One master bar (a measure across all tracks).
#[derive(Clone, Debug, Default)]
pub struct MasterBarModel {
    pub index: usize,
    pub time: Option<String>,
    pub accidentals: i64,
    /// Bars ids, one per track slot.
    pub bar_ids: Vec<i64>,
    pub section: String,
    pub double_bar: bool,
    pub marks: Vec<String>,
    pub fermatas: Vec<Rat>,
    pub repeat_start: bool,
    pub repeat_end: bool,
    pub anacrusis: bool,
}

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

pub fn drum_note(element: Option<i32>, variation: Option<i32>) -> Option<i32> {
    let row = DRUM_ELEMENTS.get(element? as usize)?;
    let var = variation.unwrap_or(0).max(0) as usize;
    Some(row[var.min(row.len() - 1)])
}

// RSE knobs are normalized, not milliseconds. Only follow presets with an
// explicit time in the label and a digital delay in their effect chain.
fn sound_delays(track: &Element) -> BTreeMap<usize, Vec<(f64, u32)>> {
    let mut presets = BTreeMap::new();
    for sound in track.child("Sounds").into_iter().flat_map(|s| s.children_named("Sound")) {
        let Some(name) = sound.child_text_ref("Name") else { continue };
        let chain = sound.child("RSE").and_then(|s| s.child("EffectChain"));
        if !chain.is_some_and(|c| c.children_named("Effect")
            .any(|e| e.attr("id") == Some("M12_DelayDigitalDelay"))) { continue; }
        let label = sound.child_text_ref("Label").unwrap_or("").to_ascii_lowercase();
        let Some((prefix, _)) = label.split_once("ms") else { continue };
        let time = prefix.trim_end().rsplit(|c: char| !c.is_ascii_digit()).next()
            .and_then(|s| s.parse::<u32>().ok()).filter(|ms| (10..=2000).contains(ms));
        if let Some(ms) = time { presets.insert(name, ms); }
    }
    let mut changes = BTreeMap::<usize, Vec<(f64, u32)>>::new();
    if presets.is_empty() { return changes; }
    for a in track.child("Automations").into_iter().flat_map(|s| s.children_named("Automation")) {
        if a.child_text_ref("Type") != Some("Sound") { continue; }
        let Some(bar) = a.child_text_ref("Bar").and_then(|s| s.parse().ok()) else { continue };
        let Some(pos) = a.child_text_ref("Position").and_then(|s| s.parse::<f64>().ok())
            .filter(|p| p.is_finite() && *p >= 0.) else { continue };
        let Some(name) = a.child_text_ref("Value").and_then(|v| v.split(';').nth(1)) else { continue };
        changes.entry(bar).or_default().push((pos, presets.get(name).copied().unwrap_or(0)));
    }
    changes
}

/// One track: display name, tuning, and whether it looks like a stringed staff.
#[derive(Clone, Debug, Default)]
pub struct TrackModel {
    pub diagrams: BTreeMap<usize, BTreeMap<String,crate::chords::Shape>>,
    pub chords: BTreeMap<usize, BTreeMap<String,String>>,
    /// Sound switches by bar: quarter-note offset and explicit delay in milliseconds (0 = off).
    pub delays: BTreeMap<usize, Vec<(f64, u32)>>,
    pub pedals: BTreeMap<usize,Vec<(f64,bool)>>,
    pub capo: i32,
    pub instrument_type: String,
    pub name: String,
    pub strings: usize,
    /// MIDI numbers, low to high as written by GPIF.
    pub tuning: Vec<i32>,
    /// True when the instrument reads as a guitar/bass family (tablature candidate).
    pub tab: bool,
    /// General MIDI program declared by the track, when present (0-based).
    pub midi_program: Option<u8>,
    /// True when <GeneralMidi table="Percussion"> marks a drum track.
    pub percussion: bool,
    /// Sounding = written + transposition (GPX <PartSounding>/<TranspositionPitch>).
    pub transposition: i32,
}

/// Everything the renderer needs beyond [gp_layout::Score].
#[derive(Clone, Debug, Default)]
pub struct ScoreModel {
    pub tracks: Vec<TrackModel>,
    pub master_bars: Vec<MasterBarModel>,
    pub bars: BTreeMap<i64, BarModel>,
    /// Rhythm id -> duration in quarter notes (gp_layout::score::RhythmMeta::duration).
    pub rhythm_values: BTreeMap<i64, Rat>,
    /// Rhythm id -> (dots, tuplet) so the dot glyph can be placed.
    pub rhythm_meta: BTreeMap<i64, (i64, Option<(i64, i64)>)>,
}

impl ScoreModel {
    /// Read the note-level model out of an already parsed GPIF DOM.
    pub fn from_dom(root: &Element) -> Result<ScoreModel> {
        let mut rhythm_values = BTreeMap::new();
        let mut rhythm_meta = BTreeMap::new();
        if let Some(container) = root.child("Rhythms") {
            for r in container.children_named("Rhythm") {
                let Some(id) = id_of(r) else { continue };
                let nv = r.child("NoteValue").map(|c| c.text.trim().to_string());
                let dots = r
                    .child("AugmentationDot")
                    .map_or(0, |d| d.attr("count").and_then(|c| c.trim().parse::<i64>().ok()).unwrap_or(1));
                // GP8: <PrimaryTuplet num="3" den="2"/> / <SecondaryTuplet .../>;
                // legacy: <Tuplet><Num>3</Num><Den>2</Den></Tuplet>.
                let tuplet = gp_layout::score::rhythm_tuplet(r);
                let meta = gp_layout::score::RhythmMeta {
                    note_value: nv,
                    dots,
                    tuplet,
                };
                rhythm_values.insert(id, meta.duration());
                rhythm_meta.insert(id, (dots, tuplet));
            }
        }

        let mut note_map: BTreeMap<i64, NoteModel> = BTreeMap::new();
        if let Some(container) = root.child("Notes") {
            for n in container.children_named("Note") {
                let Some(id) = id_of(n) else { continue };
                note_map.insert(id, note_from(n));
            }
        }

        let mut beat_index: BTreeMap<i64, BeatModel> = BTreeMap::new();
        if let Some(container) = root.child("Beats") {
            for b in container.children_named("Beat") {
                let Some(id) = id_of(b) else { continue };
                let rhythm = b
                    .child("Rhythm")
                    .and_then(|r| r.attr("ref"))
                    .and_then(|s| s.trim().parse::<i64>().ok());
                let duration = rhythm
                    .and_then(|r| rhythm_values.get(&r).copied())
                    .unwrap_or(Rat::ZERO);
                let (dots, tuplet) = rhythm
                    .and_then(|r| rhythm_meta.get(&r).copied())
                    .unwrap_or((0, None));
                let notes: Vec<NoteModel> = b
                    .child_text_ref("Notes")
                    .map(ints)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|n| *n >= 0)
                    .filter_map(|n| note_map.get(&n).cloned())
                    .collect();
                let dead_slapped = b.child("DeadSlapped").is_some();
                let legato = b.child("Legato");
                let legato_origin = legato.and_then(|l| l.attr("origin")).is_some_and(|v| v.eq_ignore_ascii_case("true"));
                let legato_destination = legato.and_then(|l| l.attr("destination")).is_some_and(|v| v.eq_ignore_ascii_case("true"));
                let tremolo = b.child_text("Tremolo").and_then(|s| TremoloPicking::from_gpif(&s));
                let arpeggio = b.child_text("Arpeggio").and_then(|s| match s.trim() {
                    "Up" => Some(ArpeggioDirection::Up),
                    "Down" => Some(ArpeggioDirection::Down),
                    _ => None,
                });
                let pick_stroke = b.child("Properties").and_then(|p| {
                    p.children_named("Property").find(|pr| pr.attr("name") == Some("PickStroke"))
                        .and_then(|pr| pr.child_text_ref("Direction"))
                        .and_then(|s| match s.trim() { "Up" => Some(PickStroke::Up), "Down" => Some(PickStroke::Down), _ => None })
                });
                beat_index.insert(
                    id,
                    BeatModel {
                        rhythm,
                        duration,
                        dots,
                        tuplet,
                        rest: notes.is_empty() && !dead_slapped,
                        notes,
                        beam: b.child_text("Beam").map(|s| s.trim().to_string()),
                        stem_orientation: b
                            .child_text("TransposedPitchStemOrientation")
                            .map(|s| s.trim().to_string()),
                        chord_id: b.child_text("Chord").map(|s| s.trim().to_owned()),
                        has_freetext: b.child("FreeText").is_some(),
                        text: b.child_text("FreeText").unwrap_or_default(),
                        lyric: b.child("Lyrics").and_then(|l|l.child_text("Line")).unwrap_or_default(),
                        annotations: beat_annotations(b),
                        performance: Performance::read(b),
                        hairpin:b.child_text("Hairpin"),
                        fade:b.child_text("Fadding"),
                        slashed: b.child("Slashed").is_some(),
                        palm_mute_start: false,
                        palm_mute_end: false,
                        dynamic: b.child_text("Dynamic"),
                        tremolo, arpeggio, pick_stroke, dead_slapped, legato_origin, legato_destination,
                    },
                );
            }
        }

        let mut voices: BTreeMap<i64, Vec<BeatModel>> = BTreeMap::new();
        if let Some(container) = root.child("Voices") {
            for v in container.children_named("Voice") {
                let Some(id) = id_of(v) else { continue };
                let beats = v
                    .child_text_ref("Beats")
                    .map(ints)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|b| *b >= 0)
                    .filter_map(|b| beat_index.get(&b).cloned())
                    .collect();
                voices.insert(id, beats);
            }
        }

        let mut bars = BTreeMap::new();
        if let Some(container) = root.child("Bars") {
            for b in container.children_named("Bar") {
                let Some(id) = id_of(b) else { continue };
                let voice_models = b
                    .child_text_ref("Voices")
                    .map(ints)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|v| *v >= 0)
                    .map(|v| voices.get(&v).cloned().unwrap_or_default())
                    .collect();
                bars.insert(
                    id,
                    BarModel {
                        clef: text_of(b, "Clef"),
                        simile: text_of(b, "SimileMark"),
                        voices: voice_models,
                    },
                );
            }
        }

        // HopoOrigin says a hammer-on or pull-off starts here; the direction is
        // decided by the next note on the same string (higher = hammer-on H,
        // lower = pull-off P). Chains naturally mark each origin.
        for bar in bars.values_mut() {
            for voice in &mut bar.voices {
                let beat_count = voice.len();
                for bi in 0..beat_count {
                    let note_count = voice[bi].notes.len();
                    for ni in 0..note_count {
                        if !voice[bi].notes[ni].hopo_origin {
                            continue;
                        }
                        let (mark, dest_pos) = {
                            let origin = &voice[bi].notes[ni];
                            let string = origin.string;
                            let mut mark = "H";
                            let mut dest_pos = None;
                            'search: for bj in (bi + 1)..beat_count {
                                for (di, dest) in voice[bj].notes.iter().enumerate() {
                                    if dest.string == string && !dest.ghost && !dest.dead {
                                        let lower = match (origin.fret, dest.fret) {
                                            (Some(a), Some(b)) => b < a,
                                            _ => match (origin.midi, dest.midi) {
                                                (Some(a), Some(b)) => b < a,
                                                _ => false,
                                            },
                                        };
                                        if lower {
                                            mark = "P";
                                        }
                                        dest_pos = Some((bj, di));
                                        break 'search;
                                    }
                                }
                            }
                            (mark, dest_pos)
                        };
                        voice[bi].notes[ni].hopo_mark = Some(mark);
                        // Some older GP8 files only write HopoOrigin. The next
                        // same-string note is still the legato destination, so
                        // record that fact for both slur drawing and playback.
                        if let Some((bj, di)) = dest_pos {
                            voice[bj].notes[di].hopo_destination = true;
                        }
                    }
                }
            }
        }

        let mut master_bars = Vec::new();
        if let Some(container) = root.child("MasterBars") {
            for (index, mb) in container.children_named("MasterBar").enumerate() {
                let repeat = mb.child("Repeat");
                master_bars.push(MasterBarModel {
                    index,
                    time: text_of(mb, "Time"),
                    accidentals: mb
                        .child("Key")
                        .and_then(|k| k.child_text_ref("AccidentalCount"))
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .unwrap_or(0),
                    bar_ids: mb.child_text_ref("Bars").map(ints).unwrap_or_default(),
                    double_bar: mb.child("DoubleBar").is_some(),
                    marks: measure_marks(mb),
                    fermatas: mb.child("Fermatas").into_iter().flat_map(|f|f.children_named("Fermata"))
                        .filter_map(|f| {let (a,b)=f.child_text_ref("Offset")?.split_once('/')?;
                            let d=b.parse::<i64>().ok()?; (d>0).then(||Rat::new(a.parse::<i64>().ok()?.checked_mul(4)?,d).into()).flatten()}).collect(),
                    section: mb.child("Section").and_then(|s|s.child_text("Text")).unwrap_or_default(),
                    repeat_start: repeat
                        .and_then(|r| r.attr("start"))
                        .map(|v| v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false),
                    repeat_end: repeat
                        .and_then(|r| r.attr("end"))
                        .map(|v| v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false),
                    anacrusis: mb.child("Anacrusis").is_some(),
                });
            }
        }

        // Palm-mute runs: mark the first and last beat of each uninterrupted
        // sequence of P.M. notes, across barlines, so one dashed line with a
        // single "P.M." label spans the whole run.
        let mut pm_starts: Vec<(i64, usize, usize)> = Vec::new();
        let mut pm_ends: Vec<(i64, usize, usize)> = Vec::new();
        if let Some(first) = master_bars.first() {
            let slots = first.bar_ids.len();
            for slot in 0..slots {
                for vi in 0..4 {
                    let mut prev_muted = false;
                    let mut last_muted: Option<(i64, usize, usize)> = None;
                    for mb in &master_bars {
                        let Some(bid) = mb.bar_ids.get(slot).copied() else { prev_muted = false; last_muted = None; continue; };
                        let Some(bar) = bars.get(&bid) else { prev_muted = false; last_muted = None; continue; };
                        let Some(voice) = bar.voices.get(vi) else { prev_muted = false; continue; };
                        for (bi, beat) in voice.iter().enumerate() {
                            let muted = beat.notes.iter().any(|n| n.palm_muted);
                            if muted && !prev_muted {
                                pm_starts.push((bid, vi, bi));
                            }
                            if !muted && prev_muted {
                                if let Some(pos) = last_muted.take() {
                                    pm_ends.push(pos);
                                }
                            }
                            if muted {
                                last_muted = Some((bid, vi, bi));
                            }
                            prev_muted = muted;
                        }
                    }
                    if let Some(pos) = last_muted {
                        pm_ends.push(pos);
                    }
                }
            }
        }
        for (bid, vi, bi) in pm_starts {
            if let Some(beat) = bars.get_mut(&bid).and_then(|b| b.voices.get_mut(vi)).and_then(|v| v.get_mut(bi)) {
                beat.palm_mute_start = true;
            }
        }
        for (bid, vi, bi) in pm_ends {
            if let Some(beat) = bars.get_mut(&bid).and_then(|b| b.voices.get_mut(vi)).and_then(|v| v.get_mut(bi)) {
                beat.palm_mute_end = true;
            }
        }

        let mut tracks = Vec::new();
        let mut first_slot = 0;
        if let Some(container) = root.child("Tracks") {
            for t in container.children_named("Track") {
                let (mut strings, mut tuning) = t
                    .child("Staves")
                    .and_then(|s| s.child("Staff"))
                    .map(tuning_of)
                    .unwrap_or((0, Vec::new()));
                // GPX stores the string tuning directly on the Track's Properties,
                // while older GPIF stores it on Staff/Properties.
                if tuning.is_empty() {
                    let (s2, t2) = tuning_of(t);
                    if !t2.is_empty() {
                        strings = s2;
                        tuning = t2;
                    }
                }
                let instrument_ref = t
                    .child("Instrument")
                    .and_then(|i| i.attr("ref"))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let tab = !tuning.is_empty()
                    || instrument_ref.contains("gtr")
                    || instrument_ref.contains("bass")
                    || instrument_ref.contains("guitar")
                    || t.child("InstrumentSet")
                        .and_then(|i| i.child("Type"))
                        .map(|c| {
                            let v = c.text.trim().to_ascii_lowercase();
                            v.contains("guitar") || v.contains("bass") || v.contains("stringed")
                        })
                        .unwrap_or(false);
                let gm = t.child("GeneralMidi");
                let midi_program = gm
                    .and_then(|g| g.child_text("Program"))
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .filter(|p| (0..=127).contains(p))
                    .map(|p| p as u8);
                let instrument_type = t.child("InstrumentSet").and_then(|i| i.child_text_ref("Type"))
                    .unwrap_or(&instrument_ref).trim().to_ascii_lowercase();
                let percussion = instrument_type == "drumkit" || gm
                    .and_then(|g| g.attr("table"))
                    .map(|v| v.eq_ignore_ascii_case("Percussion"))
                    .unwrap_or(false);
                let transposition = t
                    .child("PartSounding")
                    .and_then(|p| p.child_text("TranspositionPitch"))
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .unwrap_or(0);
                let staves = t.child("Staves").map_or(1, |s| s.children_named("Staff").count().max(1));
                if percussion {
                    let marks = kit_marks(t);
                    for mb in &master_bars {
                        for id in mb.bar_ids.iter().skip(first_slot).take(staves) {
                            let Some(bar) = bars.get_mut(id) else { continue };
                            for note in bar.voices.iter_mut().flatten().flat_map(|beat| &mut beat.notes) {
                                note.drum_mark = note.articulation_index.and_then(|i| marks.get(i).copied().flatten());
                            }
                        }
                    }
                }
                let mut chords = BTreeMap::new();
                let mut diagrams = BTreeMap::new();
                let mut staff_list = t.child("Staves").into_iter().flat_map(|s| s.children_named("Staff"));
                for slot in first_slot..first_slot + staves {
                    let mut shapes = BTreeMap::new();
                    let names = crate::chords::collection(t, staff_list.next(), &mut shapes);
                    if !shapes.is_empty() { diagrams.insert(slot, shapes); }
                    if !names.is_empty() { chords.insert(slot, names); }
                }
                first_slot += staves;
                let capo=t.child("Staves").and_then(|s|s.child("Staff")).unwrap_or(t)
                    .child("Properties").and_then(|p|p.children_named("Property").find(|v|v.attr("name")==Some("CapoFret")))
                    .and_then(|v|v.child_text_ref("Fret")).and_then(|v|v.trim().parse::<i32>().ok()).unwrap_or(0).clamp(0,36);
                let mut pedals=BTreeMap::<usize,Vec<(f64,bool)>>::new();
                if let Some(pool)=t.child("Automations"){
                    for a in pool.children_named("Automation").filter(|a|a.child_text_ref("Type")==Some("SustainPedal")){
                        let Some(mb)=a.child_text_ref("Bar").and_then(|s|s.parse::<usize>().ok()) else{continue};
                        let Some(p)=a.child_text_ref("Position").and_then(|s|s.parse::<f64>().ok()).filter(|p|(0.0..=1.0).contains(p)) else{continue};
                        let down=match a.child_text_ref("Value"){Some("0 1")=>true,Some("0 3")=>false,_=>continue};
                        pedals.entry(mb).or_default().push((p,down));
                    }
                }
                tracks.push(TrackModel {
                    delays: sound_delays(t),
                    chords,
                    diagrams,
                    pedals,
                    capo,
                    instrument_type,
                    name: t.child_text("Name").unwrap_or_default().trim().to_string(),
                    strings,
                    tuning,
                    tab,
                    midi_program,
                    percussion,
                    transposition,
                });
            }
        }

        Ok(ScoreModel {
            tracks,
            master_bars,
            bars,
            rhythm_values,
            rhythm_meta,
        })
    }

    /// The bar model for (master bar, track slot).
    pub fn bar_of(&self, mb: usize, slot: usize) -> Option<&BarModel> {
        let id = self.master_bars.get(mb)?.bar_ids.get(slot).copied()?;
        if id < 0 {
            return None;
        }
        self.bars.get(&id)
    }

    /// The bar whose music is performed at a master bar.
    ///
    /// Guitar Pro's simile bars are stored with empty voices and only a
    /// `SimileMark`; they are instructions to repeat written music, not rests.
    /// Following Guitar Pro / alphaTab semantics:
    /// * `Simple` repeats the immediately preceding bar;
    /// * `FirstOfDouble` and `SecondOfDouble` repeat the bar two positions
    ///   earlier (the two halves of the repeated two-bar pattern).
    /// A source bar can itself be a simile, so resolution is recursive. The
    /// returned bar is the original engraved bar (used by playback); the simile
    /// bar itself is kept unchanged so the renderer can draw the repeat sign.
    pub fn performed_bar(&self, mb: usize, slot: usize) -> Option<&BarModel> {
        let mut at = mb;
        // A cycle is malformed input; bounded resolution turns it into no bar.
        for _ in 0..=self.master_bars.len() {
            let id = *self.master_bars.get(at)?.bar_ids.get(slot)?;
            if id < 0 {
                return None;
            }
            let bar = self.bars.get(&id)?;
            match bar.simile.as_deref().map(str::trim) {
                Some("Simple") => at = at.checked_sub(1)?,
                Some("FirstOfDouble") | Some("SecondOfDouble") => at = at.checked_sub(2)?,
                _ => return Some(bar),
            }
        }
        None
    }
}

fn note_from(n: &Element) -> NoteModel {
    let mut out = NoteModel::default();
    out.ornament = n.child_text("Ornament");
    out.left_finger = n.child_text("LeftFingering").unwrap_or_default();
    out.right_finger = n.child_text("RightFingering").unwrap_or_default();
    out.articulation_index = n.child_text_ref("InstrumentArticulation").and_then(|v| v.trim().parse().ok());
    let mut concert_midi = None;
    let mut bended = false;
    let mut harmonic_enabled = false;
    let mut harmonic_fret: Option<f32> = None;
    let mut harmonic_type: Option<String> = None;
    let mut bend_origin_value: Option<f32> = None;
    let mut bend_middle_value: Option<f32> = None;
    let mut bend_dest_value: Option<f32> = None;
    let mut bend_origin_offset: Option<f32> = None;
    let mut bend_middle_offset1: Option<f32> = None;
    let mut bend_middle_offset2: Option<f32> = None;
    let mut bend_dest_offset: Option<f32> = None;
    if let Some(p) = n.child("Properties") {
        for prop in p.children_named("Property") {
            let Some(name) = prop.attr("name") else { continue };
            match name {
                "String" => {
                    out.string = prop
                        .child_text_ref("String")
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(0)
                }
                "Fret" => {
                    out.fret = prop
                        .child_text_ref("Fret")
                        .and_then(|s| s.trim().parse().ok())
                }
                "Midi" => {
                    out.midi = prop
                        .child_text_ref("Number")
                        .and_then(|s| s.trim().parse().ok())
                }
                "Tone" => {
                    out.tone = prop
                        .child_text_ref("Step")
                        .and_then(|s| s.trim().parse().ok())
                }
                "Octave" => {
                    out.octave = prop
                        .child_text_ref("Number")
                        .and_then(|s| s.trim().parse().ok())
                }
                "ConcertPitch" | "TransposedPitch" => {
                    if let Some(pitch) = prop.child("Pitch") {
                        let step = pitch
                            .child_text_ref("Step")
                            .map(|s| step_index(s.trim()))
                            .unwrap_or(0);
                        let octave = pitch
                            .child_text_ref("Octave")
                            .and_then(|s| s.trim().parse::<i32>().ok())
                            .unwrap_or(4);
                        let acc = pitch.child_text_ref("Accidental").map(acc_from_text).unwrap_or(0);
                        if name == "ConcertPitch" {
                            let semitones = [0, 2, 4, 5, 7, 9, 11];
                            concert_midi = Some(12 * octave.clamp(-2, 12) + semitones[step as usize] + acc);
                        } else {
                            out.written = Some((step, octave, acc));
                        }
                    }
                }
                "Element" => {
                    let v = prop.child_text("Element").unwrap_or_default().trim().to_string();
                    out.element = v.parse::<i32>().ok();
                    if !v.is_empty() {
                        out.accidental = Some(v);
                    }
                }
                "Variation" => {
                    out.variation = prop
                        .child_text_ref("Variation")
                        .and_then(|s| s.trim().parse().ok())
                }
                "HopoOrigin" => {
                    out.hopo_origin = prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty();
                }
                "HopoDestination" => {
                    out.hopo_destination = prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty();
                }
                "Tapped" | "LeftHandTapped" | "RightHandTapped" => {
                    if prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty() {
                        out.tapped = true;
                        out.left_tapped |= name == "LeftHandTapped";
                    }
                }
                "LetRing" => {
                    out.let_ring = true;
                }
                "PalmMuted" | "PalmMute" => {
                    if prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty() {
                        out.palm_muted = true;
                    }
                }
                // GP8 harmonic notes keep the stopped Fret plus three extra
                // properties. Midi is the stopped string pitch, not the audible
                // overtone: the touch fret decides how far it rises.
                "Harmonic" => {
                    harmonic_enabled = prop.child("Enable").is_some()
                        || prop.children.is_empty()
                        || !prop.text.trim().is_empty();
                }
                "HarmonicFret" => {
                    harmonic_fret = prop
                        .child_text_ref("HFret")
                        .and_then(|s| s.trim().parse::<f32>().ok());
                }
                "HarmonicType" => {
                    harmonic_type = prop.child_text_ref("HType").map(|s| s.trim().to_string());
                }
                // Ghost: soft, pitched note. Dead/muted: unpitched "x" hit.
                // Both were previously missed because GP8 stores them as
                // properties / AntiAccent instead of <Ghost>/<Dead> children.
                "Ghost" => {
                    if prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty() {
                        out.ghost = true;
                    }
                }
                "Dead" | "Muted" => {
                    if prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty() {
                        out.dead = true;
                    }
                }
                "Bended" => {
                    bended = prop.child("Enable").is_some() || prop.children.is_empty() || !prop.text.trim().is_empty();
                }
                "Slide" => {
                    out.slide = prop
                        .child_text_ref("Flags")
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .and_then(SlideData::from_flags);
                }
                "BendOriginValue" => bend_origin_value = prop_float(prop),
                "BendMiddleValue" => bend_middle_value = prop_float(prop),
                "BendDestinationValue" => bend_dest_value = prop_float(prop),
                "BendOriginOffset" => bend_origin_offset = prop_float(prop),
                "BendMiddleOffset1" => bend_middle_offset1 = prop_float(prop),
                "BendMiddleOffset2" => bend_middle_offset2 = prop_float(prop),
                "BendDestinationOffset" => bend_dest_offset = prop_float(prop),
                _ => {}
            }
        }
    }
    // GPX omits <Property name="Tone"> when the pitch class is C. The note's
    // top-level <Accidental> disambiguates C natural from C sharp/flat:
    //   Octave=5 + Accidental=Natural, no Tone  -> C5  (MIDI 72)
    //   Octave=5 + Accidental=Sharp,   no Tone  -> C#5 (MIDI 73)
    // Leaving Tone=None made the audio pitch resolver drop these notes entirely
    // (heard as missing lead-voice notes) and the renderer lost their pitch too.
    if out.tone.is_none() {
        if let Some(octave) = out.octave {
            if (0..=9).contains(&octave) {
                let alter = n
                    .child_text_ref("Accidental")
                    .map(acc_from_text)
                    .unwrap_or(0);
                out.tone = Some(alter.rem_euclid(12));
            }
        }
    }
    // Guitar Pro marks a harmonic with both Harmonic/Enable and a typed HType.
    // Tolerate files that only carry the latter; NoHarmonic explicitly cancels
    // an otherwise enabled property. A missing type on an enabled Harmonic is
    // the legacy natural-harmonic form.
    let parsed_type = harmonic_type.as_deref().map(HarmonicType::from_gpif);
    let harmonic_kind = match parsed_type {
        Some(Some(Some(kind))) => Some(kind),
        None if harmonic_enabled => Some(HarmonicType::Natural),
        _ => None,
    };
    if let Some(kind) = harmonic_kind {
        out.harmonic = Some(HarmonicData {
            kind,
            fret: harmonic_fret.filter(|v| v.is_finite()),
        });
    }
    // GP8 often labels middle C as C5. Only adjust the written octave
    // when ConcertPitch and the explicit MIDI key confirm that convention.
    if concert_midi.is_some() && concert_midi == out.midi {
        if let Some((_, octave, _)) = &mut out.written {
            *octave = octave.saturating_sub(1);
        }
    }
    let tie = n.child("Tie");
    out.tie_origin = tie
        .and_then(|t| t.attr("origin"))
        .map(|v| v == "true")
        .unwrap_or(false);
    out.tie_destination = tie
        .and_then(|t| t.attr("destination"))
        .map(|v| v == "true")
        .unwrap_or(false);
    // GPIF ghost notes are written by Guitar Pro as <AntiAccent>normal</AntiAccent>.
    // Expressive children: vibrato depth, accent/staccato bitmask, trill target
    // (absolute MIDI, not a fret), and the rare fine-duration percentage.
    if let Some(v) = n.child_text_ref("Vibrato") {
        out.vibrato = match v.trim().to_ascii_lowercase().as_str() {
            "slight" => Vibrato::Slight,
            "wide" => Vibrato::Wide,
            _ => Vibrato::None,
        };
    }
    if let Some(accent) = n.child_text_ref("Accent").and_then(|s| s.trim().parse::<u8>().ok()) {
        out.accent = AccentFlags(accent & 0x1f);
    }
    if let Some(trill) = n.child_text_ref("Trill").and_then(|s| s.trim().parse::<i32>().ok()) {
        if (0..=127).contains(&trill) { out.trill = Some(trill as u8); }
    }
    if let Some(relative) = n.child_text_ref("Duration").and_then(|s| s.trim().parse::<f32>().ok()) {
        if relative.is_finite() && relative > 0.0 { out.relative_duration = Some(relative.clamp(0.01, 4.0)); }
    }
    if let Some(anti) = n.child("AntiAccent") {
        if anti.text.trim().eq_ignore_ascii_case("normal") {
            out.ghost = true;
        }
    }
    if n.child("Ghost").is_some() {
        out.ghost = true;
    }
    if n.child("Dead").is_some() || n.child("Muted").is_some() {
        out.dead = true;
    }
    // GPIF stores LetRing as a note child; tolerate it as a property too.
    if n.child("LetRing").is_some() {
        out.let_ring = true;
    }
    out.left_tapped |= n.child("LeftHandTapped").is_some();
    if out.left_tapped || n.child("Tapped").is_some() || n.child("RightHandTapped").is_some() {
        out.tapped = true;
    }
    if n.child("PalmMuted").is_some() || n.child("PalmMute").is_some() {
        out.palm_muted = true;
    }
    if bended {
        let origin = bend_origin_value.unwrap_or(0.0);
        let dest = bend_dest_value.unwrap_or(100.0);
        let middle = bend_middle_value.unwrap_or(dest.max(origin));
        out.bend = Some(BendData {
            origin,
            middle,
            dest,
            origin_offset: bend_origin_offset.unwrap_or(0.0),
            middle_offset1: bend_middle_offset1.unwrap_or(50.0),
            middle_offset2: bend_middle_offset2.unwrap_or(50.0),
            dest_offset: bend_dest_offset.unwrap_or(100.0),
        });
    }
    out
}

fn prop_float(prop: &Element) -> Option<f32> {
    prop.child_text_ref("Float").and_then(|s| s.trim().parse::<f32>().ok())
}

/// Accidental text -> semitone offset.
pub fn acc_from_text(s: &str) -> i32 {
    match s.trim() {
        "##" | "x" => 2,
        "bb" => -2,
        "Sharp" | "#" | "♯" => 1,
        "Flat" | "b" | "♭" => -1,
        _ => 0,
    }
}

fn tuning_of(staff: &Element) -> (usize, Vec<i32>) {
    let Some(props) = staff.child("Properties") else {
        return (0, Vec::new());
    };
    for prop in props.children_named("Property") {
        if prop.attr("name") != Some("Tuning") {
            continue;
        }
        let pitches = prop
            .child_text_ref("Pitches")
            .map(ints)
            .unwrap_or_default()
            .into_iter()
            .map(|v| v as i32)
            .collect::<Vec<i32>>();
        return (pitches.len(), pitches);
    }
    (0, Vec::new())
}

/// 0 = C, 1 = D, ... 6 = B.
pub fn step_index(step: &str) -> i32 {
    match step {
        "C" => 0,
        "D" => 1,
        "E" => 2,
        "F" => 3,
        "G" => 4,
        "A" => 5,
        "B" => 6,
        _ => 0,
    }
}

fn id_of(el: &Element) -> Option<i64> {
    el.attr("id").and_then(|s| s.trim().parse::<i64>().ok())
}

fn text_of(el: &Element, name: &str) -> Option<String> {
    el.child(name).and_then(|c| {
        let t = c.text.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    })
}

fn ints(s: &str) -> Vec<i64> {
    s.split_whitespace()
        .filter_map(|t| t.parse::<i64>().ok())
        .collect()
}

/// The layout model, note model and song metadata from one parsed document.
///
/// Keeps the title/artist lookup with the already parsed GPIF tree instead of
/// extracting and parsing the same XML again in the desktop app. The actual
/// engraving layout still comes from this branch's renderer, including its
/// slide, rhythm-slash and simile fixes.
pub struct LoadedModels {
    pub layout: gp_layout::Score,
    pub model: ScoreModel,
    pub title: Option<String>,
    pub artist: Option<String>,
}

fn song_metadata(root: &Element) -> (Option<String>, Option<String>) {
    let Some(score) = root.child("Score") else { return (None, None); };
    let text = |name: &str| {
        score.child(name).and_then(|c| {
            let t = c.text.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        })
    };
    (text("Title"), text("Artist"))
}

/// Load container bytes into the layout model, engraving model and metadata.
pub fn load_models_from_bytes(data: &[u8], source: &str) -> Result<LoadedModels> {
    let members = gp_container::members(data).with_context(|| format!("listing {source}"))?;
    let xml=members.iter().find(|(k,_)|k.ends_with("/score.gpif")).map(|(_,v)|v).context("缺少 score.gpif")?;
    load_models_from_gpif(xml, &members, source)
}

/// Parse an in-memory revision using the original layout assets, without a container round trip.
pub fn load_models_from_gpif(xml: &[u8], members: &BTreeMap<String, Vec<u8>>, source: &str) -> Result<LoadedModels> {
    let root=gp_gpif::xml::parse(xml).context("parsing GPIF XML")?;
    let layout=gp_layout::Score::from_dom(&root,Some(members),source)?;
    let (title, artist) = song_metadata(&root);
    let model = ScoreModel::from_dom(&root)?;
    Ok(LoadedModels { layout, model, title, artist })
}

/// Load a container into the pair the renderer works with.
pub fn load(path: &std::path::Path) -> Result<(gp_layout::Score, ScoreModel)> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let source = path.display().to_string();
    let loaded = load_models_from_bytes(&data, &source)?;
    Ok((loaded.layout, loaded.model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hopo_tap_let_ring_and_resolves_directions() {
        let xml = r#"<GPIF>
            <Notes>
                <Note id="1"><LetRing /><Properties>
                    <Property name="String"><String>2</String></Property>
                    <Property name="Fret"><Fret>5</Fret></Property>
                    <Property name="Midi"><Number>50</Number></Property>
                    <Property name="HopoOrigin"><Enable /></Property>
                    <Property name="PalmMuted"><Enable /></Property>
                    <Property name="Slide"><Flags>16</Flags></Property>
                    <Property name="Bended"><Enable /></Property>
                    <Property name="BendOriginValue"><Float>0.000000</Float></Property>
                    <Property name="BendMiddleValue"><Float>100.000000</Float></Property>
                    <Property name="BendDestinationValue"><Float>100.000000</Float></Property>
                    <Property name="BendOriginOffset"><Float>0.000000</Float></Property>
                    <Property name="BendMiddleOffset1"><Float>50.000000</Float></Property>
                    <Property name="BendMiddleOffset2"><Float>50.000000</Float></Property>
                    <Property name="BendDestinationOffset"><Float>100.000000</Float></Property>
                </Properties></Note>
                <Note id="2"><Properties>
                    <Property name="String"><String>2</String></Property>
                    <Property name="Fret"><Fret>7</Fret></Property>
                    <Property name="Midi"><Number>52</Number></Property>
                    <Property name="HopoDestination"><Enable /></Property>
                    <Property name="HopoOrigin"><Enable /></Property>
                </Properties></Note>
                <Note id="3"><Properties>
                    <Property name="String"><String>2</String></Property>
                    <Property name="Fret"><Fret>5</Fret></Property>
                    <Property name="Midi"><Number>50</Number></Property>
                    <Property name="HopoDestination"><Enable /></Property>
                    <Property name="Tapped"><Enable /></Property>
                </Properties></Note>
            </Notes>
            <Beats>
                <Beat id="1"><Notes>1</Notes></Beat>
                <Beat id="2"><Notes>2</Notes></Beat>
                <Beat id="3"><Notes>3</Notes></Beat>
            </Beats>
            <Voices><Voice id="1"><Beats>1 2 3</Beats></Voice></Voices>
            <Bars><Bar id="10"><Voices>1</Voices></Bar></Bars>
        </GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("test GPIF parses");
        let model = ScoreModel::from_dom(&root).expect("model parses");
        let beats = &model.bars.get(&10).expect("bar").voices[0];
        assert!(beats[0].notes[0].let_ring);
        assert!(beats[0].notes[0].palm_muted, "PalmMuted property becomes P.M.");
        let slide = beats[0].notes[0].slide.expect("GP8 Slide/Flags bitmask parses");
        assert!(slide.into_from_below && !slide.into_from_above, "16 is slide in from below only");
        assert!(!slide.connects_next(), "a slide-in flag is attached to its own target note");
        let bend = beats[0].notes[0].bend.expect("Bended with full bend values parses");
        assert_eq!((bend.origin, bend.middle, bend.dest), (0.0, 100.0, 100.0));
        assert_eq!(beats[0].notes[0].hopo_mark, Some("H"), "higher next fret is a hammer-on");
        assert!(beats[1].notes[0].hopo_origin && beats[1].notes[0].hopo_destination);
        assert_eq!(beats[1].notes[0].hopo_mark, Some("P"), "lower next fret is a pull-off");
        assert!(beats[2].notes[0].tapped, "Tapped property becomes a T label");
        assert!(beats[2].notes[0].hopo_destination);
    }

    #[test]
    fn decodes_every_slide_flag_and_combined_masks() {
        let below = SlideData::from_flags(16).unwrap();
        assert!(below.into_from_below && !below.into_from_above && !below.connects_next());
        let above = SlideData::from_flags(32).unwrap();
        assert!(above.into_from_above && !above.into_from_below);
        let out_down = SlideData::from_flags(4).unwrap();
        assert!(out_down.out_downwards && !out_down.out_upwards && !out_down.connects_next());
        let out_up = SlideData::from_flags(8).unwrap();
        assert!(out_up.out_upwards && !out_up.out_downwards);
        let shift = SlideData::from_flags(1).unwrap();
        assert!(shift.shift && !shift.legato && shift.connects_next());
        let legato = SlideData::from_flags(2).unwrap();
        assert!(legato.legato && !legato.shift && legato.connects_next());
        let scrape_down = SlideData::from_flags(64).unwrap();
        assert!(scrape_down.out_downwards_scrape && !scrape_down.out_upwards_scrape);
        let scrape_up = SlideData::from_flags(128).unwrap();
        assert!(scrape_up.out_upwards_scrape && !scrape_up.out_downwards_scrape);
        // Real corpus combinations: shift + in-from-below, and out-down + in-from-below.
        let both = SlideData::from_flags(17).unwrap();
        assert!(both.shift && both.into_from_below && both.connects_next());
        let combined = SlideData::from_flags(20).unwrap();
        assert!(combined.out_downwards && combined.into_from_below && !combined.shift && !combined.legato);
        assert!(SlideData::from_flags(0).is_none(), "zero means no slide");
    }

    #[test]
    fn parses_gp8_tuplets_primary_secondary_legacy_and_nominal_values() {
        let xml = r#"<GPIF>
            <Rhythms>
                <Rhythm id="1"><NoteValue>Eighth</NoteValue><PrimaryTuplet num="3" den="2" /></Rhythm>
                <Rhythm id="2"><NoteValue>Quarter</NoteValue><SecondaryTuplet num="5" den="4" /></Rhythm>
                <Rhythm id="3"><NoteValue>16th</NoteValue><AugmentationDot count="1" /><PrimaryTuplet num="3" den="2" /></Rhythm>
                <Rhythm id="4"><NoteValue>Eighth</NoteValue><Tuplet><Num>3</Num><Den>2</Den></Tuplet></Rhythm>
                <Rhythm id="5"><NoteValue>Eighth</NoteValue></Rhythm>
                <Rhythm id="6"><NoteValue>Quarter</NoteValue><SecondaryTuplet num="3" den="2" /></Rhythm>
            </Rhythms>
            <Beats>
                <Beat id="1"><Rhythm ref="1" /><Notes></Notes></Beat>
                <Beat id="2"><Rhythm ref="2" /><Notes></Notes></Beat>
                <Beat id="3"><Rhythm ref="3" /><Notes></Notes></Beat>
                <Beat id="4"><Rhythm ref="4" /><Notes></Notes></Beat>
                <Beat id="5"><Rhythm ref="5" /><Notes></Notes></Beat>
                <Beat id="6"><Rhythm ref="6" /><Notes></Notes></Beat>
            </Beats>
            <Voices><Voice id="1"><Beats>1 2 3 4 5 6</Beats></Voice></Voices>
            <Bars><Bar id="10"><Voices>1</Voices></Bar></Bars>
        </GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("test GPIF parses");
        let model = ScoreModel::from_dom(&root).expect("model parses");
        let beats = &model.bars.get(&10).expect("bar").voices[0];
        let approx = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // GP8 PrimaryTuplet (attributes) on an eighth: 0.5 * 2/3 = 1/3 quarter.
        assert!(approx(beats[0].duration.to_f64(), 1.0 / 3.0), "triplet eighth duration {}", beats[0].duration.to_f64());
        assert_eq!(beats[0].tuplet, Some((3, 2)));
        assert!(approx(beats[0].nominal_quarters(), 0.5), "still drawn as an eighth");
        // SecondaryTuplet carries its own ratio: a quarter in the time of 5:4.
        assert!(approx(beats[1].duration.to_f64(), 0.8));
        assert_eq!(beats[1].tuplet, Some((5, 4)));
        assert!(approx(beats[1].nominal_quarters(), 1.0));
        // Dotted 16th inside a triplet: 0.25 * 1.5 * 2/3 = 0.25 quarter.
        assert!(approx(beats[2].duration.to_f64(), 0.25));
        assert!(approx(beats[2].nominal_quarters(), 0.375));
        // Legacy <Tuplet><Num>/<Den> still works.
        assert!(approx(beats[3].duration.to_f64(), 1.0 / 3.0));
        assert_eq!(beats[3].tuplet, Some((3, 2)));
        // Plain rhythms are untouched.
        assert!(approx(beats[4].duration.to_f64(), 0.5));
        assert_eq!(beats[4].tuplet, None);
        assert!(approx(beats[4].nominal_quarters(), 0.5));
        // Secondary alone (continuation beat) is still scaled.
        assert!(approx(beats[5].duration.to_f64(), 2.0 / 3.0));
        assert_eq!(beats[5].tuplet, Some((3, 2)));
    }

    #[test]
    fn real_gp8_triplet_with_hopo_gets_tuplet_durations_and_marks_chain() {
        // GP8 re-save fixture from the local evidence corpus; other checkouts skip.
        let path = std::path::Path::new(r"E:\re-guitarpro\out\export\MIDI\revalidate\dot_tuplet.gp");
        if !path.exists() {
            eprintln!("跳过：缺少 {}", path.display());
            return;
        }
        let (_layout, model) = crate::model::load(path).expect("GP8 fixture loads");
        let approx = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(approx(model.rhythm_values[&5].to_f64(), 2.0 / 3.0), "quarter triplets");
        assert!(approx(model.rhythm_values[&10].to_f64(), 1.0 / 6.0), "16th triplets");
        // The 16th-note triplet with hammer-on then pull-off in the guitar
        // voice: midi 66 (fret 2) -> 68 (fret 4) -> 66 (fret 2), string 5.
        let mut found = None;
        for bar in model.bars.values() {
            for voice in &bar.voices {
                for w in voice.windows(3) {
                    let p: Vec<Option<i32>> = w.iter().map(|b| b.notes.first().and_then(|n| n.midi)).collect();
                    if p == [Some(66), Some(68), Some(66)]
                        && w[0].rhythm == Some(10)
                        && w.iter().all(|b| b.rhythm == Some(10))
                        && w[0].tuplet == Some((3, 2))
                        && w[0].notes[0].string == 5
                        && w[0].notes[0].fret == Some(2)
                        && w[2].notes[0].fret == Some(2)
                    {
                        found = Some(w.to_vec());
                    }
                }
            }
        }
        let w = found.expect("16th triplet with 66-68-66 hammer-on/pull-off");
        for b in &w {
            assert!(approx(b.duration.to_f64(), 1.0 / 6.0), "triplet 16th lasts 1/6 quarter");
            assert!(approx(b.nominal_quarters(), 0.25), "nominal value is a 16th");
            assert_eq!(b.tuplet, Some((3, 2)));
        }
        assert!(w[0].notes[0].hopo_origin);
        assert_eq!(w[0].notes[0].hopo_mark, Some("H"), "66 -> 68 is a hammer-on");
        assert!(w[1].notes[0].hopo_destination, "68 is reached by the hammer-on");
        assert!(w[1].notes[0].hopo_origin);
        assert_eq!(w[1].notes[0].hopo_mark, Some("P"), "68 -> 66 is a pull-off");
        assert!(w[2].notes[0].hopo_destination, "66 is reached by the pull-off");
        assert!(!w[2].notes[0].hopo_origin);
        // Six quarter-triplets fill a 4/4 bar exactly: 6 * 2/3 = 4 quarters.
        let mut bar_found = false;
        for bar in model.bars.values() {
            for voice in &bar.voices {
                if voice.first().map(|b| b.rhythm == Some(5)).unwrap_or(false) && voice.len() == 6 {
                    let total: f64 = voice.iter().map(|b| b.duration.to_f64()).sum();
                    assert!(approx(total, 4.0), "six quarter-triplets = 4 quarters, got {total}");
                    bar_found = true;
                }
            }
        }
        assert!(bar_found, "fixture has full bars of quarter triplets");
    }

    #[test]
    fn parses_gp8_ghost_antiaccent_and_muted_dead_properties() {
        // Real Guitar Pro 8 GPIF uses <AntiAccent>normal</AntiAccent> for ghost
        // notes and <Property name="Muted"><Enable/></Property> for dead notes.
        // Neither is a <Ghost>/<Dead> child, so both were silently missed and
        // the unpitched note then rendered as an open string ("0").
        let xml = r#"<GPIF>
            <Rhythms>
                <Rhythm id="1"><NoteValue>Quarter</NoteValue></Rhythm>
            </Rhythms>
            <Notes>
                <Note id="1"><AntiAccent>normal</AntiAccent><Properties>
                    <Property name="String"><String>1</String></Property>
                    <Property name="Fret"><Fret>5</Fret></Property>
                </Properties></Note>
                <Note id="2"><Properties>
                    <Property name="String"><String>1</String></Property>
                    <Property name="Muted"><Enable /></Property>
                </Properties></Note>
                <Note id="3"><Properties>
                    <Property name="String"><String>2</String></Property>
                    <Property name="Fret"><Fret>7</Fret></Property>
                    <Property name="Ghost"><Enable /></Property>
                </Properties></Note>
                <Note id="4"><Properties>
                    <Property name="String"><String>0</String></Property>
                    <Property name="Fret"><Fret>0</Fret></Property>
                </Properties></Note>
            </Notes>
            <Beats>
                <Beat id="1"><Rhythm ref="1" /><Notes>1</Notes></Beat>
                <Beat id="2"><Rhythm ref="1" /><Notes>2</Notes></Beat>
                <Beat id="3"><Rhythm ref="1" /><Notes>3</Notes></Beat>
                <Beat id="4"><Rhythm ref="1" /><Notes>4</Notes></Beat>
            </Beats>
            <Voices><Voice id="1"><Beats>1 2 3 4</Beats></Voice></Voices>
            <Bars><Bar id="10"><Voices>1</Voices></Bar></Bars>
        </GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("test GPIF parses");
        let model = ScoreModel::from_dom(&root).expect("model parses");
        let beats = &model.bars.get(&10).expect("bar").voices[0];
        let ghost = &beats[0].notes[0];
        assert!(ghost.ghost, "AntiAccent normal is a ghost note");
        assert!(!ghost.dead, "a ghost note is pitched, not a dead note");
        assert_eq!(ghost.fret, Some(5), "ghost keeps its fret; it is not an open string");
        let dead = &beats[1].notes[0];
        assert!(dead.dead, "Muted property is a dead note");
        assert!(!dead.ghost);
        assert_eq!(dead.fret, None, "dead note has no fret");
        let ghost_prop = &beats[2].notes[0];
        assert!(ghost_prop.ghost, "tolerate the Ghost property variant");
        assert_eq!(ghost_prop.fret, Some(7));
        let open = &beats[3].notes[0];
        assert!(!open.ghost && !open.dead);
        assert_eq!(open.fret, Some(0), "a genuine open string is still fret 0");
    }

    #[test]
    fn omitted_tone_defaults_to_c_and_honours_the_accidental_child() {
        let xml = r#"<GPIF><Notes>
            <Note id="1"><Properties><Property name="Octave"><Number>5</Number></Property></Properties><Accidental>Natural</Accidental></Note>
            <Note id="2"><Properties><Property name="Octave"><Number>5</Number></Property></Properties><Accidental>Sharp</Accidental></Note>
            <Note id="3"><Properties><Property name="Octave"><Number>4</Number></Property></Properties><Accidental>Flat</Accidental></Note>
            <Note id="4"><Properties><Property name="Octave"><Number>6</Number></Property></Properties></Note>
            <Note id="5"><Properties><Property name="Octave"><Number>4</Number></Property><Property name="Tone"><Step>11</Step></Property></Properties><Accidental>Natural</Accidental></Note>
        </Notes></GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("test GPIF parses");
        let notes = root.child("Notes").expect("notes");
        let parsed: Vec<NoteModel> = notes.children_named("Note").map(note_from).collect();
        assert_eq!((parsed[0].tone, parsed[0].octave), (Some(0), Some(5)), "omitted Tone + Natural = C5");
        assert_eq!((parsed[1].tone, parsed[1].octave), (Some(1), Some(5)), "omitted Tone + Sharp = C#5");
        assert_eq!((parsed[2].tone, parsed[2].octave), (Some(11), Some(4)), "omitted Tone + Flat = B/C-flat pitch class");
        assert_eq!((parsed[3].tone, parsed[3].octave), (Some(0), Some(6)), "unknown accidental still defaults to C");
        assert_eq!(parsed[4].tone, Some(11), "an explicit Tone is already chromatic and must not be altered again");
    }

    #[test]
    fn parses_every_harmonic_family_touch_fret_and_playback_interval() {
        let xml = r#"<GPIF><Notes>
            <Note id="1"><Properties>
                <Property name="Harmonic"><Enable /></Property>
                <Property name="HarmonicFret"><HFret>7.000000</HFret></Property>
                <Property name="HarmonicType"><HType>Natural</HType></Property>
            </Properties></Note>
            <Note id="2"><Properties>
                <Property name="Harmonic"><Enable /></Property>
                <Property name="HarmonicFret"><HFret>24.0</HFret></Property>
                <Property name="HarmonicType"><HType>Pinch</HType></Property>
            </Properties></Note>
            <Note id="3"><Properties>
                <Property name="Harmonic"><Enable /></Property>
                <Property name="HarmonicType"><HType>Artificial</HType></Property>
            </Properties></Note>
            <Note id="4"><Properties>
                <Property name="Harmonic"><Enable /></Property>
                <Property name="HarmonicType"><HType>NoHarmonic</HType></Property>
            </Properties></Note>
        </Notes></GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("harmonic fixture parses");
        let notes: Vec<NoteModel> = root.child("Notes").unwrap().children_named("Note").map(note_from).collect();
        assert_eq!(notes[0].harmonic, Some(HarmonicData { kind: HarmonicType::Natural, fret: Some(7.0) }));
        assert_eq!(notes[1].harmonic, Some(HarmonicData { kind: HarmonicType::Pinch, fret: Some(24.0) }));
        assert_eq!(notes[2].harmonic, Some(HarmonicData { kind: HarmonicType::Artificial, fret: None }));
        assert_eq!(notes[3].harmonic, None, "NoHarmonic cancels the Harmonic property");
        // Node-to-overtone table, as used by Guitar Pro's GPIF semantics.
        for (touch, semitones) in [(2.4, 36), (2.7, 34), (3.2, 31), (4.0, 28), (5.0, 24), (6.0, 34), (7.0, 19), (8.5, 36), (12.0, 12), (24.0, 24)] {
            assert_eq!(harmonic_interval(touch), semitones, "touch fret {touch}");
        }
        assert_eq!(harmonic_interval(-1.0), 0);
        assert_eq!(harmonic_interval(f32::NAN), 0);
        assert_eq!(HarmonicType::Natural.label(), "N.H.");
        assert_eq!(HarmonicType::Pinch.label(), "P.H.");
    }

    #[test]
    fn parses_vibrato_accents_trill_tremolo_arpeggio_pickstroke_and_dead_slap() {
        let xml = r#"<GPIF><Notes><Note id="1">
            <Vibrato>Wide</Vibrato><Accent>9</Accent><Trill>73</Trill><Duration>0.75</Duration>
            <Properties><Property name="String"><String>3</String></Property><Property name="Fret"><Fret>13</Fret></Property><Property name="Midi"><Number>72</Number></Property></Properties>
        </Note></Notes>
        <Beats><Beat id="10"><Dynamic>MP</Dynamic><Tremolo>1/8</Tremolo><Legato origin="true" destination="false" /><Arpeggio>Up</Arpeggio><DeadSlapped />
            <Properties><Property name="PickStroke"><Direction>Up</Direction></Property></Properties><Notes>1</Notes>
        </Beat></Beats><Voices><Voice id="3"><Beats>10</Beats></Voice></Voices><Bars><Bar id="7"><Voices>3</Voices></Bar></Bars></GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("expressive fixture parses");
        let model = ScoreModel::from_dom(&root).expect("expressive model parses");
        let beat = &model.bars.get(&7).expect("bar").voices[0][0];
        let note = &beat.notes[0];
        assert_eq!(note.vibrato, Vibrato::Wide);
        assert_eq!(note.accent, AccentFlags(9));
        assert!(note.accent.is_staccato() && note.accent.is_accent() && !note.accent.is_strong());
        assert_eq!(note.trill, Some(73));
        assert!((note.relative_duration.unwrap() - 0.75).abs() < 1e-6);
        assert_eq!(beat.tremolo, Some(TremoloPicking { strokes_per_quarter: 8 }));
        assert_eq!(beat.tremolo.unwrap().marks(), 3);
        assert_eq!(beat.arpeggio, Some(ArpeggioDirection::Up));
        assert_eq!(beat.dynamic.as_deref(), Some("MP"));
        assert_eq!(beat.pick_stroke, Some(PickStroke::Up));
        assert!(beat.dead_slapped && !beat.rest);
        assert!(beat.legato_origin && !beat.legato_destination);
        assert_eq!(TremoloPicking::from_gpif("1/16"), Some(TremoloPicking { strokes_per_quarter: 16 }));
        assert_eq!(TremoloPicking::from_gpif("junk"), None);
    }

    #[test]
    fn slashed_beats_keep_their_sounding_notes() {
        let xml = r#"<GPIF>
            <Rhythms><Rhythm id="1"><NoteValue>Eighth</NoteValue></Rhythm></Rhythms>
            <Notes><Note id="1"><Properties>
                <Property name="String"><String>1</String></Property>
                <Property name="Fret"><Fret>3</Fret></Property>
            </Properties></Note></Notes>
            <Beats>
                <Beat id="1"><Rhythm ref="1" /><Notes>1</Notes><Slashed /></Beat>
                <Beat id="2"><Rhythm ref="1" /><Notes>1</Notes></Beat>
            </Beats>
            <Voices><Voice id="1"><Beats>1 2</Beats></Voice></Voices>
            <Bars><Bar id="1"><Clef>G2</Clef><Voices>1 -1</Voices></Bar></Bars>
            <MasterBars><MasterBar><Bars>1</Bars></MasterBar></MasterBars>
        </GPIF>"#;
        let root = gp_gpif::xml::parse(xml.as_bytes()).expect("test GPIF parses");
        let model = ScoreModel::from_dom(&root).expect("model parses");
        let voice = &model.bars[&1].voices[0];
        assert!(voice[0].slashed, "Slashed beat child is parsed");
        assert!(!voice[0].rest && voice[0].notes.len() == 1, "underlying note is real, not a rest");
        assert_eq!(voice[0].notes[0].fret, Some(3), "slash shorthand keeps the fingering for playback");
        assert!(!voice[1].slashed);
    }

    #[test]
    fn simile_bars_resolve_to_the_repeated_music() {
        let normal = |tag: i32| {
            let mut b = BarModel::default();
            let mut beat = BeatModel::default();
            let mut n = NoteModel::default();
            n.fret = Some(tag);
            beat.notes.push(n);
            b.voices.push(vec![beat]);
            b
        };
        let simile = |kind: &str| BarModel { simile: Some(kind.to_string()), ..Default::default() };
        // 0:A 1:B 2:Simple->B 3:Simple->2->B, then 4:X0 5:X1 are new originals;
        // 6:FirstOfDouble->4, 7:SecondOfDouble->5, repeated by 8/9.
        let bars = vec![
            normal(0), normal(1), simile("Simple"), simile("Simple"),
        ];
        let mut map = BTreeMap::new();
        for (i, b) in bars.into_iter().enumerate() { map.insert(i as i64, b); }
        let mut model = ScoreModel {
            master_bars: (0..4).map(|i| MasterBarModel {
                index: i,
                bar_ids: vec![i as i64],
                ..Default::default()
            }).collect(),
            bars: map,
            ..Default::default()
        };
        let fret_at = |m: &ScoreModel, mb: usize| m.performed_bar(mb, 0).and_then(|b| b.voices[0][0].notes[0].fret);
        assert_eq!(fret_at(&model, 0), Some(0));
        assert_eq!(fret_at(&model, 1), Some(1));
        assert_eq!(fret_at(&model, 2), Some(1), "Simple repeats previous bar");
        assert_eq!(fret_at(&model, 3), Some(1), "chained Simple resolves recursively");
        for (mb, fret) in [(4, 10), (5, 11)] {
            model.master_bars.push(MasterBarModel { index: mb, bar_ids: vec![mb as i64], ..Default::default() });
            model.bars.insert(mb as i64, normal(fret));
        }
        for (offset, kind) in ["FirstOfDouble", "SecondOfDouble", "FirstOfDouble", "SecondOfDouble"].into_iter().enumerate() {
            let mb = 6 + offset;
            model.master_bars.push(MasterBarModel { index: mb, bar_ids: vec![mb as i64], ..Default::default() });
            model.bars.insert(mb as i64, BarModel { simile: Some(kind.to_string()), ..Default::default() });
        }
        for (offset, fret) in [10, 11, 10, 11].into_iter().enumerate() {
            assert_eq!(fret_at(&model, 6 + offset), Some(fret), "two-bar simile alternates the two source bars, even when its source is itself a simile");
        }
    }
}
