//! SVG serialisation.
//!
//! Convention (chosen to match the frozen GP8 oracle byte-for-byte in units):
//! width="210mm" height="297mm" and viewBox="0 0 793.7008 1122.5197", i.e. the
//! user unit is the CSS pixel at 96 dpi and 1 mm = 96/25.4 = 3.779527559 px.
//! out/export/SVG/in#1.svg uses exactly that (width=793.701 height=1122.52), so
//! the two documents can be compared without a scale factor.
//!
//! Every geometric element carries data-attributes so the residual checker
//! (analysis/tools/render_check.py) can read the model's intent without
//! re-deriving it from the drawing.

use crate::glyphs::{self, GlyphShape};
use crate::layout::{Item, Page, PX_PER_MM};

/// Serialise a laid-out page.
pub fn to_svg(page: &Page) -> String {
    let mut s = String::with_capacity(64 * 1024);
    let w_px = page.width_mm * PX_PER_MM;
    let h_px = page.height_mm * PX_PER_MM;
    s.push_str(&format!(
        // Keep the physical size exact. Rounding width/height to whole mm
        // made the viewBox aspect differ from the viewport, so SVG's default
        // xMidYMid letterboxed and shrank the drawing inside our pixmap. That
        // both compressed note spacing and shifted the engraving relative to
        // overlays (the playhead) that use the true page millimetres.
        "<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\" width=\"{:.6}mm\" height=\"{:.6}mm\" viewBox=\"0 0 {:.6} {:.6}\" preserveAspectRatio=\"none\">\n",
        page.width_mm, page.height_mm, w_px, h_px
    ));
    s.push_str(&format!(
        "  <rect class=\"page\" x=\"0\" y=\"0\" width=\"{:.4}\" height=\"{:.4}\" fill=\"#fff\"/>\n",
        w_px, h_px
    ));
    s.push_str("  <g fill=\"#000\" stroke=\"none\">\n");
    for item in &page.items {
        emit(&mut s, item);
    }
    s.push_str("  </g>\n</svg>\n");
    s
}

fn data_attr(data: &[(&'static str, String)]) -> String {
    let mut out = String::new();
    for (k, v) in data {
        out.push_str(&format!(" data-{}=\"{}\"", k, escape(v)));
    }
    out
}

fn escape(v: &str) -> String {
    v.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn emit(s: &mut String, item: &Item) {
    match item {
        Item::Line {
            x1,
            y1,
            x2,
            y2,
            width_mm,
            class,
            data,
        } => {
            let cap = if *class == "stem" { " stroke-linecap=\"round\"" } else { "" };
            s.push_str(&format!(
                "    <line class=\"{}\" x1=\"{:.4}\" y1=\"{:.4}\" x2=\"{:.4}\" y2=\"{:.4}\" stroke=\"#000\" stroke-width=\"{:.4}\"{}{}/>\n",
                class,
                x1 * PX_PER_MM,
                y1 * PX_PER_MM,
                x2 * PX_PER_MM,
                y2 * PX_PER_MM,
                width_mm * PX_PER_MM,
                cap,
                data_attr(data)
            ));
        }
        Item::Rect {
            x,
            y,
            w,
            h,
            class,
            data,
        } => {
            // Beam end caps get a small radius so the rhythm block reads as a
            // rounded engraving rather than a hard pixel rectangle.
            let round = if *class == "beam-end" {
                format!(" rx=\"{:.4}\" ry=\"{:.4}\"", 0.10 * PX_PER_MM, 0.10 * PX_PER_MM)
            } else {
                String::new()
            };
            s.push_str(&format!(
                "    <rect class=\"{}\" x=\"{:.4}\" y=\"{:.4}\" width=\"{:.4}\" height=\"{:.4}\"{}{}/>\n",
                class,
                x * PX_PER_MM,
                y * PX_PER_MM,
                w * PX_PER_MM,
                h * PX_PER_MM,
                round,
                data_attr(data)
            ));
        }
        Item::Ellipse {
            cx,
            cy,
            rx,
            ry,
            filled,
            class,
            data,
        } => {
            s.push_str(&format!(
                "    <ellipse class=\"{}\" cx=\"{:.4}\" cy=\"{:.4}\" rx=\"{:.4}\" ry=\"{:.4}\" fill=\"{}\"{}/>\n",
                class,
                cx * PX_PER_MM,
                cy * PX_PER_MM,
                rx * PX_PER_MM,
                ry * PX_PER_MM,
                if *class == "tab-long-value" { "#fff" } else if *filled { "#000" } else { "none" },
                if *class == "tab-long-value" {
                    format!(" stroke=\"#000\" stroke-width=\"{:.4}\"{}", ry * 0.16 * PX_PER_MM, data_attr(data))
                } else { data_attr(data) }

            ));
        }
        Item::Curve {
            x1,
            y1,
            x2,
            y2,
            bulge_mm,
            thickness_mm,
            class,
            data,
        } => {
            // A filled lens: the upper curve bulges `bulge`, the lower one
            // `bulge - thickness`, so the two meet at both ends. Cubic control
            // points at 1/3 and 2/3 of the span keep the arc symmetric.
            let ax = x1 * PX_PER_MM;
            let ay = y1 * PX_PER_MM;
            let bx = x2 * PX_PER_MM;
            let by = y2 * PX_PER_MM;
            let span = bx - ax;
            let outer = (bulge_mm) * PX_PER_MM;
            let inner = (bulge_mm - thickness_mm) * PX_PER_MM;
            let c1x = ax + span / 3.0;
            let c2x = ax + span * 2.0 / 3.0;
            s.push_str(&format!(
                "    <path class=\"{}\" d=\"M {ax:.4} {ay:.4} C {c1x:.4} {oy1:.4} {c2x:.4} {oy2:.4} {bx:.4} {by:.4} C {c2x:.4} {iy2:.4} {c1x:.4} {iy1:.4} {ax:.4} {ay:.4} Z\" fill=\"#000\" stroke=\"none\"{}/>\n",
                class,
                data_attr(data),
                oy1 = ay + outer,
                oy2 = by + outer,
                iy1 = ay + inner,
                iy2 = by + inner,
            ));
        }
        Item::Polyline { points, width_mm, class, data } => {
            let pts = points
                .iter()
                .map(|(x, y)| format!("{:.3},{:.3}", x * PX_PER_MM, y * PX_PER_MM))
                .collect::<Vec<_>>()
                .join(" ");
            s.push_str(&format!(
                "    <polyline class=\"{}\" points=\"{}\" fill=\"none\" stroke=\"#000\" stroke-width=\"{:.4}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"{}/>\n",
                class,
                pts,
                width_mm * PX_PER_MM,
                data_attr(data)
            ));
        }
        Item::DashedLine { x1, y1, x2, y2, width_mm, class, data } => {
            s.push_str(&format!(
                "    <line class=\"{}\" x1=\"{:.4}\" y1=\"{:.4}\" x2=\"{:.4}\" y2=\"{:.4}\" stroke=\"#000\" stroke-width=\"{:.4}\" stroke-dasharray=\"5 4\"{}/>\n",
                class,
                x1 * PX_PER_MM,
                y1 * PX_PER_MM,
                x2 * PX_PER_MM,
                y2 * PX_PER_MM,
                width_mm * PX_PER_MM,
                data_attr(data)
            ));
        }
        Item::Text {
            x,
            y,
            size_mm,
            text,
            anchor,
            class,
            data,
        } => {
            if *class == "fret" {
                // A white halo knocks the staff line out of the digits without
                // drawing an opaque rectangle over neighbouring notation. The
                // origin and baseline remain the GP8-calibrated values.
                let halo = size_mm * PX_PER_MM * crate::layout::FRET_HALO_EM;
                s.push_str(&format!(
                    "    <text class=\"fret\" x=\"{:.4}\" y=\"{:.4}\" font-family=\"Arial, Helvetica, sans-serif\" font-size=\"{:.4}\" font-weight=\"600\" font-variant-numeric=\"tabular-nums\" text-anchor=\"{}\" fill=\"#000\" stroke=\"#fff\" stroke-width=\"{:.4}\" stroke-linejoin=\"round\" paint-order=\"stroke\"{}>{}</text>\n",
                    x * PX_PER_MM,
                    y * PX_PER_MM,
                    size_mm * PX_PER_MM,
                    anchor,
                    halo,
                    data_attr(data),
                    escape(text)
                ));
            } else if matches!(*class, "tuplet" | "technique" | "let-ring" | "bend-label" | "chord-name" | "palm-mute" | "tab-clef") {
                s.push_str(&format!(
                    "    <text class=\"{}\" x=\"{:.4}\" y=\"{:.4}\" font-family=\"Arial, Helvetica, sans-serif\" font-size=\"{:.4}\" font-weight=\"700\" text-anchor=\"{}\" fill=\"#000\"{}>{}</text>\n",
                    class,
                    x * PX_PER_MM,
                    y * PX_PER_MM,
                    size_mm * PX_PER_MM,
                    anchor,
                    data_attr(data),
                    escape(text)
                ));
            } else {
                s.push_str(&format!(
                    "    <text class=\"{}\" x=\"{:.4}\" y=\"{:.4}\" font-family=\"serif\" font-size=\"{:.4}\" text-anchor=\"{}\"{}>{}</text>\n",
                    class,
                    x * PX_PER_MM,
                    y * PX_PER_MM,
                    size_mm * PX_PER_MM,
                    anchor,
                    data_attr(data),
                    escape(text)
                ));
            }
        }
        Item::Glyph {
            code,
            x,
            y,
            space_mm,
            rotate_deg,
            class,
            data,
        } => {
            let g = glyphs::glyph(*code);
            let scale = space_mm * PX_PER_MM;
            let px = x * PX_PER_MM;
            let py = y * PX_PER_MM;
            let rot = if *rotate_deg == 0.0 {
                String::new()
            } else {
                format!(" rotate({:.3})", rotate_deg)
            };
            match g.shape {
                GlyphShape::Ellipse(rx, ry) => {
                    s.push_str(&format!(
                        "    <ellipse class=\"{}\" cx=\"{:.4}\" cy=\"{:.4}\" rx=\"{:.4}\" ry=\"{:.4}\" fill=\"#000\"{}/>\n",
                        class,
                        px,
                        py,
                        rx * scale,
                        ry * scale,
                        data_attr(data)
                    ));
                }
                GlyphShape::Path(d) => {
                    s.push_str(&format!(
                        "    <g class=\"{}\" transform=\"translate({:.4},{:.4}) scale({:.4},{:.4}){}\" data-glyph=\"U+{:04X}\"{}>\n",
                        class,
                        px,
                        py,
                        scale,
                        -scale,
                        rot,
                        g.code.code(),
                        data_attr(data)
                    ));
                    s.push_str(&format!(
                        "      <path d=\"{}\" fill=\"none\" stroke=\"#000\" stroke-width=\"0.12\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n",
                        d
                    ));
                    s.push_str("    </g>\n");
                }
                GlyphShape::StrokedPath(d, weight) => {
                    s.push_str(&format!(
                        "    <g class=\"{}\" transform=\"translate({:.4},{:.4}) scale({:.4},{:.4}){}\" data-glyph=\"U+{:04X}\"{}>\n",
                        class,
                        px,
                        py,
                        scale,
                        -scale,
                        rot,
                        g.code.code(),
                        data_attr(data)
                    ));
                    // A white under-stroke keeps the staff line out of the rest
                    // without an opaque rectangle over the frets beside it.
                    s.push_str(&format!(
                        "      <path d=\"{}\" fill=\"none\" stroke=\"#fff\" stroke-width=\"{:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n",
                        d,
                        weight + 0.18
                    ));
                    s.push_str(&format!(
                        "      <path d=\"{}\" fill=\"none\" stroke=\"#000\" stroke-width=\"{:.3}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n",
                        d, weight
                    ));
                    s.push_str("    </g>\n");
                }
                GlyphShape::FilledPath(d) => {
                    s.push_str(&format!(
                        "    <g class=\"{}\" transform=\"translate({:.4},{:.4}) scale({:.4},{:.4}){}\" data-glyph=\"U+{:04X}\"{}>\n",
                        class,
                        px,
                        py,
                        scale,
                        -scale,
                        rot,
                        g.code.code(),
                        data_attr(data)
                    ));
                    s.push_str(&format!(
                        "      <path d=\"{}\" fill=\"#000\" fill-rule=\"evenodd\" stroke=\"none\"/>\n",
                        d
                    ));
                    s.push_str("    </g>\n");
                }
                GlyphShape::Text(t) => {
                    // Letter-like glyphs are drawn with a plain serif face: an
                    // approximation, flagged in the notes.
                    s.push_str(&format!(
                        "    <text class=\"{}\" x=\"{:.4}\" y=\"{:.4}\" font-family=\"serif\" font-size=\"{:.4}\" text-anchor=\"middle\"{}>{}</text>\n",
                        class,
                        px,
                        py,
                        scale * 1.6,
                        rot,
                        escape(t)
                    ));
                }
            }
        }
    }
}
