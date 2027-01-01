//! Sample-offset CC11 and CC74 for the two guitar sources.
use super::{MidiEvent, MidiMessage};
pub(super) struct LaneExpression {
    gain: f32,
    target: f32,
    position: f32,
    wah: f32,
    low: [f32; 2],
    band: [f32; 2],
}
impl Default for LaneExpression {
    fn default() -> Self {
        Self {
            gain: 1.,
            target: 1.,
            position: 0.,
            wah: 0.,
            low: [0.; 2],
            band: [0.; 2],
        }
    }
}
impl LaneExpression {
    pub(super) fn process(
        &mut self,
        events: &[MidiEvent],
        l: &mut [f32],
        r: &mut [f32],
        rate: f32,
    ) {
        if self.gain == 1.
            && self.target == 1.
            && self.position == 0.
            && self.wah == 0.
            && !events.iter().any(|e| {
                matches!(
                    e.message,
                    MidiMessage::ControlChange {
                        controller: 11 | 74,
                        ..
                    }
                )
            })
        {
            return;
        }
        let mut j = 0;
        let slew = (210. / rate).min(1.);
        for (i, (a, b)) in l.iter_mut().zip(r).enumerate() {
            while j < events.len() && events[j].sample_offset as usize <= i {
                match events[j].message {
                    MidiMessage::ControlChange {
                        controller: 11,
                        value,
                        ..
                    } => {
                        self.target = value as f32 / 127.;
                        if value == 0 {
                            self.gain = 0.
                        }
                    }
                    MidiMessage::ControlChange {
                        controller: 74,
                        value,
                        ..
                    } => self.wah = (value as f32 - 64.) / 64.,
                    _ => {}
                }
                j += 1;
            }
            self.gain += (self.target - self.gain) * slew;
            self.position += (self.wah - self.position) * slew * 0.35;
            if (self.gain - self.target).abs() < 0.0001 {
                self.gain = self.target
            }
            if (self.position - self.wah).abs() < 0.0001 {
                self.position = self.wah
            }
            let f = (std::f32::consts::TAU * (1150. + 780. * self.position) / rate).min(0.7);
            for (k, x) in [a, b].into_iter().enumerate() {
                if self.position != 0. {
                    self.low[k] += f * self.band[k];
                    self.band[k] += f * (*x - self.low[k] - 0.6 * self.band[k]);
                    *x += self.position.abs() * (0.62 * self.band[k] - 0.46 * *x);
                }
                *x *= self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn envelope_and_wah_change_samples_at_event_offset() {
        let mut fx = LaneExpression::default();
        let mut l = [0.25; 1024];
        let mut r = l;
        let cc = |at, controller, value| {
            MidiEvent::new(
                at,
                MidiMessage::ControlChange {
                    channel: 0,
                    controller,
                    value,
                },
            )
        };
        fx.process(
            &[cc(64, 11, 0), cc(128, 11, 127), cc(580, 74, 127)],
            &mut l,
            &mut r,
            48000.,
        );
        assert!(l[..64].iter().all(|&s| s == 0.25));
        assert!(l[64..128].iter().all(|&s| s == 0.));
        assert!(l[550] > 0.18 && l[1000] < l[550]);
        assert_eq!(l, r);
        assert!(l.iter().all(|s| s.is_finite()));
    }
}
