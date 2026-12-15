//! Catalogue of the real RSE/AMOverloud effect models, recovered from the
//! class list in the local Guitar Pro 8 installation artefacts
//! (`out/rse/amo-parammeta.txt`, getFactoryInterface entries).
//!
//! The ids are the original GPIF `<Effect id="…">` values. Their DSP is
//! proprietary, so GP Studio maps each model onto one of its own engine
//! families below. Parameter vectors are normalised 0..1; model-specific
//! labels/defaults are GP Studio controls, not Overloud's hidden XML curves.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Drive,
    Amp,
    GraphicEq,
    ToneEq,
    Compressor,
    Reverb,
    Delay,
    Chorus,
    Flanger,
    Phaser,
    Tremolo,
    Vibrato,
    Rotary,
    Wah,
    Octaver,
    Volume,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelDef {
    pub id: &'static str,
    pub family: Family,
    pub category: &'static str,
    pub labels: &'static [&'static str],
    pub defaults: &'static [f32],
}

const DRIVE_L: &[&str] = &["驱动", "音色", "电平"];
const DRIVE_D: &[f32] = &[0.50, 0.50, 0.80];
const JORDAN_L: &[&str] = &["攻击", "音色", "电平"];
const JORDAN_D: &[f32] = &[0.50, 0.50, 0.80];
// Recovered factory XML for the five-knob amps (A05): Gain, Bass, Middle, Treble, Volume.
const AMP_L: &[&str] = &["增益", "低频", "中频", "高频", "音量"];
const AMP_D: &[f32] = &[0.50, 0.50, 0.50, 0.50, 0.80];
// Channel amps from the recovered native runtime schemas.  The channel is
// index 0, so keeping it in the same ordered vector as GPIF means values from
// a score address the real controls instead of shifting Gain/Low/Mid/High.
const A04_L: &[&str] = &["通道", "增益", "低频", "中频", "高频", "临场", "音量"];
const A04_D: &[f32] = &[0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.7];
const A06_L: &[&str] = &["通道", "增益", "低频", "中频", "高频", "临场", "音量", "混响"];
const A06_D: &[f32] = &[0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.7, 0.0];
const A07_L: &[&str] = &["通道", "增益", "低频", "中频", "高频", "临场", "主音量"];
const A07_D: &[f32] = &[0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.7];
const A08_L: &[&str] = &["通道", "增益", "低频", "中频", "高频", "临场", "音量"];
const A08_D: &[f32] = &[0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.7];
const A09_L: &[&str] = &["通道", "增益", "低频", "中频", "高频", "临场", "音量"];
const A09_D: &[f32] = &[0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.7];
const A14_L: &[&str] = &["通道", "增益", "低频", "中频", "高频", "临场", "音量", "混响"];
const A14_D: &[f32] = &[0.0, 0.5, 0.5, 0.5, 0.5, 0.2, 0.1, 0.7];
// E30 Boss GE-7 style and E31 bass equaliser: seven +/-15 dB bands + Level.
const GEQ_E_L: &[&str] = &["100Hz", "200Hz", "400Hz", "800Hz", "1.6kHz", "3.2kHz", "6.4kHz", "电平"];
const GEQ_B_L: &[&str] = &["50Hz", "120Hz", "400Hz", "500Hz", "800Hz", "4.5kHz", "10kHz", "电平"];
const TONEEQ_D: &[f32] = &[0.50; 8];
// E32 Acoustic is a voicing control, not a graphic EQ: Low, High, Body, Level.
const ACOUSTIC_EQ_L: &[&str] = &["低频", "高频", "琴体", "电平"];
const ACOUSTIC_EQ_D: &[f32] = &[0.50, 0.50, 0.50, 0.70];
const COMP_L: &[&str] = &["阈值", "压缩比", "补偿"];
const COMP_D: &[f32] = &[0.55, 0.45, 0.50];
const REVERB_L: &[&str] = &["空间", "衰减", "音色", "混合"];
const REVERB_D: &[f32] = &[0.60, 0.55, 0.55, 0.22];
const DELAY_L: &[&str] = &["时间", "反馈", "音色", "混合"];
const DELAY_D: &[f32] = &[0.35, 0.35, 0.55, 0.28];
const CHORUS_L: &[&str] = &["速率", "深度", "混合", "延迟"];
const CHORUS_D: &[f32] = &[0.30, 0.45, 0.35, 0.35];
const FLANGER_L: &[&str] = &["速率", "深度", "反馈", "混合"];
const FLANGER_D: &[f32] = &[0.22, 0.55, 0.50, 0.40];
const PHASER_L: &[&str] = &["速率", "深度", "反馈", "混合"];
const PHASER_D: &[f32] = &[0.25, 0.60, 0.40, 0.50];
const TREMOLO_L: &[&str] = &["速率", "深度", "波形"];
const TREMOLO_D: &[f32] = &[0.35, 0.55, 0.50];
const VIBRATO_L: &[&str] = &["速率", "深度", "混合"];
const VIBRATO_D: &[f32] = &[0.35, 0.50, 0.60];
const ROTARY_L: &[&str] = &["速率", "深度", "混合", "旋转感"];
const ROTARY_D: &[f32] = &[0.45, 0.50, 0.60, 0.50];
const WAH_L: &[&str] = &["位置/速率", "深度/灵敏度", "共振", "混合"];
const WAH_D: &[f32] = &[0.50, 0.50, 0.50, 0.60];
const OCTAVER_L: &[&str] = &["干声", "八度上", "八度下", "混合"];
const OCTAVER_D: &[f32] = &[0.70, 0.35, 0.20, 0.60];
const VOLUME_L: &[&str] = &["音量"];
const VOLUME_D: &[f32] = &[0.70];
const GEQ10_L: &[&str] = &["31Hz", "62Hz", "125Hz", "250Hz", "500Hz", "1kHz", "2kHz", "4kHz", "8kHz", "16kHz", "电平"];
const GEQ10_D: &[f32] = &[0.5; 11];
const GEQ15_L: &[&str] = &["25Hz", "40Hz", "63Hz", "100Hz", "160Hz", "250Hz", "400Hz", "630Hz", "1kHz", "1.6kHz", "2.5kHz", "4kHz", "6.3kHz", "10kHz", "16kHz", "电平"];
const GEQ15_D: &[f32] = &[0.5; 16];

macro_rules! model {
    ($id:literal, $family:ident, $cat:literal, $labels:ident, $defaults:ident) => {
        ModelDef { id: $id, family: Family::$family, category: $cat, labels: $labels, defaults: $defaults }
    };
}

pub static MODELS: &[ModelDef] = &[
    // -------- amps / cabinets (real A-series classes) --------
    model!("A01_ComboTop30", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    model!("A02_ComboAmericanClean", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    model!("A03_ComboAmericanTweed", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    model!("A04_ComboEddie", Amp, "音箱 / 箱体", A04_L, A04_D),
    model!("A05_StackBritishVintage", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    model!("A06_StackBritishStack", Amp, "音箱 / 箱体", A06_L, A06_D),
    model!("A07_StackRecti", Amp, "音箱 / 箱体", A07_L, A07_D),
    model!("A08_StackModern", Amp, "音箱 / 箱体", A08_L, A08_D),
    model!("A09_StackOverloud", Amp, "音箱 / 箱体", A09_L, A09_D),
    model!("A10_StackClassic", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    model!("A11_StackAural", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    model!("A12_SpeakerRotary", Rotary, "调制", ROTARY_L, ROTARY_D),
    model!("A14_LightBritishLight", Amp, "音箱 / 箱体", A14_L, A14_D),
    model!("A15_LightBassLight", Amp, "音箱 / 箱体", AMP_L, AMP_D),
    // -------- stomp boxes: overdrive / distortion / fuzz --------
    model!("E01_OverdriveBlues", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E02_OverdrivePreamp", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E03_OverdriveScreamer", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E04_OverdriveJordan", Drive, "过载 / 失真 / 法兹", JORDAN_L, JORDAN_D),
    model!("E05_OverdriveBOverdrive", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E06_DistortionRat", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E07_DistortionGrunge", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E08_DistortionDistoPlus", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E09_DistortionClassic", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E10_DistortionMetal", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E11_FuzzMachine", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E12_FuzzFast", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E13_FuzzPi", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    model!("E14_FuzzBender", Drive, "过载 / 失真 / 法兹", DRIVE_L, DRIVE_D),
    // -------- modulation --------
    model!("E15_ChorusEnsemble", Chorus, "调制", CHORUS_L, CHORUS_D),
    model!("E16_ChorusString", Chorus, "调制", CHORUS_L, CHORUS_D),
    model!("E17_ChorusBChorus", Chorus, "调制", CHORUS_L, CHORUS_D),
    model!("E18_FlangerMistress", Flanger, "调制", FLANGER_L, FLANGER_D),
    model!("E19_FlangerJet", Flanger, "调制", FLANGER_L, FLANGER_D),
    model!("E20_Phaser90", Phaser, "调制", PHASER_L, PHASER_D),
    model!("E21_PhaserStone", Phaser, "调制", PHASER_L, PHASER_D),
    model!("E22_VibratoVibe", Vibrato, "调制", VIBRATO_L, VIBRATO_D),
    model!("E23_TremoloOpto", Tremolo, "调制", TREMOLO_L, TREMOLO_D),
    model!("E24_TremoloBias", Tremolo, "调制", TREMOLO_L, TREMOLO_D),
    // -------- reverb / dynamics / pitch / eq / wah / volume --------
    model!("E25_ReverbSpring", Reverb, "混响", REVERB_L, REVERB_D),
    model!("E26_CompressorOrange", Compressor, "压缩 / 动态", COMP_L, COMP_D),
    model!("E27_CompressorSorr", Compressor, "压缩 / 动态", COMP_L, COMP_D),
    model!("E28_PitchOctaver", Octaver, "八度 / 音高", OCTAVER_L, OCTAVER_D),
    model!("E29_PitchWham", Octaver, "八度 / 音高", OCTAVER_L, OCTAVER_D),
    model!("E30_EqGEq", ToneEq, "均衡", GEQ_E_L, TONEEQ_D),
    model!("E31_EqBEq", ToneEq, "均衡", GEQ_B_L, TONEEQ_D),
    model!("E32_EqAcoustic", ToneEq, "均衡", ACOUSTIC_EQ_L, ACOUSTIC_EQ_D),
    model!("E33_WahAutoWah", Wah, "哇音", WAH_L, WAH_D),
    model!("E34_WahGWah", Wah, "哇音", WAH_L, WAH_D),
    model!("E35_WahBWah", Wah, "哇音", WAH_L, WAH_D),
    model!("E36_WahJimi", Wah, "哇音", WAH_L, WAH_D),
    model!("E37_WahBaby", Wah, "哇音", WAH_L, WAH_D),
    model!("E38_WahHorse", Wah, "哇音", WAH_L, WAH_D),
    model!("E39_WahVintage", Wah, "哇音", WAH_L, WAH_D),
    model!("E40_Volume", Volume, "音量", VOLUME_L, VOLUME_D),
    // -------- studio rack models --------
    model!("M01_StudioReverbHallConcertHall", Reverb, "混响", REVERB_L, REVERB_D),
    model!("M02_StudioReverbHallSmallTheater", Reverb, "混响", REVERB_L, REVERB_D),
    model!("M03_StudioReverbRoomStudioA", Reverb, "混响", REVERB_L, REVERB_D),
    model!("M04_StudioReverbRoomAmbience", Reverb, "混响", REVERB_L, REVERB_D),
    model!("M05_StudioReverbPlatePercussive", Reverb, "混响", REVERB_L, REVERB_D),
    model!("M06_DynamicAnalogDynamic", Compressor, "压缩 / 动态", COMP_L, COMP_D),
    model!("M07_DynamicClassicDynamic", Compressor, "压缩 / 动态", COMP_L, COMP_D),
    model!("M08_GraphicEQ10Band", GraphicEq, "均衡", GEQ10_L, GEQ10_D),
    model!("M09_GraphicEQ15Band", GraphicEq, "均衡", GEQ15_L, GEQ15_D),
    model!("M11_DelayTapeDelay", Delay, "延迟", DELAY_L, DELAY_D),
    model!("M12_DelayDigitalDelay", Delay, "延迟", DELAY_L, DELAY_D),
    model!("M13_ModulationDigitalChorus", Chorus, "调制", CHORUS_L, CHORUS_D),
    model!("M15_LimiterCompressorExpander", Compressor, "压缩 / 动态", COMP_L, COMP_D),
];

/// Look up by exact GPIF class id (also accepts a bare category prefix only
/// when it is itself a full id).
pub fn model_by_id(id: &str) -> Option<&'static ModelDef> {
    let id = id.trim();
    MODELS.iter().find(|m| m.id == id)
}

/// Native channel labels in increasing-normalized-value order.  A08 has three
/// positions (Clean=0, Crunch=.5, Lead=1); the other channel amps have two
/// endpoints.  An enum is a switch, not a continuous extra tone knob.
pub fn channel_labels(model_id: &str) -> Option<&'static [&'static str]> {
    match model_id {
        "A04_ComboEddie" | "A06_StackBritishStack" | "A07_StackRecti" => Some(&["Clean", "Dist"]),
        "A08_StackModern" => Some(&["Clean", "Crunch", "Lead"]),
        "A09_StackOverloud" => Some(&["Clean", "Lead"]),
        "A14_LightBritishLight" => Some(&["Clean", "Disto"]),
        _ => None,
    }
}

/// Index into `channel_labels()`, using the same nearest-endpoint snapping as
/// the native getter.  Binary switches store 1.0 for the second position.
pub fn channel_index(model_id: &str, normalized: f32) -> usize {
    let n = channel_labels(model_id).map(|v| v.len()).unwrap_or(1);
    let v = clamp_normalized(normalized);
    if n <= 1 { return 0; }
    let pos = v * (n - 1) as f32;
    (pos + 0.5).floor() as usize
}

/// Stored normalized value for a discrete channel position.
pub fn channel_position(model_id: &str, index: usize) -> f32 {
    let n = channel_labels(model_id).map(|v| v.len()).unwrap_or(1).max(1);
    index.min(n - 1) as f32 / (n - 1) as f32
}

fn clamp_normalized(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// Distinct categories in catalogue order (for the library picker).
pub fn categories() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for m in MODELS {
        if !out.contains(&m.category) {
            out.push(m.category);
        }
    }
    out
}
