//! Ogg Vorbis decoding and embedded `smpl` / `cue ` comment metadata.
//!
//! All decoded PCM is stored as interleaved `f32` in `[-1, 1]` (i16 / 32768).
//! The complete Vorbis comment list is preserved verbatim. AMAudio interprets
//! two base64 comments as complete RIFF-style chunks (`fourcc`, `u32 size`,
//! then the chunk body): `smpl` and `cue ` (the latter key has a trailing space).

use std::io::Cursor;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use lewton::inside_ogg::OggStreamReader;

use crate::error::{Result, RseError};

/// One entry of the RIFF `smpl` loop table (6 little-endian `u32` values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SampleLoop {
    /// `dwIdentifier` / cue-point id; stored, not used to select the loop.
    pub cue_point_id: u32,
    /// `dwType` (0 = forward); stored, not filtered by AMAudio.
    pub loop_type: u32,
    /// Loop start frame (inclusive), in decoded PCM frames.
    pub start: u32,
    /// Loop end frame (exclusive), in decoded PCM frames.
    pub end: u32,
    /// `dwFraction`, stored but not consumed by playback.
    pub fraction: u32,
    /// `dwPlayCount`, stored but not enforced by playback.
    pub play_count: u32,
}

/// Parsed `smpl` chunk. `loops` stays in file order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SmplChunk {
    /// Declared RIFF chunk size (body bytes, excluding fourcc and size field).
    pub chunk_size: u32,
    pub manufacturer: u32,
    pub product: u32,
    /// Sample period in nanoseconds (stored only).
    pub sample_period: u32,
    /// `midiUnityNote` (stored only).
    pub midi_unity_note: u32,
    pub midi_pitch_fraction: u32,
    pub smpte_format: u32,
    pub smpte_offset: u32,
    /// Declared `numSampleLoops`. Equals `loops.len()` for a valid chunk.
    pub num_sample_loops: u32,
    pub sampler_data: u32,
    /// Loop records in increasing file order (first file loop at index 0).
    pub loops: Vec<SampleLoop>,
}

impl SmplChunk {
    /// Parses decoded base64 bytes: `"smpl"`, `u32 size`, then the 36-byte
    /// fixed header and `numSampleLoops * 24` bytes of loop records.
    pub fn from_riff(raw: &[u8]) -> Result<Self> {
        let (chunk_size, body) = embedded_body(raw, b"smpl", "smpl")?;
        let mut pos = 0usize;
        let manufacturer = read_u32(body, &mut pos, "smpl.manufacturer")?;
        let product = read_u32(body, &mut pos, "smpl.product")?;
        let sample_period = read_u32(body, &mut pos, "smpl.samplePeriod")?;
        let midi_unity_note = read_u32(body, &mut pos, "smpl.midiUnityNote")?;
        let midi_pitch_fraction = read_u32(body, &mut pos, "smpl.midiPitchFraction")?;
        let smpte_format = read_u32(body, &mut pos, "smpl.smpteFormat")?;
        let smpte_offset = read_u32(body, &mut pos, "smpl.smpteOffset")?;
        let num_sample_loops = read_u32(body, &mut pos, "smpl.numSampleLoops")?;
        let sampler_data = read_u32(body, &mut pos, "smpl.samplerData")?;
        let count = num_sample_loops as usize;
        let loop_bytes = count
            .checked_mul(24)
            .ok_or_else(|| RseError::InvalidMetadata("smpl loop count overflows".into()))?;
        let needed = pos
            .checked_add(loop_bytes)
            .ok_or_else(|| RseError::InvalidMetadata("smpl loop table size overflows".into()))?;
        if body.len() < needed {
            return Err(RseError::InvalidMetadata(format!(
                "smpl declares {count} loops ({needed} body bytes needed) but chunk size is {chunk_size}"
            )));
        }
        let mut loops = Vec::with_capacity(count);
        for _ in 0..count {
            loops.push(SampleLoop {
                cue_point_id: read_u32(body, &mut pos, "smpl.loop.cuePointID")?,
                loop_type: read_u32(body, &mut pos, "smpl.loop.type")?,
                start: read_u32(body, &mut pos, "smpl.loop.start")?,
                end: read_u32(body, &mut pos, "smpl.loop.end")?,
                fraction: read_u32(body, &mut pos, "smpl.loop.fraction")?,
                play_count: read_u32(body, &mut pos, "smpl.loop.playCount")?,
            });
        }
        Ok(Self {
            chunk_size,
            manufacturer,
            product,
            sample_period,
            midi_unity_note,
            midi_pitch_fraction,
            smpte_format,
            smpte_offset,
            num_sample_loops,
            sampler_data,
            loops,
        })
    }

    /// File-order last loop: AMAudio head-inserts each record, so this is the
    /// single loop record used by `loopStart()` / `loopEnd()`.
    pub fn last_loop(&self) -> Option<&SampleLoop> {
        self.loops.last()
    }

    /// AMAudio `hasLoop`: only `numSampleLoops != 0` is checked.
    pub fn has_loop(&self) -> bool {
        self.num_sample_loops != 0
    }
}

/// One 24-byte RIFF `cue ` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CuePoint {
    pub id: u32,
    pub position: u32,
    /// `fccChunk`, normally ASCII `data` without a terminator.
    pub chunk: [u8; 4],
    pub chunk_start: u32,
    pub block_start: u32,
    /// `dwSampleOffset`: the only cue field returned by AMAudio.
    pub sample_offset: u32,
}

/// Parsed `cue ` chunk. `points` stays in file order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CueChunk {
    /// Declared RIFF chunk size (body bytes).
    pub chunk_size: u32,
    /// Declared cue point count (equals `points.len()` for a valid chunk).
    pub count: u32,
    pub points: Vec<CuePoint>,
}

impl CueChunk {
    /// Parses decoded base64 bytes: `"cue "`, `u32 size`, `u32 count`, then
    /// `count * 24` bytes of cue records.
    pub fn from_riff(raw: &[u8]) -> Result<Self> {
        let (chunk_size, body) = embedded_body(raw, b"cue ", "cue ")?;
        let mut pos = 0usize;
        let count = read_u32(body, &mut pos, "cue.count")?;
        let entries = count as usize;
        let cue_bytes = entries
            .checked_mul(24)
            .ok_or_else(|| RseError::InvalidMetadata("cue count overflows".into()))?;
        let needed = pos
            .checked_add(cue_bytes)
            .ok_or_else(|| RseError::InvalidMetadata("cue table size overflows".into()))?;
        if body.len() < needed {
            return Err(RseError::InvalidMetadata(format!(
                "cue declares {count} points ({needed} body bytes needed) but chunk size is {chunk_size}"
            )));
        }
        let mut points = Vec::with_capacity(entries);
        for _ in 0..entries {
            points.push(CuePoint {
                id: read_u32(body, &mut pos, "cue.id")?,
                position: read_u32(body, &mut pos, "cue.position")?,
                chunk: read_fourcc(body, &mut pos, "cue.chunkFourCC")?,
                chunk_start: read_u32(body, &mut pos, "cue.chunkStart")?,
                block_start: read_u32(body, &mut pos, "cue.blockStart")?,
                sample_offset: read_u32(body, &mut pos, "cue.sampleOffset")?,
            });
        }
        Ok(Self { chunk_size, count, points })
    }

    /// AMAudio `OggVorbisDecoder::cuePoint(selector)` semantics: requires at
    /// least two entries. Selector 0 returns the first entry in the file,
    /// selector 1 returns the last entry inserted (the last in the file after
    /// AMAudio's head insertion), and any other selector returns 0.
    pub fn cue_point(&self, selector: usize) -> i64 {
        if self.points.len() < 2 {
            return 0;
        }
        let offset = match selector {
            0 => self.points.first().map(|point| point.sample_offset),
            1 => self.points.last().map(|point| point.sample_offset),
            _ => None,
        };
        offset.unwrap_or(0) as i64
    }
}

/// Effective metadata consumed by AMAudio's decoder accessors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OggMetadata {
    pub smpl: Option<SmplChunk>,
    pub cue: Option<CueChunk>,
}

impl OggMetadata {
    /// Extracts `smpl` and `cue ` values from the full Vorbis comment list.
    /// Other comments (vendor strings, `inst`, `LIST`, etc.) remain in
    /// [`SampleData::comments`] and are ignored here.
    pub fn from_comments(comments: &[(String, String)]) -> Result<Self> {
        let mut metadata = Self::default();
        if let Some(value) = find_comment(comments, "smpl") {
            metadata.smpl = Some(parse_smpl_comment(value)?);
        }
        if let Some(value) = find_comment(comments, "cue ") {
            metadata.cue = Some(parse_cue_comment(value)?);
        }
        Ok(metadata)
    }

    /// True only when an `smpl` chunk declares at least one loop.
    pub fn has_loop(&self) -> bool {
        self.smpl.as_ref().is_some_and(SmplChunk::has_loop)
    }

    /// Effective loop start: last loop's signed 32-bit `start`; 0 without a loop.
    pub fn loop_start(&self) -> i64 {
        self.smpl
            .as_ref()
            .filter(|smpl| smpl.has_loop())
            .and_then(SmplChunk::last_loop)
            .map_or(0, |sample_loop| i64::from(sample_loop.start as i32))
    }

    /// Effective loop end: last loop's signed 32-bit `end`; `frame_count`
    /// without a loop. It is exclusive and is not clamped to the PCM length.
    pub fn loop_end(&self, frame_count: usize) -> i64 {
        self.smpl
            .as_ref()
            .filter(|smpl| smpl.has_loop())
            .and_then(SmplChunk::last_loop)
            .map_or(frame_count as i64, |sample_loop| i64::from(sample_loop.end as i32))
    }

    /// `cue_point(selector)` result, or 0 when no usable cue chunk exists.
    pub fn cue_point(&self, selector: usize) -> i64 {
        self.cue.as_ref().map_or(0, |cue| cue.cue_point(selector))
    }

    /// Both selectable starting cue offsets, in frames: `[first, last]`.
    pub fn cue_points(&self) -> [i64; 2] {
        [self.cue_point(0), self.cue_point(1)]
    }
}

/// Decodes a base64 `smpl` Vorbis comment value into its chunk.
pub fn parse_smpl_comment(value: &str) -> Result<SmplChunk> {
    SmplChunk::from_riff(&decode_comment_value(value)?)
}

/// Decodes a base64 `cue ` Vorbis comment value into its chunk.
pub fn parse_cue_comment(value: &str) -> Result<CueChunk> {
    CueChunk::from_riff(&decode_comment_value(value)?)
}

/// Decoded audio plus the untouched Vorbis comments and effective metadata.
#[derive(Debug, Clone)]
pub struct SampleData {
    /// Interleaved decoded PCM (`frames * channels` floats), already scaled to [-1, 1].
    pub pcm: Vec<f32>,
    pub sample_rate: u32,
    /// 1 (mono) or 2 (stereo).
    pub channels: u16,
    /// Every Vorbis comment as `(key, value)`, in stream order, verbatim.
    pub comments: Vec<(String, String)>,
    /// Vorbis comment vendor string.
    pub vendor: String,
    /// Parsed effective `smpl` / `cue ` metadata.
    pub metadata: OggMetadata,
}

impl SampleData {
    /// Decodes an Ogg Vorbis payload (for example from [`crate::bank::Bank::ogg_bytes`]).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        decode_ogg(bytes)
    }

    /// Number of decoded PCM frames per channel.
    pub fn frames(&self) -> usize {
        let channels = usize::from(self.channels);
        if channels == 0 { 0 } else { self.pcm.len() / channels }
    }

    /// Playback duration in seconds at the decoded sample rate.
    pub fn duration_seconds(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / f64::from(self.sample_rate)
        }
    }
}

/// Convenience alias for [`SampleData::decode`].
pub fn decode_file(bytes: &[u8]) -> Result<SampleData> {
    SampleData::decode(bytes)
}

/// Decodes an Ogg Vorbis payload with lewton and parses its RIFF metadata comments.
pub fn decode_ogg(bytes: &[u8]) -> Result<SampleData> {
    if bytes.len() < 4 || &bytes[..4] != b"OggS" {
        return Err(RseError::InvalidOgg("payload does not start with OggS".into()));
    }
    let mut reader = OggStreamReader::new(Cursor::new(bytes))
        .map_err(|error| RseError::InvalidOgg(format!("headers: {error}")))?;
    let sample_rate = reader.ident_hdr.audio_sample_rate;
    let channels = u16::from(reader.ident_hdr.audio_channels);
    if channels != 1 && channels != 2 {
        return Err(RseError::UnsupportedChannels(channels));
    }
    if sample_rate == 0 {
        return Err(RseError::InvalidOgg("identification header has sample rate 0".into()));
    }
    let vendor = reader.comment_hdr.vendor.clone();
    let comments = reader.comment_hdr.comment_list.clone();
    let metadata = OggMetadata::from_comments(&comments)?;
    let channels_usize = usize::from(channels);
    let mut pcm = Vec::new();
    loop {
        let packet = reader
            .read_dec_packet_itl()
            .map_err(|error| RseError::InvalidOgg(format!("packet decode: {error}")))?;
        let Some(packet) = packet else { break };
        if packet.len() % channels_usize != 0 {
            return Err(RseError::InvalidOgg(format!(
                "decoded packet has {} values, not a multiple of {channels} channels",
                packet.len()
            )));
        }
        pcm.reserve(packet.len());
        pcm.extend(packet.into_iter().map(|sample| f32::from(sample) / 32768.0));
    }
    Ok(SampleData { pcm, sample_rate, channels, comments, vendor, metadata })
}

fn find_comment<'a>(comments: &'a [(String, String)], wanted: &str) -> Option<&'a str> {
    comments
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
        .or_else(|| {
            comments.iter().find(|(key, _)| {
                key.trim().eq_ignore_ascii_case(wanted.trim())
            })
        })
        .map(|(_, value)| value.as_str())
}

fn decode_comment_value(value: &str) -> Result<Vec<u8>> {
    let mut encoded: String = value.chars().filter(|ch| !ch.is_ascii_whitespace()).collect();
    let remainder = encoded.len() % 4;
    if remainder != 0 {
        encoded.extend(std::iter::repeat('=').take(4 - remainder));
    }
    STANDARD
        .decode(encoded.as_bytes())
        .map_err(|error| RseError::InvalidMetadata(format!("base64 comment: {error}")))
}

fn embedded_body<'a>(raw: &'a [u8], expected: &[u8; 4], label: &str) -> Result<(u32, &'a [u8])> {
    if raw.len() < 8 {
        return Err(RseError::InvalidMetadata(format!(
            "{label} comment decodes to {} bytes, shorter than fourcc+size",
            raw.len()
        )));
    }
    if &raw[..4] != expected {
        return Err(RseError::InvalidMetadata(format!(
            "{label} chunk has unexpected fourcc {:?}",
            &raw[..4]
        )));
    }
    let chunk_size = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let end = 8usize
        .checked_add(chunk_size as usize)
        .ok_or_else(|| RseError::InvalidMetadata(format!("{label} chunk size overflows")))?;
    let body = raw.get(8..end).ok_or_else(|| {
        RseError::InvalidMetadata(format!(
            "{label} declares chunk size {chunk_size} but only {} payload bytes follow",
            raw.len().saturating_sub(8)
        ))
    })?;
    Ok((chunk_size, body))
}

fn read_u32(bytes: &[u8], pos: &mut usize, label: &str) -> Result<u32> {
    let end = pos
        .checked_add(4)
        .ok_or_else(|| RseError::InvalidMetadata(format!("{label}: offset overflow")))?;
    let field = bytes.get(*pos..end).ok_or_else(|| {
        RseError::InvalidMetadata(format!("{label}: truncated u32 at body offset {}", *pos))
    })?;
    *pos = end;
    Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
}

fn read_fourcc(bytes: &[u8], pos: &mut usize, label: &str) -> Result<[u8; 4]> {
    let end = pos
        .checked_add(4)
        .ok_or_else(|| RseError::InvalidMetadata(format!("{label}: offset overflow")))?;
    let field = bytes.get(*pos..end).ok_or_else(|| {
        RseError::InvalidMetadata(format!("{label}: truncated fourcc at body offset {}", *pos))
    })?;
    *pos = end;
    Ok([field[0], field[1], field[2], field[3]])
}
