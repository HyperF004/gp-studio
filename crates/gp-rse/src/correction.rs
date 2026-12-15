//! AMAudio `SoundCorrection`: two independent optional `f32` values.
//!
//! The native object is two `{ bool present; float value; }` slots. Only slots
//! 0 and 1 are valid: type 0 is pitch correction in semitones and type 1 is a
//! linear amplitude multiplier. The container itself does not interpret them.

/// Type 0 correction: semitones subtracted from the voice's base pitch.
pub const CORRECTION_PITCH: usize = 0;
/// Type 1 correction: linear gain multiplier applied on top of dB gain.
pub const CORRECTION_GAIN: usize = 1;

/// Two-slot present+value correction store. An unset slot reads as `None`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SoundCorrection {
    slots: [Option<f32>; 2],
}

impl SoundCorrection {
    pub const PITCH: usize = CORRECTION_PITCH;
    pub const GAIN: usize = CORRECTION_GAIN;

    /// Creates a correction store with both slots absent.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `type` to present with `value`. Types other than 0 or 1 are ignored.
    pub fn set(&mut self, kind: usize, value: f32) {
        if let Some(slot) = self.slots.get_mut(kind) {
            *slot = Some(value);
        }
    }

    /// Returns the present value for `type`, or `None` if absent or invalid.
    pub fn get(&self, kind: usize) -> Option<f32> {
        self.slots.get(kind).copied().flatten()
    }

    /// Makes one slot absent again (a Rust-side convenience; not an AMAudio API).
    pub fn clear(&mut self, kind: usize) {
        if let Some(slot) = self.slots.get_mut(kind) {
            *slot = None;
        }
    }
}
