//! AMAudio `Looper::read` semantics over already-decoded PCM frames.
//!
//! The raw PCM is kept as a left vector plus an optional right vector. The
//! loop boundaries and cursor stay in signed frame units, exactly like the
//! native 64-bit fields. `read` emits interleaved frames and always clears
//! the caller's output first.

use crate::ogg::SampleData;

/// Puller for raw PCM frames with optional sustain looping and starting cues.
#[derive(Debug, Clone)]
pub struct Looper {
    left: Vec<f32>,
    right: Option<Vec<f32>>,
    has_loop: bool,
    loop_start: i64,
    end_boundary: i64,
    cursor: i64,
    starting_frame: i64,
    cues: [i64; 2],
}

impl Looper {
    /// Constructs a looper from PCM and decoder metadata.
    ///
    /// `right` is `None` for mono and `Some(right channel)` for stereo; stereo
    /// channels must have the same length. `loop_start` and `loop_end` are in
    /// frames, with exclusive `loop_end`. `cue_points` is `[selector0, selector1]`.
    /// The initial cursor and starting frame are both 0.
    pub fn new(
        left: Vec<f32>,
        right: Option<Vec<f32>>,
        has_loop: bool,
        loop_start: i64,
        loop_end: i64,
        cue_points: [i64; 2],
    ) -> Self {
        if let Some(right_channel) = &right {
            assert_eq!(
                right_channel.len(),
                left.len(),
                "stereo Looper channels must have equal frame counts"
            );
        }
        Self {
            left,
            right,
            has_loop,
            loop_start,
            end_boundary: loop_end,
            cursor: 0,
            starting_frame: 0,
            cues: cue_points,
        }
    }

    /// Builds a looper from decoded [`SampleData`] using effective AMAudio rules:
    /// the last `smpl` loop, fallback end = frame count, and both cue getters.
    pub fn from_sample_data(data: &SampleData) -> Self {
        let frames = data.frames();
        let (left, right) = if data.channels == 1 {
            (data.pcm.clone(), None)
        } else {
            let mut left = Vec::with_capacity(frames);
            let mut right = Vec::with_capacity(frames);
            for frame in data.pcm.chunks_exact(2) {
                left.push(frame[0]);
                right.push(frame[1]);
            }
            (left, Some(right))
        };
        let metadata = &data.metadata;
        let has_loop = metadata.has_loop();
        let loop_start = metadata.loop_start();
        let loop_end = metadata.loop_end(frames);
        let cues = metadata.cue_points();
        Self::new(left, right, has_loop, loop_start, loop_end, cues)
    }

    /// Channel count: 1 for mono, 2 for stereo.
    pub fn channels(&self) -> usize {
        if self.right.is_some() { 2 } else { 1 }
    }

    /// Total raw PCM frames per channel.
    pub fn frame_count(&self) -> usize {
        self.left.len()
    }

    /// Decoder `hasLoop` flag. `disable_loop` deliberately leaves this true.
    pub fn has_loop(&self) -> bool {
        self.has_loop
    }

    /// Stored loop start (`Impl+0x20`); unchanged by `disable_loop`.
    pub fn loop_start(&self) -> i64 {
        self.loop_start
    }

    /// Internal end boundary (`Impl+0x18`): initially loop end / frame count,
    /// overwritten with loop start by `disable_loop`.
    pub fn end_boundary(&self) -> i64 {
        self.end_boundary
    }

    /// Current next-frame cursor.
    pub fn cursor(&self) -> i64 {
        self.cursor
    }

    /// Cached starting frame restored by `reset`.
    pub fn starting_frame(&self) -> i64 {
        self.starting_frame
    }

    /// Raw AMAudio starting-cue getter, before clamping.
    pub fn cue_point(&self, selector: usize) -> i64 {
        match selector {
            0 => self.cues[0],
            1 => self.cues[1],
            _ => 0,
        }
    }

    /// Manually positions the cursor without changing the cached starting frame.
    pub fn set_cursor(&mut self, frame: i64) {
        self.cursor = frame;
    }

    /// Sets a new starting frame, clamped to `[0, loop_start]`. If it differs
    /// from the current starting frame, both starting frame and cursor change;
    /// if equal, the current cursor is left alone (GP7SamplePlayer behavior).
    pub fn set_starting_frame(&mut self, frame: i64) -> i64 {
        let clamped = frame.clamp(0, self.loop_start.max(0));
        if clamped != self.starting_frame {
            self.starting_frame = clamped;
            self.cursor = clamped;
        }
        self.starting_frame
    }

    /// Selects a cached cue offset, clamps it to `[0, loop_start]`, and applies
    /// it with the same change test as `set_starting_frame`.
    ///
    /// Selectors other than 0/1 resolve to frame offset 0, as in AMAudio.
    pub fn set_starting_cue(&mut self, selector: usize) -> i64 {
        let frame = self.cue_point(selector).max(0).min(self.loop_start.max(0));
        if frame != self.starting_frame {
            self.starting_frame = frame;
            self.cursor = frame;
        }
        self.starting_frame
    }

    /// Restores the cursor to the cached starting frame.
    pub fn reset(&mut self) {
        self.cursor = self.starting_frame;
    }

    /// Native `disableLoop`: writes the internal end boundary with loopStart,
    /// yielding a zero-length playback range. With cursor below loopStart the
    /// looper emits only the pre-loop frames, then short-reads / emits zeros.
    pub fn disable_loop(&mut self) {
        self.end_boundary = self.loop_start;
    }

    /// Reads up to `frames` raw frames into an interleaved `out` buffer.
    ///
    /// The entire `out` slice is zero-filled first. Capacity is bounded by
    /// `out.len() / channels`; the returned value is the number of frames
    /// actually written. Unwritten frames stay zero.
    pub fn read(&mut self, frames: usize, out: &mut [f32]) -> usize {
        out.fill(0.0);
        let channels = self.channels();
        let need = frames.min(out.len() / channels);
        if need == 0 {
            return 0;
        }

        let (range_start, range_end) = if self.has_loop {
            (self.loop_start, self.end_boundary)
        } else {
            (self.end_boundary, self.end_boundary)
        };
        let mut cursor = self.cursor;

        // Signed formula from AMAudio: fold cursors past the end ONLY.
        if cursor > range_end {
            let length = range_end - range_start;
            if length == 0 {
                if range_end != 0 {
                    cursor = range_end;
                }
            } else {
                cursor = (cursor - range_start) % length + range_start;
            }
        }

        let raw_frames = self.left.len();
        let mut written = 0usize;
        while written < need {
            if cursor == range_end {
                cursor = range_start;
            }
            if cursor >= range_end || cursor < 0 {
                break;
            }
            let remaining_in_range = (range_end - cursor) as u64;
            let chunk = remaining_in_range.min((need - written) as u64) as usize;
            if chunk == 0 {
                break;
            }
            let source_index = cursor as usize;
            if source_index >= raw_frames {
                // Malformed bounds can point beyond the decoded PCM. Stop safely
                // instead of indexing out of range; the raw metadata is untouched.
                break;
            }
            let available = chunk.min(raw_frames - source_index);
            match &self.right {
                Some(right) => {
                    for index in 0..available {
                        let destination = (written + index) * 2;
                        out[destination] = self.left[source_index + index];
                        out[destination + 1] = right[source_index + index];
                    }
                }
                None => {
                    out[written..written + available]
                        .copy_from_slice(&self.left[source_index..source_index + available]);
                }
            }
            written += available;
            cursor += available as i64;
            if available < chunk {
                break;
            }
        }
        self.cursor = cursor;
        written
    }
}
