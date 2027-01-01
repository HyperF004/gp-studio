use super::*;
use gp_render::timeline::BarClock;

const NEEDLE: Color32 = Color32::from_rgb(255, 86, 91);
const SILVER: Color32 = Color32::from_gray(213);

pub(super) fn play_button(ui: &mut egui::Ui, playing: bool) -> Response {
    let (r, response) = ui.allocate_exact_size(Vec2::new(66., 49.), Sense::click());
    let down = playing || response.is_pointer_button_down_on();
    let p = ui.painter();
    p.rect_filled(r, 7., Color32::from_gray(12));
    let top = r.top() + if down { 6. } else { 3. };
    let cap = Rect::from_min_size(Pos2::new(r.left() + 2., top), Vec2::new(62., 40.));
    p.rect_filled(
        r.shrink(2.),
        5.,
        Color32::from_gray(if down { 65 } else { 100 }),
    );
    let light = if response.hovered() { 222 } else { 202 };
    p.rect_filled(cap, 4., Color32::from_gray(light));
    // Shaded key face with a narrow, rounded bevel.
    let mut mesh = egui::Mesh::default();
    for v in [
        cap.left_top(),
        cap.right_top(),
        cap.left_bottom(),
        cap.right_bottom(),
    ] {
        let upper = v.y == top;
        mesh.colored_vertex(
            Pos2::new(
                v.x.clamp(cap.left() + 1., cap.right() - 1.),
                v.y.clamp(top + 1., cap.bottom() - 1.),
            ),
            Color32::from_gray(if upper { light } else { light - 48 }),
        );
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    p.add(mesh);
    p.rect_filled(
        Rect::from_center_size(Pos2::new(r.center().x, top + 5.5), Vec2::new(28., 3.)),
        1.,
        if playing {
            Color32::from_rgb(154, 37, 48)
        } else {
            Color32::from_gray(56)
        },
    );
    paint_icon(
        p,
        cap.center() + Vec2::new(0., 2.),
        24.,
        if playing { Icon::Pause } else { Icon::Play },
        Color32::from_gray(25),
        2.,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn position(bars: &[BarClock], sec: f64) -> Option<(usize, usize)> {
    let i = bars
        .partition_point(|bar| bar.start_sec <= sec)
        .checked_sub(1)?;
    let bar = &bars[i];
    let beats = bar.beats.max(1);
    let beat=(1..beats).take_while(|i|bar.offset(*i as f64*bar.quarters/beats as f64)<=sec-bar.start_sec+1e-9).count();
    Some((bar.mb+1,1+beat))
}

pub(super) fn timeline_bar(
    ui: &mut egui::Ui,
    pos: f64,
    timeline: &Timeline,
    width: f32,
) -> Option<f64> {
    let total = timeline.total_sec;
    let (id, r) = ui.allocate_space(Vec2::new(width, 54.));
    let resp = ui.interact(
        Rect::from_min_max(r.min + Vec2::new(96., 0.), r.max),
        id,
        Sense::click_and_drag(),
    );
    let left = r.left() + 103.;
    let span = r.right() - left - 7.;
    let hot = resp.hovered() || resp.dragged();
    let mut seek = None;
    if total > 0. && (resp.clicked() || resp.dragged() || resp.is_pointer_button_down_on()) {
        if let Some(pointer) = resp.interact_pointer_pos() {
            let t = ((pointer.x - left) / span).clamp(0., 1.) as f64 * total;
            if (t - pos).abs() > 0.002 {
                seek = Some(t);
            }
        }
    }
    let shown = seek.unwrap_or(pos);
    let p = ui.painter();
    let clock = position(&timeline.bars, shown)
        .map(|(m, b)| format!("{m:03}.{b:02}"))
        .unwrap_or_else(|| "---.--".into());
    p.text(
        r.left_top() + Vec2::new(5., 1.),
        Align2::LEFT_TOP,
        clock,
        FontId::monospace(21.),
        Color32::from_gray(245),
    );
    p.text(
        r.left_bottom() + Vec2::new(5., -3.),
        Align2::LEFT_BOTTOM,
        crate::fmt_time(shown),
        FontId::monospace(13.),
        TRANSPORT_FG,
    );
    let x_at = |t: f64| left + span * (t / total.max(f64::EPSILON)).clamp(0., 1.) as f32;
    let x = x_at(shown);
    let y = r.bottom() - 10.;
    let mut prev_tick = left - 10.;
    let mut prev_label = left - 50.;
    for bar in &timeline.bars {
        let bx = x_at(bar.start_sec);
        if bx - prev_tick < 6. {
            continue;
        }
        prev_tick = bx;
        let label = bx - prev_label >= 48. && bx + 16. <= r.right();
        if label {
            prev_label = bx;
            p.text(
                Pos2::new(bx, r.top() + 1.),
                Align2::CENTER_TOP,
                (bar.mb + 1).to_string(),
                FontId::monospace(11.),
                Color32::from_gray(187),
            );
        }
        p.vline(
            bx,
            y - if label { 20. } else { 12. }..=y - 4.,
            Stroke::new(
                1.,
                if bx <= x {
                    SILVER
                } else {
                    Color32::from_gray(120)
                },
            ),
        );
    }
    p.rect_filled(
        Rect::from_min_size(Pos2::new(left, y), Vec2::new(span, 4.)),
        2.,
        TRANSPORT_RAIL,
    );
    p.rect_filled(
        Rect::from_min_size(Pos2::new(left, y), Vec2::new(x - left, 4.)),
        2.,
        SILVER,
    );
    p.vline(x, r.top() + 4. ..=r.bottom(), Stroke::new(2., NEEDLE));
    p.rect_filled(
        Rect::from_center_size(
            Pos2::new(x, r.top() + 4.),
            Vec2::new(if hot { 11. } else { 8. }, 5.),
        ),
        1.,
        NEEDLE,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    seek
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruler_follows_repeats_meter_changes_and_song_end() {
        let bar = |mb, pass, instance, start_sec, seconds, beats| BarClock {
            swing:false, holds:vec![],
            mb,
            pass,
            instance,
            start_sec,
            seconds,
            beats,
            quarters: beats as f64,
            unit: 1.,
            time: None,
            bpm: beats as f64 * 60. / seconds,
        };
        let bars = [
            bar(0, 1, 0, 0., 2., 4),
            bar(1, 1, 1, 2., 3., 3),
            bar(0, 2, 2, 5., 2., 4),
        ];
        assert_eq!(position(&[], 0.), None);
        assert_eq!(position(&bars, 1.5), Some((1, 4)));
        assert_eq!(position(&bars, 2.), Some((2, 1)));
        assert_eq!(position(&bars, 4.5), Some((2, 3)));
        assert_eq!(position(&bars, 5.), Some((1, 1)));
        assert_eq!(position(&bars, 7.), Some((1, 4)));
    }
}
