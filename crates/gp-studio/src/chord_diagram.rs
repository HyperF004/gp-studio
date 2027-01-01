//! Shared six-string chord diagrams. Finger suggestions are display-only.
use egui::{vec2, Align2, Color32, FontId, Painter, Pos2, Stroke};
use gp_render::chords::Shape;

pub const STANDARD: [i32; 6] = [40, 45, 50, 55, 59, 64];

#[derive(Debug, PartialEq)]
struct Barre {
    from: usize,
    to: usize,
    fret: i32,
    finger: u8,
}

#[derive(Debug)]
pub struct Diagram {
    name: String,
    shape: Shape,
    pitches: [i32; 6],
    bars: Vec<Barre>,
    base: i32,
}

impl Diagram {
    pub fn new(
        name: &str,
        mut shape: Shape,
        tuning: [i32; 6],
        marked: Option<i32>,
    ) -> Option<Self> {
        let frets = shape.frets;
        if frets.iter().any(|f| !(-1..=36).contains(f)) {
            return None;
        }
        let low = frets.iter().copied().filter(|&f| f > 0).min().unwrap_or(1);
        let high = *frets.iter().max()?;
        if high < 0 || high - low > 4 {
            return None;
        }
        let base = if high > 5 { low } else { 1 };
        let mut bars = vec![];
        let fingers = &mut shape.fingers;
        let mut used = [false; 6];
        for i in 0..6 {
            if frets[i] <= 0 || fingers[i] > 5 {
                fingers[i] = 0;
            }
            used[fingers[i] as usize] = true;
        }
        let mut contacts = frets.iter().filter(|&&v| v > 0).count();
        for fret in low..=high {
            let mut start = 0;
            while start < 6 {
                if frets[start] != fret {
                    start += 1;
                    continue;
                }
                let end = (start + 1..6).find(|&i| frets[i] < fret).unwrap_or(6);
                let same: Vec<_> = (start..end).filter(|&i| frets[i] == fret).collect();
                let last = *same.last()?;
                let first = fingers[start];
                let explicit = first != 0 && first == fingers[last];
                let marked_here = marked == Some(fret);
                // Two adjacent equal frets alone are not evidence of a barre.
                // Bridge higher notes, but never a rest, open string or lower fret.
                let likely = fret == low
                    && last - start >= 2
                    && !frets.contains(&0)
                    && (same.len() >= 3 || last - start >= 3 || contacts > 4);
                // Movable four-string F shape: the two treble strings
                // share the index, with the two bass-side fingers above it.
                let mini = start == 4
                    && last == 5
                    && fret == low
                    && frets[2] == low + 2
                    && frets[3] == low + 1;
                let secondary = (contacts > 4 || !bars.is_empty()) && same.len() >= 3;
                let finger = if explicit {
                    first
                } else if fret == low {
                    1
                } else {
                    3
                };
                if last > start
                    && (explicit || marked_here || likely || mini || secondary)
                    && (explicit
                        || !used[finger as usize]
                        || same.iter().any(|&i| fingers[i] == finger))
                    && same
                        .iter()
                        .all(|&i| fingers[i] == 0 || fingers[i] == finger)
                    && !(start..=last).any(|i| frets[i] > fret && fingers[i] == finger)
                {
                    for &i in &same {
                        fingers[i] = finger;
                    }
                    used[finger as usize] = true;
                    contacts -= same.len() - 1;
                    bars.push(Barre {
                        from: start,
                        to: last,
                        fret,
                        finger,
                    });
                }
                start = end;
            }
        }
        let mut order = [0, 1, 2, 3, 4, 5];
        order.sort_by_key(|&i| frets[i]);
        for i in order {
            if frets[i] <= 0 || fingers[i] != 0 {
                continue;
            }
            if let Some(id) = (1..=4).find(|&id| !used[id]) {
                fingers[i] = id as u8;
                used[id] = true;
            }
        }
        let pitches = std::array::from_fn(|i| tuning[i].saturating_add(frets[i]).rem_euclid(12));
        Some(Self {
            name: name.into(),
            shape,
            base,
            bars,
            pitches,
        })
    }

    pub fn paint(&self, p: &Painter, center: Pos2, unit: f32) {
        let ink = Color32::from_rgb(21, 23, 26);
        let at = |x, y| center + vec2(x, y) * unit;
        let label = |x, y, text: &str, size, color| {
            p.text(
                at(x, y),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(size * unit),
                color,
            );
        };
        let grid = Stroke::new((0.055 * unit).max(0.55), ink);
        label(
            0.,
            0.62,
            &self.name,
            (9. / self.name.chars().count().max(1) as f32).min(1.15),
            Color32::from_rgb(20, 93, 156),
        );
        label(-3.22, 2.78, &self.base.to_string(), 0.78, ink);
        for i in 0..=5 {
            let x = i as f32 - 2.5;
            let y = 2.25 + i as f32 * 1.05;
            p.line_segment([at(x, 2.25), at(x, 7.5)], grid);
            p.line_segment(
                [at(-2.5, y), at(2.5, y)],
                if i == 0 && self.base == 1 {
                    Stroke::new(unit * 0.16, ink)
                } else {
                    grid
                },
            );
        }
        let row = |f: i32| 2.775 + (f - self.base) as f32 * 1.05;
        for bar in &self.bars {
            let y = row(bar.fret);
            p.line_segment(
                [at(bar.from as f32 - 2.5, y), at(bar.to as f32 - 2.5, y)],
                Stroke::new(0.82 * unit, ink),
            );
        }
        let names = if self.name.contains('b') || self.name.contains('♭') {
            [
                "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
            ]
        } else {
            [
                "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
            ]
        };
        for (i, &f) in self.shape.frets.iter().enumerate() {
            let x = i as f32 - 2.5;
            if f <= 0 {
                label(x, 1.68, if f == 0 { "○" } else { "×" }, 0.85, ink);
            } else {
                let y = row(f);
                p.circle_filled(at(x, y), unit * 0.42, ink);
                let finger = self.shape.fingers[i] as usize;
                label(
                    x,
                    y,
                    ["", "1", "2", "3", "4", "T"][finger],
                    0.76,
                    Color32::WHITE,
                );
            }
            if f >= 0 {
                let n = names[self.pitches[i] as usize];
                label(x, 8.12, n, if n.len() > 1 { 0.67 } else { 0.81 }, ink);
            }
        }
    }
}

pub struct Placement {
    x: f32,
    diagram: Diagram,
}

pub fn collect(
    page: &mut gp_render::Page,
    model: &gp_render::model::ScoreModel,
    track: usize,
    slot: usize,
    voice: usize,
) -> Vec<Placement> {
    let mut out = vec![];
    let Some(tr) = model.tracks.get(track) else {
        return out;
    };
    let Ok(tuning): Result<[i32; 6], _> = tr.tuning.as_slice().try_into() else {
        return out;
    };
    let tuning = tuning.map(|p| p.saturating_add(tr.capo));
    page.items.retain(|item| {
        let gp_render::Item::Text {
            class: "chord-name",
            x,
            text,
            data,
            ..
        } = item
        else {
            return true;
        };
        let index = |key: &str| {
            data.iter()
                .find(|(k, _)| *k == key)?
                .1
                .parse::<usize>()
                .ok()
        };
        let Some(beat) = index("mb")
            .and_then(|mb| model.bar_of(mb, slot))
            .and_then(|b| b.voices.get(voice))
            .and_then(|v| v.get(index("beat")?))
        else {
            return true;
        };
        let stored = beat
            .chord_id
            .as_ref()
            .and_then(|id| tr.diagrams.get(&slot)?.get(id))
            .copied();
        let mut shape = stored.unwrap_or(Shape {
            frets: [-1; 6],
            fingers: [0; 6],
        });
        for note in &beat.notes {
            let i = note.string as usize;
            if i >= 6 || note.dead {
                continue;
            }
            if stored.is_none() {
                shape.frets[i] = note.fret.unwrap_or(-1);
            }
            if shape.fingers[i] == 0 && note.fret == Some(shape.frets[i]) {
                shape.fingers[i] = gp_render::chords::finger_id(&note.left_finger);
            }
        }
        if shape.frets.iter().filter(|&&f| f >= 0).count() < 2 {
            return true;
        }
        let marked = beat.annotations.iter().find_map(|s| {
            s.strip_prefix("1/2 B")
                .or_else(|| s.strip_prefix('B'))?
                .parse()
                .ok()
        });
        let Some(diagram) = Diagram::new(text, shape, tuning, marked) else {
            return true;
        };
        out.push(Placement {
            x: *x as f32,
            diagram,
        });
        false
    });
    out
}

pub fn paint_row(p: &Painter, diagrams: &[Placement], origin: Pos2, width: f32, scale: f32) {
    if diagrams.is_empty() {
        return;
    }
    let unit = (scale * 2.05).min(width / (diagrams.len() as f32 * 7.6));
    let gap = 7.6 * unit;
    let mut left = gap * 0.5;
    for (idx, placement) in diagrams.iter().enumerate() {
        let right = width - (diagrams.len() - idx) as f32 * gap + gap * 0.5;
        let x = (placement.x * scale).min(right).max(left);
        placement.diagram.paint(p, origin + vec2(x, scale), unit);
        left = x + gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn shape(frets: [i32; 6]) -> Diagram {
        Diagram::new(
            "F",
            Shape {
                frets,
                fingers: [0; 6],
            },
            STANDARD,
            None,
        )
        .unwrap()
    }
    #[test]
    fn full_partial_and_open() {
        let f = shape([1, 3, 3, 2, 1, 1]);
        assert_eq!(f.shape.fingers, [1, 3, 4, 2, 1, 1]);
        assert_eq!(
            f.bars,
            [Barre {
                from: 0,
                to: 5,
                fret: 1,
                finger: 1
            }]
        );
        assert_eq!(f.pitches, [5, 0, 5, 9, 0, 5]);
        assert_eq!(shape([-1, 2, 4, 4, 3, 2]).bars[0].from, 1);
        assert!(shape([0, 2, 2, 0, 0, 0]).bars.is_empty());
        assert!(shape([-1, 0, 2, 2, 2, 0]).bars.is_empty());
        assert!(shape([2, 3, 0, 2, 2, -1]).bars.is_empty());
        assert!(shape([2, 3, 1, 2, 2, -1]).bars.is_empty());
        assert!(shape([2, 3, -1, 2, 2, -1]).bars.is_empty());
    }
    #[test]
    fn movable_shapes_and_mini_barres() {
        let high = shape([8, 10, 10, 9, 8, 8]);
        assert_eq!(high.base, 8);
        assert_eq!(high.bars[0].fret, 8);
        assert_eq!(shape([-1, -1, 3, 2, 1, 1]).bars[0].from, 4);
        assert_eq!(shape([-1, 2, 4, 4, 4, 2]).bars.len(), 2);
    }
    #[test]
    fn written_fingers_override_guess() {
        let d = Diagram::new(
            "F",
            Shape {
                frets: [1, 3, 3, 2, 1, 1],
                fingers: [5, 3, 4, 2, 1, 1],
            },
            STANDARD,
            None,
        )
        .unwrap();
        assert!(!d.bars.iter().any(|b| b.from == 0));
        let d = Diagram::new(
            "F",
            Shape {
                frets: [-1, -1, 3, 2, 1, 1],
                fingers: [0; 6],
            },
            STANDARD,
            Some(1),
        )
        .unwrap();
        assert_eq!(d.bars[0].from, 4);
    }
}
