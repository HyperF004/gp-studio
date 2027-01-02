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
    style: &gp_layout::StyleSheet,
) {
    // GP8 stores the printed legend (e.g. "Arp.") separately from note sustain.
    let label = match style.get("Global/Font/LetRing/text") {
        Some(gp_layout::StyleValue::Str(text)) if !text.trim().is_empty() => text.trim(),
        _ => "let ring",
    };
    let beats = |mb| model.bar_of(mb, slot).and_then(|b| b.voices.get(voice));
    let mut run: Option<(&BeatMark, &BeatMark)> = None;
    let top = sys.top_mm;
    let mut previous_wave: Option<(f64, Vibrato, f64)> = None;
    for bar in &sys.bars {
        if bar.marks.is_empty() {
            previous_wave = None;
            if let Some((a, b)) = run.take() {
                ring(items, a, b, top, space, false, label);
            }
        }
        for m in &bar.marks {
            let previous = previous_wave.take();
            let Some(beat) = beats(m.mb).and_then(|v| v.get(m.beat)) else {
                continue;
            };
            if rings(beat) {
                run = Some((run.map_or(m, |r| r.0), m));
            } else if let Some((a, b)) = run.take() {
                ring(items, a, b, top, space, false, label);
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
                    if !bends.iter().any(|&(_, prev)| {
                        prev == b || (simple_rise(prev) && simple_rise(b) && prev.dest == b.dest)
                    }) {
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
                let y = top - lane * space;
                // Touch the previous wave at its exact endpoint, including
                // across barlines. Start a fresh run above the first fret.
                let start = match previous {
                    Some((py, kind, end)) if kind == vib && py == y => end,
                    _ if m.centered => m.x_mm + width * 0.5,
                    _ => m.x_mm,
                };
                wave(items, m, y, space, vib, start, m.x_end_mm);
                previous_wave = Some((y, vib, m.x_end_mm));
            }
            // Lower strings need the outer arc when a chord has several bends.
            if m.centered { bends.sort_by_key(|(string, _)| *string); }
            let count = bends.len();
            for (i, (string, b)) in bends.into_iter().enumerate() {
                let w = width / count as f64;
                let center = m.x_mm + (i as f64 + 0.5) * w;
                let ceiling = top
                    - (3.98 - ring_space - if vib != Vibrato::None { 0.72 } else { 0.0 }) * space;
                // TAB fret numbers are centred in the beat slot. Use the
                // bent string, not the outermost note of the chord.
                let tail = if m.centered {
                    beat.notes.iter().find(|n| n.string == string).and_then(|note| {
                        let line = crate::layout::tab_line(string, sys.lines_mm.len());
                        let y = *sys.lines_mm.get(line)?;
                        let x = m.x_mm + width * 0.5 + crate::layout::bend_tail_offset(note, space);
                        Some((x, y, i))
                    })
                } else { None };
                bend(items, m, string, b, center, w, ceiling, top, space, tail);
            }
        }
    }
    if let Some((a, b)) = run {
        let continues = beats(b.mb + 1).and_then(|v| v.first()).is_some_and(rings);
        ring(items, a, b, top, space, continues, label);
    }
}

fn wave(items: &mut Vec<Item>, m: &BeatMark, y: f64, s: f64, kind: Vibrato, start: f64, end: f64) {
    let wide = kind == Vibrato::Wide;
    let amp = if wide { 0.235 } else { 0.135 } * s;
    let w = end - start;
    if w <= 0. { return; }
    let cycles = (w / (s * if wide { 1.02 } else { 0.84 }))
        .round()
        .clamp(1., 256.) as usize;
    let points = (0..=cycles * 12)
        .map(|i| {
            let t = i as f64 / 12.;
            (
                start + w * t / cycles as f64,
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
    label: &str,
) {
    let x = first.x_mm;
    let end = last.x_end_mm;
    if end <= x {
        return;
    }
    let y = top - 3.62 * s;
    let data = tags(first);
    let advance = if label == "let ring" {
        3.18
    } else {
        0.35 + label.chars().map(|c| if c.is_ascii() { 0.49 } else { 0.85 }).sum::<f64>()
    };
    let short = end - x < (advance + 0.42) * s;
    let size = if short { 0.74 } else { 0.85 } * s;
    items.push(Item::Text {
        x: if short { (x + end) * 0.5 } else { x },
        y: y + size * 0.32,
        size_mm: size,
        text: if short && label == "let ring" { "l.r." } else { label }.into(),
        anchor: if short { "middle" } else { "start" },
        class: "let-ring",
        data: data.clone(),
    });
    if short {
        return;
    }
    let start = x + advance * s;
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

// Intermediate pitch samples do not imply a second push.
fn simple_rise(b: BendData) -> bool {
    b.origin == 0. && b.dest > 0. && (0.0..=b.dest).contains(&b.middle)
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
    tail: Option<(f64, f64, usize)>,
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
    let base = top - 0.81 * s;
    let available = base - (ceiling + size + 0.22 * s);
    let simple = simple_rise(b);
    let height = if simple { (b.dest as f64 / 100.).clamp(0.42, 1.) } else { 1. };
    let high = base - available * height;
    // Keep the tip above the staff even when the bend starts on a low string.
    let base = tail.map_or(base, |(_, y, _)| y);
    let y = |v: f32| base - (base - high) * ((v - low) / range) as f64;
    // Keep the label over the tip and inside the beat, even in dense bars.
    let (start, width) = if let Some((x, _, lane)) = tail {
        let end = m.x_end_mm - 0.16 * s;
        let room = (end - x).clamp(0.36 * s, 2.6 * s);
        let span = (room - lane as f64 * 0.92 * s).max(0.36 * s);
        (x, span)
    } else if simple {
        let inset = (size * 0.6).min(width * 0.32);
        let span = (width - inset).min(1.85 * s);
        (cx - (span + inset) * 0.5, span)
    } else {
        (start, width)
    };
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
    if simple {
        stages.truncate(1);
        stages.push((100., b.dest));
    }
    let weight =
        |p: &[(f32, f32)]| (p[1].0 - p[0].0).max(if p[0].1 != p[1].1 { 32. } else { 0. }) as f64;
    let total: f64 = stages.windows(2).map(weight).sum();
    let mut x = start;
    let mut points = vec![(x, y(b.origin))];
    let mut arrow = |x: f64, tip: f64, dir: f64| {
        let wing = (width * 0.14).min(s * 0.21).min(available * height * 0.30);
        let back = tip + dir * wing * 1.55;
        items.push(Item::Polyline {
            points: vec![(x - wing, back), (x, tip), (x + wing, back)],
            width_mm: s * 0.115,
            class: "bend-arrow",
            data: data.clone(),
        });
    };
    if b.origin > 0. && !m.rest {
        points.insert(0, (start, base));
        arrow(start, y(b.origin), 1.);
    }
    for pair in stages.windows(2) {
        let dx = width * weight(pair) / total;
        let (a, z) = (y(pair[0].1), y(pair[1].1));
        let steps = if a == z { 1 } else { 32 };
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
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
        x: if simple { x } else { start + width * 0.5 },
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
            wave(&mut items, &mark(), 5., 2.25, kind, 10., 25.);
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
    fn tab_bend_leaves_the_correct_fret_in_a_chord() {
        use crate::layout::BarGeom;
        use crate::model::{BarModel, MasterBarModel, NoteModel};

        let mut model = ScoreModel::default();
        model.master_bars.push(MasterBarModel { bar_ids: vec![0], ..Default::default() });
        let beat = BeatModel {
            notes: vec![
                NoteModel { string: 5, fret: Some(10), ..Default::default() },
                NoteModel { string: 4, fret: Some(12), bend: Some(BendData {
                    middle: 50., dest: 100., dest_offset: 100., ..Default::default()
                }), ..Default::default() },
            ],
            ..Default::default()
        };
        model.bars.insert(0, BarModel { voices: vec![vec![beat]], ..Default::default() });
        let sys = SystemGeom {
            index: 0, page: 0, top_mm: 10., barlines_mm: vec![10., 25.], notes: vec![],
            lines_mm: (0..6).map(|i| 10. + i as f64 * 2.5).collect(),
            bars: vec![BarGeom {
                mb: 0, x_mm: 10., width_mm: 15., content_mm: 15., header_mm: 0.,
                beats: vec![10.], marks: vec![mark()],
            }],
        };
        let mut items = vec![];
        draw_system(&mut items, &sys, &model, 0, 0, 2.5, &Default::default());
        let path = items.iter().find_map(|item| match item {
            Item::Polyline { class: "bend", points, .. } => Some(points),
            _ => None,
        }).unwrap();
        assert_eq!(path[0].1, sys.lines_mm[1]);
        assert!((19.3..20.1).contains(&path[0].0));
        let tip = path.last().unwrap();
        assert!(tip.1 < sys.top_mm && tip.0 < mark().x_end_mm);
    }

    #[test]
    fn simple_bends_use_one_tip_and_scale_only_the_rise() {
        let draw = |dest: f32, middle: f32, label: &str| {
            let mut items = vec![];
            let b = BendData {
                middle, dest, middle_offset1: 45., middle_offset2: 60.,
                dest_offset: 100., ..Default::default()
            };
            bend(&mut items, &mark(), 1, b, 17.5, 15., 1., 9.6, 2.25, None);
            let [Item::Polyline { class: "bend-arrow", points: head, .. },
                 Item::Polyline { class: "bend", points, .. },
                 Item::Text { text, x, .. }] = items.as_slice() else { panic!("expected one arrow") };
            assert_eq!(text, label);
            assert_eq!(head[1], *points.last().unwrap());
            assert_eq!(*x, head[1].0);
            assert!(points.windows(2).all(|p| p[0].0 < p[1].0 && p[0].1 > p[1].1));
            points.clone()
        };
        let full = draw(100., 50., "1");
        assert_eq!(full, draw(100., 100., "1"));
        let half = draw(50., 50., "½");
        for (a, b) in full.iter().zip(&half) {
            assert_eq!(a.0, b.0);
            assert!((full[0].1 - a.1 - 2. * (half[0].1 - b.1)).abs() < 1e-8);
        }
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
        bend(&mut items, &mark(), 1, b, 17.5, 15., 1., 9.6, 2.25, None);
        let arrows = items
            .iter()
            .filter_map(|i| match i {
                Item::Polyline { class: "bend-arrow", points, .. } =>
                    Some(points[1].1 - points[0].1),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(arrows.len(), 2);
        assert!(arrows[0] < 0. && arrows[1] > 0.);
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
    fn custom_ring_label_survives_short_beats() {
        for (label, expected) in [("Arp.", "Arp."), ("let ring", "l.r.")] {
            let mut items = Vec::new();
            ring(&mut items, &mark(), &mark(), 20., 6., false, label);
            assert!(matches!(&items[0], Item::Text { text, .. } if text == expected));
        }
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
