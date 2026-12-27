//! Guitar expressions use final beat positions so row breaks and zoom are
//! resolved before we decide where a continuous marking starts and ends.
use crate::layout::{BeatMark, Item, SystemGeom};
use crate::model::{BeatModel, BendData, ScoreModel, Vibrato};

fn tags(m: &BeatMark) -> Vec<(&'static str, String)> {
    vec![("mb", m.mb.to_string()), ("beat", m.beat.to_string())]
}

fn rings(b: &BeatModel) -> bool {
    !b.rest && b.notes.iter().any(|n| n.let_ring)
}

pub(crate) fn draw_system(
    items: &mut Vec<Item>,
    sys: &SystemGeom,
    model: &ScoreModel,
    slot: usize,
    voice: usize,
    space: f64,
) {
    let beats = |mb| model.bar_of(mb, slot).and_then(|b| b.voices.get(voice));
    let mut run: Option<(&BeatMark, &BeatMark)> = None;
    let top = sys.top_mm;
    for bar in &sys.bars {
        if bar.marks.is_empty() {
            if let Some((a, b)) = run.take() {
                ring(items, a, b, top, space, false);
            }
        }
        for m in &bar.marks {
            let Some(beat) = beats(m.mb).and_then(|v| v.get(m.beat)) else {
                continue;
            };
            if rings(beat) {
                run = Some((run.map_or(m, |r| r.0), m));
            } else if let Some((a, b)) = run.take() {
                ring(items, a, b, top, space, false);
            }
            if m.rest
                || m.x_end_mm <= m.x_mm
                || (beat.slashed && !beat.notes.iter().any(|n| n.tie_destination))
            {
                continue;
            }
            let mut vib = Vibrato::None;
            let mut bends = Vec::new();
            for n in &beat.notes {
                if n.vibrato == Vibrato::Wide || vib == Vibrato::None {
                    vib = n.vibrato;
                }
                if let Some(b) = n.bend {
                    if !bends.iter().any(|&(_, prev)| prev == b) {
                        bends.push((n.string, b));
                    }
                }
            }
            let ring_space = if run.is_some() { 0.86 } else { 0.0 };
            let busy = beat.notes.iter().any(|n| {
                n.palm_muted
                    || n.hopo_origin
                    || n.hopo_destination
                    || n.tapped
                    || n.harmonic.is_some()
                    || !n.accent.is_empty()
            });
            let width = m.x_end_mm - m.x_mm;
            if vib != Vibrato::None {
                let lane = if !bends.is_empty() {
                    3.77 - ring_space
                } else if busy {
                    2.97
                } else {
                    1.69
                };
                wave(items, m, top - lane * space, space, vib);
            }
            let count = bends.len();
            for (i, (string, b)) in bends.into_iter().enumerate() {
                let w = width / count as f64;
                let center = m.x_mm + (i as f64 + 0.5) * w;
                let ceiling = top
                    - (3.98 - ring_space - if vib != Vibrato::None { 0.72 } else { 0.0 }) * space;
                bend(items, m, string, b, center, w, ceiling, top, space);
            }
        }
    }
    if let Some((a, b)) = run {
        let continues = beats(b.mb + 1).and_then(|v| v.first()).is_some_and(rings);
        ring(items, a, b, top, space, continues);
    }
}

fn wave(items: &mut Vec<Item>, m: &BeatMark, y: f64, s: f64, kind: Vibrato) {
    let wide = kind == Vibrato::Wide;
    let amp = if wide { 0.235 } else { 0.135 } * s;
    let w = ((m.x_end_mm - m.x_mm) * 0.88).min(6.5 * s);
    let center = if m.centered {
        (m.x_mm + m.x_end_mm) * 0.5
    } else {
        m.x_mm + w * 0.42
    };
    let cycles = (w / (s * if wide { 1.02 } else { 0.84 }))
        .round()
        .clamp(2., 9.) as usize;
    let points = (0..=cycles * 12)
        .map(|i| {
            let t = i as f64 / 12.;
            (
                center + w * (t / cycles as f64 - 0.5),
                y - amp * (t * std::f64::consts::TAU).sin(),
            )
        })
        .collect();
    let mut data = tags(m);
    data.push(("kind", if wide { "wide" } else { "slight" }.into()));
    items.push(Item::Polyline {
        points,
        width_mm: s * if wide { 0.145 } else { 0.118 },
        class: "vibrato",
        data,
    });
}

fn ring(
    items: &mut Vec<Item>,
    first: &BeatMark,
    last: &BeatMark,
    top: f64,
    s: f64,
    continues: bool,
) {
    let x = first.x_mm;
    let end = last.x_end_mm;
    if end <= x {
        return;
    }
    let y = top - 3.62 * s;
    let data = tags(first);
    let short = end - x < 3.6 * s;
    let size = if short { 0.74 } else { 0.85 } * s;
    items.push(Item::Text {
        x: if short { (x + end) * 0.5 } else { x },
        y: y + size * 0.32,
        size_mm: size,
        text: if short { "l.r." } else { "let ring" }.into(),
        anchor: if short { "middle" } else { "start" },
        class: "let-ring",
        data: data.clone(),
    });
    if short {
        return;
    }
    let start = x + 3.18 * s;
    items.push(Item::DashedLine {
        x1: start,
        y1: y,
        x2: end,
        y2: y,
        width_mm: 0.085 * s,
        class: "let-ring-line",
        data: data.clone(),
    });
    if !continues {
        items.push(Item::Line {
            x1: end,
            y1: y - 0.23 * s,
            x2: end,
            y2: y + 0.23 * s,
            width_mm: 0.10 * s,
            class: "let-ring-tick",
            data,
        });
    }
}

fn interval(value: f32) -> String {
    let quarters = (value.abs() / 25.).round() as usize;
    if quarters == 4 {
        return "full".into();
    }
    if quarters == 0 || (value.abs() - quarters as f32 * 25.).abs() > 1.0 {
        return format!("{:.2}", value.abs() / 100.);
    }
    let whole = if quarters >= 4 {
        (quarters / 4).to_string()
    } else {
        String::new()
    };
    format!("{}{}", whole, ["", "¼", "½", "¾"][quarters % 4])
}

// Map the four control points to a compact pitch diagram. Keep short
// releases legible even when their time offsets are almost identical.
#[allow(clippy::too_many_arguments)]
fn bend(
    items: &mut Vec<Item>,
    m: &BeatMark,
    string: i32,
    b: BendData,
    cx: f64,
    w: f64,
    ceiling: f64,
    top: f64,
    s: f64,
) {
    let peak = b.origin.max(b.middle).max(b.dest);
    let low = b.origin.min(b.middle).min(b.dest).min(0.);
    let range = peak - low;
    if range <= 0.0 {
        return;
    }
    let mut data = tags(m);
    data.extend([
        ("string", string.to_string()),
        (
            "kind",
            if b.dest < peak {
                "bend-release"
            } else {
                "bend"
            }
            .into(),
        ),
        ("peak", format!("{peak:.1}")),
    ]);
    let width = (w * 0.84).min(3.6 * s);
    let start = cx - width * 0.5;
    let size = (w * 0.49).min(0.89 * s);
    let high = ceiling + size + 0.22 * s;
    let base = top - 0.81 * s;
    let y = |v: f32| base - (base - high) * ((v - low) / range) as f64;
    let mut stages = vec![(0., b.origin)];
    let mut prev = b.origin_offset.clamp(0., 100.);
    if prev > 0. {
        stages.push((prev, b.origin));
    }
    for (offset, value) in [
        (b.middle_offset1, b.middle),
        (b.middle_offset2, b.middle),
        (b.dest_offset, b.dest),
    ] {
        let time = offset.clamp(prev, 100.);
        if time > prev || stages.last().unwrap().1 != value {
            stages.push((time, value));
        }
        prev = time;
    }
    if prev < 100. {
        stages.push((100., b.dest));
    }
    let weight =
        |p: &[(f32, f32)]| (p[1].0 - p[0].0).max(if p[0].1 != p[1].1 { 32. } else { 0. }) as f64;
    let total: f64 = stages.windows(2).map(weight).sum();
    let mut x = start;
    let mut points = vec![(x, y(b.origin))];
    let mut arrow = |x: f64, tip: f64, dir: f64| {
        let wing = (width * 0.12).min(s * 0.21);
        for side in [-1., 1.] {
            items.push(Item::Line {
                x1: x + side * wing,
                y1: tip + dir * wing * 1.55,
                x2: x,
                y2: tip,
                width_mm: s * 0.115,
                class: "bend-arrow",
                data: data.clone(),
            });
        }
    };
    if b.origin > 0. && !m.rest {
        points.insert(0, (start, base));
        arrow(start, y(b.origin), 1.);
    }
    for pair in stages.windows(2) {
        let dx = width * weight(pair) / total;
        let (a, z) = (y(pair[0].1), y(pair[1].1));
        for i in 1..=12 {
            let t = i as f64 / 12.;
            points.push((x + dx * t * (2. - t), a + (z - a) * t * t));
        }
        x += dx;
        if (z - a).abs() > 0.01 * s {
            arrow(x, z, (a - z).signum());
        }
    }
    items.push(Item::Polyline {
        points,
        width_mm: s * 0.11,
        class: "bend",
        data: data.clone(),
    });
    items.push(Item::Text {
        x: cx,
        y: high - 0.24 * s,
        size_mm: size,
        text: interval(if peak > 0. { peak } else { low }),
        anchor: "middle",
        class: "bend-label",
        data,
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use gp_layout::Rat;

    fn mark() -> BeatMark {
        BeatMark {
            mb: 0,
            beat: 0,
            x_mm: 10.,
            x_end_mm: 25.,
            centered: true,
            onset: Rat::ZERO,
            duration: Rat::new(1, 1),
            rest: false,
        }
    }

    #[test]
    fn wave_height_distinguishes_vibrato_without_drifting_past_slot() {
        let extent = |kind| {
            let mut items = vec![];
            wave(&mut items, &mark(), 5., 2.25, kind);
            let Item::Polyline { points, .. } = &items[0] else {
                panic!()
            };
            assert!(points.iter().all(|(x, _)| (10.0..=25.0).contains(x)));
            assert!((points.last().unwrap().1 - 5.).abs() < 1e-8);
            points.iter().map(|p| (p.1 - 5.).abs()).fold(0., f64::max)
        };
        assert!(extent(Vibrato::Wide) > extent(Vibrato::Slight) * 1.5);
    }

    #[test]
    fn late_release_keeps_both_arrows_and_returns_to_origin() {
        let mut items = vec![];
        let b = BendData {
            middle: 100.,
            middle_offset1: 58.,
            middle_offset2: 98.,
            dest_offset: 99.,
            ..Default::default()
        };
        bend(&mut items, &mark(), 1, b, 17.5, 15., 1., 9.6, 2.25);
        let arrows = items
            .iter()
            .filter_map(|i| match i {
                Item::Line {
                    class: "bend-arrow",
                    y1,
                    y2,
                    ..
                } => Some(y2 - y1),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(arrows.len(), 4);
        assert!(arrows[0] < 0. && arrows[2] > 0.);
        let path = items
            .iter()
            .find_map(|i| match i {
                Item::Polyline {
                    class: "bend",
                    points,
                    ..
                } => Some(points),
                _ => None,
            })
            .unwrap();
        assert!((path[0].1 - path.last().unwrap().1).abs() < 1e-8);
        assert_eq!(interval(50.), "½");
        assert_eq!(interval(150.), "1½");
        assert_eq!(interval(200.), "2");
    }

    #[test]
    fn let_ring_joins_measures_and_closes_only_at_the_actual_end() {
        use crate::layout::{render_page, RenderOptions, StaffChoice};
        let path = std::path::Path::new("F:/guitar tab/Hana to Mizuame,Saishuu Densha.gp");
        if !path.exists() {
            return;
        }
        let (score, model) = crate::model::load(path).unwrap();
        let render = |start, len| {
            let opts = RenderOptions {
                track: 2, // Guitar2 occupies slot 3 after the two piano staves.
                staff: StaffChoice::Tab,
                only_system: Some(0),
                system_slices: Some(vec![(start, len)]),
                first_system_top_mm: 9.6,
                rhythm_justify: true,
                ..Default::default()
            };
            render_page(&score, &model, &gp_layout::PageStyle::a4_10mm(), &opts).unwrap()
        };
        for (start, close) in [(54, false), (56, true)] {
            let page = render(start, 3);
            let count = |class: &str| {
                page.items
                    .iter()
                    .filter(|i| match i {
                        Item::Text { class: c, .. }
                        | Item::DashedLine { class: c, .. }
                        | Item::Line { class: c, .. } => *c == class,
                        _ => false,
                    })
                    .count()
            };
            assert_eq!(count("let-ring"), 1);
            assert_eq!(count("let-ring-line"), 1);
            assert_eq!(count("let-ring-tick"), usize::from(close));
        }
    }
}
