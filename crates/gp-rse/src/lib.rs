//! # gp-rse — self-contained AMAudio-compatible RSE playback core
//!
//! Pure Rust, no audio device or UI dependency. It reads Guitar Pro `.gp7bank`
//! sample archives, decodes their Ogg Vorbis payloads with lewton, restores the
//! AMAudio `smpl`/`cue ` semantics, and renders stereo `f32` PCM voices.
//!
//! ## Data flow
//!
//! ```text
//! Bank::open(path) / Bank::from_bytes
//!   ├─ header + entry table (AMARCHIVE), Samples.xml -> BankInfo / groups
//!   └─ group.samples[i].waves[j].file (an Ogg archive record name)
//!         │ Bank::ogg_bytes(file)  (or Bank::sample_data(file))
//!         ▼
//! SampleData::decode(bytes) / decode_file(bytes) / decode_ogg(bytes)
//!   ├─ lewton Ogg Vorbis -> interleaved f32 PCM, sample_rate, channels
//!   ├─ comments: Vec<(String, String)> (all Vorbis comments preserved)
//!   └─ OggMetadata: base64 `smpl` + `cue ` -> RIFF fields, loops, cue offsets
//!         │ SampleData::voice(output_rate) / SampleData::voice_with_wave(rate, &wave)
//!         ▼
//! Voice::new / Voice::from_wave
//!   └─ Looper::from_sample_data(raw PCM + effective loop/cues)
//!         │ Voice::render_stereo(out_l, out_r)
//!         ▼
//! Looper::read -> raw PCM / zeros -> streaming linear resampler
//!   -> pitch/gain/SoundCorrection -> optional 8 ms release fade -> stereo PCM
//! ```
//!
//! ## Fidelity and deliberate simplifications
//!
//! **Exact / faithful to the reverse-engineered behavior**
//! - Container header fields (magic `AMARCHIVE`, version, entry count, table
//!   size, table offset) and `(u64 offset, u32 size, NUL name)` records. Payloads
//!   are returned as borrowed slices of the original archive bytes.
//! - `Samples.xml` groups are `<Node class>` paths and their `<Samples>` leaves.
//!   Known `Sample` attributes: `midi`, `string`, `dynamic`, `option`; known
//!   `Wave` attributes: `pickup`, `file`, `repitch`, `gain`, plus optional
//!   `ratio` (none in the 350-bank retail corpus; `None` when absent).
//!   `dynamic_index` is likewise optional and absent from retail XML. Unknown
//!   attributes/elements and `SoundBank@description` are ignored.
//! - Vorbis comments are read verbatim. `smpl` base64 values contain a complete
//!   RIFF chunk header (`smpl`, u32 size, body); parsed in order: manufacturer,
//!   product, samplePeriod, midiUnityNote, midiPitchFraction, smpteFormat,
//!   smpteOffset, numSampleLoops, samplerData, then 24-byte loop records.
//!   AMAudio head-inserts loops and reads the last inserted node, which is the
//!   **last loop in file order** (`SmplChunk::loops.last()`). `hasLoop` is only
//!   `numSampleLoops != 0`. Loop `start` is in decoded PCM frames; `end` is
//!   exclusive. No loop: start = 0 and end = frame count. Raw type/fraction/
//!   playCount fields are preserved but never filter or limit playback.
//! - `cue ` base64 values: `cue ` fourcc, u32 size, u32 count, then 24-byte
//!   entries `{id, position, chunkFourCC[4], chunkStart, blockStart,
//!   sampleOffset}`. With at least two entries, `cue_point(0)` is the first
//!   entry's sampleOffset and `cue_point(1)` is the last file entry's
//!   sampleOffset (the second entry when there are exactly two); otherwise 0.
//! - `Looper::read`: zero-fills output; enabled loop uses `[loop_start, end)`;
//!   initial cursor 0 plays the attack `[0, end)` first, wraps at `end` to
//!   `loop_start` within the same read, then repeats only `[loop_start, end)`;
//!   `cursor > end` uses the signed fold formula; zero-length ranges stop;
//!   `disable_loop` overwrites only endBoundary with loopStart, yielding at most
//!   the pre-loop frames; no-loop samples play `[0, frame_count)` once.
//!   `set_starting_frame` / `set_starting_cue` clamp to `[0, loop_start]` and
//!   change cursor only when the cached starting frame changes; `reset` returns
//!   to that cached start.
//! - `SoundCorrection` is two optional values (`Option<f32>` present+value).
//!   Type 0 is subtracted from base pitch as semitones; type 1 multiplies linear
//!   gain and defaults to 1.0 only when absent.
//! - `Voice` clamps the requested base pitch to `[-24, +24]` semitones; the
//!   effective pitch subtracts correction[0]; source step is
//!   `(sample_rate / output_rate) * 2^(effective / 12)`. Gain is
//!   `10^(gain_db / 20) * correction[1].unwrap_or(1.0)`. `Voice::from_wave` maps
//!   `Wave.repitch * 0.01` to correction[0], `Wave.ratio` (if present) to
//!   correction[1], and `Wave.gain_db` to the dB gain.
//!
//! **Simplified or newly added (not native-instruction-identical)**
//! - Vorbis PCM comes from lewton i16 packets scaled by `1/32768`; mono/stereo
//!   only. Native AMAudio's float conversion may differ in last-bit rounding.
//! - Pitch/time conversion uses streaming **linear interpolation** with
//!   lookahead across loop seams. It is not AMAudio's windowed overlap
//!   SampleConverter; there is no anti-alias filter and no phase vocoder.
//! - `Voice::release` (8 ms linear fade), `stop_immediately`, `retrigger`,
//!   stereo duplication of mono, and the convenience accessors are
//!   library additions. Native Looper has no fade envelope.
//! - Malformed metadata returns an error. Valid metadata is preserved exactly;
//!   if loop bounds point outside decoded PCM, the looper stops safely instead
//!   of reading out of bounds. This safety guard is not in the native code.
//!
//! ## Typical integration
//!
//! ```no_run
//! use gp_rse::{Bank, SampleData};
//! # fn run() -> gp_rse::Result<()> {
//! let bank = Bank::open("Tele-Guitar.gp7bank")?;
//! let wave = &bank.groups[0].samples[0].waves[0];
//! let data = bank.sample_data(&wave.file)?; // or SampleData::decode(bank.ogg_bytes(..)?)
//! let mut voice = data.voice_with_wave(48_000, wave)?; // or Voice::new(&data, 48_000)?
//! voice.set_pitch_semitones(2.0);
//! let (mut left, mut right) = (vec![0.0; 480], vec![0.0; 480]);
//! voice.render_stereo(&mut left, &mut right);
//! # Ok(()) }
//! ```

#![forbid(unsafe_code)]

pub mod bank;
pub mod correction;
pub mod error;
pub mod looper;
pub mod ogg;
pub mod voice;

pub use bank::{parse_samples_xml, Bank, BankEntry, BankHeader, BankInfo, Group, Sample, Wave};
pub use correction::{SoundCorrection, CORRECTION_GAIN, CORRECTION_PITCH};
pub use error::{Result, RseError};
pub use looper::Looper;
pub use ogg::{
    decode_file, decode_ogg, parse_cue_comment, parse_smpl_comment, CueChunk, CuePoint,
    OggMetadata, SampleData, SampleLoop, SmplChunk,
};
pub use voice::{Voice, RELEASE_SECONDS};
