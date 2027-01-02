//! Score-controlled digital delay, after cabinet and before the track fader.
//! The plan and stereo history are allocated outside the audio callback.
use gp_render::{model::TrackModel, timeline::Timeline};
use gp_sound::ProcessContext;

#[derive(Default)]
pub(crate) struct Delay {
    changes: Vec<(u64, usize)>,
    next: usize,
    period: usize,
    history: Vec<[f32; 2]>,
    cursor: usize,
    filled: usize,
}

impl Delay {
    pub fn plan(track: &TrackModel, timeline: &Timeline, pos: f64, speed: f64, rate: u32) -> Self {
        let mut changes = Vec::new();
        let frames = rate as f64 / speed;
        let mut capacity = 0;
        for bar in &timeline.bars {
            let Some(points) = track.delays.get(&bar.mb) else {
                continue;
            };
            for &(offset, ms) in points {
                let t = bar.start_sec + bar.offset(offset);
                let period = (frames * ms as f64 / 1000.).round() as usize;
                capacity = capacity.max(period);
                changes.push((((t - pos).max(0.) * frames).round() as u64, period));
            }
        }
        changes.sort_by_key(|v| v.0);
        Self {
            changes,
            history: vec![[0.; 2]; capacity],
            ..Default::default()
        }
    }

    pub fn tail(&self) -> u32 {
        self.period as u32 * 4
    }

    pub fn clear_history(&mut self) {
        self.cursor = 0;
        self.filled = 0;
    }

    pub fn reset(&mut self) {
        self.clear_history();
        self.changes.clear();
        self.next = 0;
        self.period = 0;
    }

    pub fn process(&mut self, ctx: &ProcessContext, left: &mut [f32], right: &mut [f32]) {
        if self.changes.is_empty() {
            return;
        }
        let start = (ctx.transport_secs * ctx.sample_rate as f64).round() as u64;
        if self.period == 0
            && self
                .changes
                .get(self.next)
                .is_none_or(|p| p.0 >= start + left.len() as u64)
        {
            return;
        }
        for (i, (l, r)) in left.iter_mut().zip(right).enumerate() {
            while let Some(&(at, period)) = self.changes.get(self.next) {
                if at > start + i as u64 {
                    break;
                }
                self.next += 1;
                self.clear_history();
                self.period = period;
            }
            if self.period == 0 {
                continue;
            }
            let [a, b] = if self.filled < self.period {
                self.filled += 1;
                [0.; 2]
            } else {
                self.history[self.cursor]
            };
            // Conservative feedback and wet gain; GP's normalized RSE values
            // aren't a documented mapping to linear audio gains.
            self.history[self.cursor] = [*l + 0.25 * a, *r + 0.25 * b];
            *l += 0.33 * a;
            *r += 0.33 * b;
            self.cursor = (self.cursor + 1) % self.period;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn echoes_are_audio_not_new_attacks_and_stop_at_sound_change() {
        let mut delay = Delay {
            changes: vec![(0, 489), (1000, 0)],
            history: vec![[0.; 2]; 489],
            ..Default::default()
        };
        let ctx = ProcessContext {
            sample_rate: 1000,
            transport_secs: 0.,
            playing: true,
        };
        let mut l = vec![0.; 1600];
        let mut r = l.clone();
        l[0] = 1.;
        delay.process(&ctx, &mut l, &mut r);
        assert_eq!(l[489], 0.33);
        assert_eq!(l[978], 0.33 * 0.25);
        assert_eq!(l[1467], 0.);
        assert!(r.iter().all(|&v| v == 0.));
    }
    #[test]
    fn marked_arpeggios_ring_across_bars_and_follow_sound_switches() {
        let path = std::path::Path::new("F:/guitar tab/Guitar Pro File/忘れてやらない.gp");
        if !path.exists() {
            return;
        }
        let doc = crate::score::load_document(
            &egui::Context::default(),
            path,
            2,
            0,
            crate::score::StaffView::Tab,
        )
        .unwrap();
        let bar = |mb| doc.timeline.bars.iter().find(|b| b.mb == mb).unwrap();
        let start = bar(67).start_sec;
        let next = bar(68).start_sec;
        let off = bar(74).start_sec + bar(74).offset(2.);
        for i in [1, 2] {
            let notes = &doc.tracks_audio[i].notes;
            assert!(notes
                .iter()
                .any(|n| n.start >= start && n.start < next && n.start + n.dur > next + 0.01));
            assert!(notes
                .iter()
                .filter(|n| n.start >= start && n.start < off - 1e-5)
                .all(|n| n.start + n.dur <= off + 1e-5));
            let mut d = Delay::plan(&doc.score_model.tracks[i], &doc.timeline, next, 1., 48000);
            d.process(
                &ProcessContext {
                    sample_rate: 48000,
                    transport_secs: 0.,
                    playing: true,
                },
                &mut [0.],
                &mut [0.],
            );
            assert_eq!(d.period, 23472);
            assert_eq!(
                d.changes[d.next],
                (((off - next) * 48000.).round() as u64, 0)
            );
        }
    }
}
