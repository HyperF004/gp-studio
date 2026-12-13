//! The `gp-layout` command line, as a **library** entry point.
//!
//! `run_cli` is the whole CLI: same flags, same output, same exit codes as the
//! `gp-layout` binary (which is now a two-line wrapper around it). Keeping the
//! behaviour here means `gp-cli` or a test can drive it without a process
//! boundary, and the repository gate keeps comparing identical bytes.
//!
//! ```text
//! gp-layout FILE.gp|FILE.gpx [--json [PATH]] [--dump DUMP.json] [--calibrate]
//!                            [--pdf-rows PATH] [--runtime-dump PATH] [--systems]
//!                            [--bars N] [--rp F] [--content-mm F]
//!                            [--no-fold] [--no-simile] [--quiet]
//! ```
//!
//! `--json` emits the same document shape as
//! `analysis/tools/beat_spacing.py --json` (top level `gp / masterbars / pred`,
//! the per-beat `pred` records with `onset / gap / share`), so the two can be
//! compared value by value. Extra top-level keys (`systems`, `page`, `verify`,
//! `accept`, `calibration`, `widths`) are additive and never change `pred`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::calibrate::{self, HYPOTHESES};
use crate::page::PageStyle;
use crate::rat::Rat;
use crate::score::Score;
use crate::spacing;
use crate::systems::{self, LayoutOptions};
use crate::verify::{self, DumpScan, GridSource};

const USAGE: &str = "usage: gp-layout FILE.gp|FILE.gpx [--json [PATH]] [--dump DUMP.json] \
[--calibrate] [--pdf-rows PATH] [--runtime-dump PATH] [--systems] [--bars N] \
[--rp F] [--content-mm F] [--no-fold] [--no-simile] [--quiet]";

#[derive(Debug)]
struct Args {
    path: PathBuf,
    /// `Some(None)` = print the JSON to stdout, `Some(Some(p))` = write file `p`.
    json: Option<Option<PathBuf>>,
    dump: Option<PathBuf>,
    calibrate: bool,
    pdf_rows: Option<PathBuf>,
    runtime_dump: Option<PathBuf>,
    systems: bool,
    bars: usize,
    rp: Option<f64>,
    content_mm: Option<f64>,
    opts: LayoutOptions,
    quiet: bool,
}

fn parse_args(argv: &[String]) -> Result<Option<Args>> {
    let mut i = 0usize;
    let mut path: Option<PathBuf> = None;
    let mut args = Args {
        path: PathBuf::new(),
        json: None,
        dump: None,
        calibrate: false,
        pdf_rows: None,
        runtime_dump: None,
        systems: false,
        bars: 6,
        rp: None,
        content_mm: None,
        opts: LayoutOptions::default(),
        quiet: false,
    };
    let take_value = |i: &mut usize, name: &str| -> Result<String> {
        *i += 1;
        argv.get(*i)
            .cloned()
            .with_context(|| format!("{name} needs a value"))
    };
    while i < argv.len() {
        let a = argv[i].clone();
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--json" => {
                // Optional path: the next token only counts if it is not an option.
                let next = argv.get(i + 1);
                match next {
                    Some(p) if !p.starts_with("--") && !looks_like_score(p) => {
                        i += 1;
                        args.json = Some(Some(PathBuf::from(p)));
                    }
                    _ => args.json = Some(None),
                }
            }
            "--dump" => args.dump = Some(PathBuf::from(take_value(&mut i, "--dump")?)),
            "--calibrate" => args.calibrate = true,
            "--pdf-rows" => args.pdf_rows = Some(PathBuf::from(take_value(&mut i, "--pdf-rows")?)),
            "--runtime-dump" => {
                args.runtime_dump = Some(PathBuf::from(take_value(&mut i, "--runtime-dump")?))
            }
            "--systems" => args.systems = true,
            "--bars" => args.bars = take_value(&mut i, "--bars")?.parse()?,
            "--rp" => args.rp = Some(take_value(&mut i, "--rp")?.parse()?),
            "--content-mm" => args.content_mm = Some(take_value(&mut i, "--content-mm")?.parse()?),
            "--no-fold" => args.opts.fold = false,
            "--no-simile" => args.opts.simile = false,
            "--quiet" => args.quiet = true,
            other if other.starts_with("--") => bail!("unknown option {other}\n{USAGE}"),
            other => {
                if path.is_some() {
                    bail!("only one score may be given (got {other})\n{USAGE}");
                }
                path = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    let Some(path) = path else {
        bail!("no score given\n{USAGE}");
    };
    args.path = path;
    Ok(Some(args))
}

/// A `--json` value that names a score is a mistake, not an output path.
fn looks_like_score(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    lower.ends_with(".gp") || lower.ends_with(".gpx") || lower.ends_with(".gpif")
}

/// Run the `gp-layout` command line. `argv` does **not** include the program
/// name.
///
/// Returns the process exit code: `0` on success, `1` when a `--dump` does not
/// reproduce the runtime map. Argument problems come back as `Err`; the binary
/// prints those as `error: ...` and exits 1.
pub fn run_cli(argv: &[String]) -> Result<i32> {
    run(argv)
}

fn run(argv: &[String]) -> Result<i32> {
    let Some(args) = parse_args(argv)? else {
        return Ok(0);
    };
    let score = Score::load_file(&args.path)?;
    let rp = args.rp.unwrap_or_else(|| score.stylesheet.rhythm_power());
    let mut style = PageStyle::a4_10mm().with_rhythm_power(rp);
    style.space_size_mm = score.stylesheet.space_size_mm();
    style.space_size_pixel = score.stylesheet.space_size_pixel();

    let grids = spacing::grids_union(&score);
    let mut pred: Vec<(usize, String, Rat, Vec<spacing::BeatSlot>)> = Vec::new();
    for (mb, grid) in grids.iter().enumerate() {
        let slots = spacing::shares(grid, rp);
        if slots.is_empty() {
            continue;
        }
        let time = score
            .master_bars
            .get(mb)
            .and_then(|m| m.time.clone())
            .unwrap_or_else(|| "4/4".to_string());
        pred.push((mb, time, grid.end, slots));
    }

    let rows = systems::predict(&score, args.opts);
    let summary = systems::summarise(&rows);
    let layout = effective_layout(&rows);
    let slices = calibrate::system_slices(&layout);
    let mut system_of = vec![usize::MAX; score.master_bar_count()];
    for (s, (start, len)) in slices.iter().enumerate() {
        for mb in *start..(*start + *len).min(score.master_bar_count()) {
            system_of[mb] = s;
        }
    }

    // Optional uniform content width: makes beat/bar widths (mm) concrete.
    let mut width_records: Vec<Value> = Vec::new();
    if let Some(content) = args.content_mm {
        for (mb, _time, _end, slots) in &pred {
            let sys = system_of.get(*mb).copied().unwrap_or(usize::MAX);
            let is_start = slices
                .get(sys)
                .map(|(start, _)| *start == *mb)
                .unwrap_or(false);
            let hdr = calibrate::bar_header(&score, *mb, is_start);
            let last = mb + 1 == score.master_bar_count();
            width_records.push(json!({
                "mb": mb,
                "system": sys,
                "header_mm": style.header_mm(&hdr),
                "bar_width_mm": style.bar_width_mm(&hdr, content, last),
                "beat_width_mm": style.beat_widths_mm(content, slots),
            }));
        }
    }

    let (dump_union, dump_accept) = match args.dump.as_ref() {
        Some(path) => {
            let doc = verify::load_dump(path)?;
            (
                Some(verify::scan(&score, &doc, GridSource::Union, rp)),
                Some(verify::scan(&score, &doc, GridSource::StaffSlot(0), rp)),
            )
        }
        None => (None, None),
    };

    let calibration = if args.calibrate {
        let pdf_path = args
            .pdf_rows
            .clone()
            .unwrap_or_else(|| PathBuf::from("out/mbv/pdf_rows.json"));
        let pdf = calibrate::load_pdf_rows(&pdf_path)
            .with_context(|| format!("loading {}", pdf_path.display()))?;
        let cal = calibrate::calibrate(&score, &style, &pdf, &layout);
        let fit = match args.runtime_dump.as_ref() {
            Some(p) => {
                let doc = verify::load_dump(p)?;
                Some(calibrate::runtime_fit(&score, &doc, &layout))
            }
            None => None,
        };
        Some((cal, fit))
    } else {
        None
    };

    let mut doc = json!({
        "gp": args.path.display().to_string(),
        "masterbars": score.master_bar_count(),
        "rhythm_power": rp,
        "pred": pred.iter().map(|(mb, time, end, slots)| json!({
            "mb": mb,
            "time": time,
            "end": end.to_string(),
            "beats": slots.iter().map(|b| json!({
                "onset": b.onset.to_string(),
                "gap": b.gap.to_string(),
                "share": b.share,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "systems": systems_json(&rows, &summary),
        "page": {
            "body_width_mm": style.body_width_mm(),
            "page_w_mm": style.page_w_mm,
            "page_h_mm": style.page_h_mm,
            "margin_left_mm": style.margin_left_mm,
            "margin_right_mm": style.margin_right_mm,
            "space_size_mm": style.space_size_mm,
            "first_beat_offset_mm": style.first_beat_offset_mm,
            "begin_bar_line_anchor_mm": style.begin_bar_line_anchor_mm,
            "right_margin_mm": style.right_margin_mm,
            "system_header_mm": style.system_header_mm,
        },
        "verify": Value::Null,
        "accept": Value::Null,
        "calibration": Value::Null,
    });
    if let Some(scan) = &dump_union {
        doc["verify"] = json!(verify_rows(scan));
    }
    if let Some(scan) = &dump_accept {
        doc["accept"] = json!(accept_totals(scan));
    }
    if let Some((cal, fit)) = &calibration {
        doc["calibration"] = calibration_json(cal, fit.as_ref());
    }
    if args.content_mm.is_some() {
        doc["widths"] = json!(width_records);
    }

    if !args.quiet && args.json.is_none() {
        print_human(&args, &score, rp, &style, &pred, &rows, &summary);
        if let Some(scan) = &dump_union {
            print_dump(scan);
        }
        if let Some(scan) = &dump_accept {
            print_accept(scan);
        }
        if let Some((cal, fit)) = &calibration {
            print_calibration(cal, fit.as_ref());
        }
    }

    if let Some(target) = &args.json {
        let text = serde_json::to_string_pretty(&doc)?;
        match target {
            Some(path) => {
                std::fs::write(path, format!("{text}\n"))
                    .with_context(|| format!("writing {}", path.display()))?;
                println!("wrote {}", path.display());
            }
            None => println!("{text}"),
        }
    }

    // A dump that does not reproduce the runtime map is a failure, not a note.
    if let Some(scan) = &dump_accept {
        if scan.live != scan.grid_ok || scan.grid_ok != scan.exact || scan.live == 0 {
            return Ok(1);
        }
    }
    Ok(0)
}

/// The system division to lay out with: the score's own `<SystemsLayout>` when it
/// exists (that is what GP8 actually drew), else the prediction.
fn effective_layout(rows: &[systems::TrackLayout]) -> Vec<i64> {
    let Some(first) = rows.first() else {
        return Vec::new();
    };
    match first.actual.as_ref() {
        Some(a) if !a.is_empty() => a.clone(),
        _ => first.predicted.clone(),
    }
}

fn systems_json(rows: &[systems::TrackLayout], summary: &systems::LayoutSummary) -> Value {
    json!({
        "tracks": rows.iter().map(|r| json!({
            "track": r.track,
            "multirest": r.multirest,
            "folded": r.folded,
            "groups": r.groups,
            "slots": r.slots,
            "simileGroups": r.simile_groups,
            "perLine": r.per_line,
            "predicted": r.predicted,
            "actual": r.actual,
            "ok": r.ok,
            "sumOk": r.sum_ok,
            "why": r.why,
        })).collect::<Vec<_>>(),
        "hit": summary.hits,
        "total": summary.tracks,
        "allHit": summary.files_all_hit,
    })
}

fn verify_rows(scan: &DumpScan) -> Vec<Value> {
    scan.detail
        .iter()
        .map(|d| {
            if d.grid_mismatch {
                return match d.count_mismatch {
                    Some((p, o)) => {
                        json!({"mb": d.mb, "grid_mismatch": [p, o], "count_mismatch": [p, o]})
                    }
                    None => json!({"mb": d.mb, "grid_mismatch": true}),
                };
            }
            if let Some((p, o)) = d.count_mismatch {
                return json!({"mb": d.mb, "count_mismatch": [p, o]});
            }
            json!({
                "mb": d.mb,
                "time": d.time,
                "content_mm": d.content_mm,
                "max_rel_err": d.max_rel_err,
                "mode": d.mode,
                "err_sqrt": d.err_sqrt,
                "err_linear": d.err_linear,
                "beats": d.beats.iter().map(|(onset, gap, obs, pred, mm_obs, mm_pred)| json!({
                    "onset": onset.to_string(),
                    "gap": gap.to_string(),
                    "obs": obs,
                    "pred": pred,
                    "mm_obs": mm_obs,
                    "mm_pred": mm_pred,
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn accept_totals(scan: &DumpScan) -> Value {
    json!({
        "instances": scan.instances,
        "live": scan.live,
        "grid_ok": scan.grid_ok,
        "exact": scan.exact,
        "worst_rel_err": scan.worst_rel_err,
        "bad": scan.bad.iter().map(|(mb, why)| json!({"mb": mb, "why": why})).collect::<Vec<_>>(),
    })
}

fn calibration_json(cal: &calibrate::Calibration, fit: Option<&calibrate::RuntimeFit>) -> Value {
    json!({
        "body_width_mm": cal.body_width_mm,
        "hypotheses": HYPOTHESES,
        "systems_measured": cal.systems_measured,
        "bars_total": cal.bars_total,
        "bars_unmeasured": cal.bars_unmeasured,
        "unmapped_bars": cal.unmapped_bars,
        "span_ok": cal.span_ok,
        "span_max_dev_mm": cal.span_max_dev,
        "uniform_systems": cal.uniform_systems,
        "partial_systems": cal.partial_systems,
        "max_abs_mm": cal.max_abs,
        "mean_abs_mm": cal.mean_abs,
        "systems": cal.rows.iter().map(|r| json!({
            "index": r.index,
            "page": r.page,
            "y": r.y,
            "bars_model": r.bars_model,
            "bars_meas": r.bars_meas,
            "span_mm": r.span_meas,
            "span_dev_mm": r.span_dev,
            "sum_fixed_mm": r.sum_fixed,
            "budget_mm": r.budget,
            "max_abs_mm": r.max_abs,
            "mean_abs_mm": r.mean_abs,
            "bars": r.bars.iter().map(|b| json!({
                "mb": b.mb,
                "w_meas_mm": b.w_meas,
                "header_mm": b.header_mm,
                "fixed_mm": b.fixed_mm,
                "content_meas_mm": b.content_meas,
                "content_pred_mm": b.content_pred,
                "residual_mm": b.residual,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "runtime_fit": fit.map(|f| json!({
            "bars": f.bars_total,
            "formula_ok": f.formula_ok,
            "base_anchor_mm": f.base_anchor_mm,
            "right_margin_mm": f.right_margin_mm,
            "end_barline_extra_mm": f.end_barline_extra_mm,
            "first_beat_offset_mm": f.first_beat_offset_range,
            "headers_mm": f.header_by_mb,
        })),
    })
}

fn print_human(
    args: &Args,
    score: &Score,
    rp: f64,
    style: &PageStyle,
    pred: &[(usize, String, Rat, Vec<spacing::BeatSlot>)],
    rows: &[systems::TrackLayout],
    summary: &systems::LayoutSummary,
) {
    println!(
        "{}: masterbars={} bars-with-beats={} tracks={} rp={:.3} body={:.3}mm",
        args.path.display(),
        score.master_bar_count(),
        pred.len(),
        score.track_count(),
        rp,
        style.body_width_mm(),
    );
    if !score.unknown_note_values.is_empty() {
        println!(
            "  note-value warnings: {}",
            score
                .unknown_note_values
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    for (mb, time, end, slots) in pred.iter().take(args.bars) {
        let cells: Vec<String> = slots
            .iter()
            .map(|b| match b.share {
                Some(s) => format!("{}:{:.5}", b.onset, s),
                None => format!("{}:-", b.onset),
            })
            .collect();
        println!(
            "MB {} {} end={} n={}  {}",
            mb,
            time,
            end,
            slots.len(),
            cells.join(" ")
        );
    }
    if args.systems || summary.hits != summary.tracks {
        println!(
            "systems: {}/{} track(s) reproduce <SystemsLayout>",
            summary.hits, summary.tracks
        );
        for r in rows {
            println!(
                "  t{} multirest={} slots={} groups={} perLine={} {} {}",
                r.track,
                r.multirest,
                r.slots,
                r.groups,
                r.per_line,
                r.hit(),
                truncate(&format!("{:?}", r.predicted), 66)
            );
            if !r.ok {
                println!("     actual: {:?}", r.actual);
                if !r.why.is_empty() {
                    println!("     why   : {}", r.why);
                }
            }
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect::<String>() + "..."
    }
}

fn print_dump(scan: &DumpScan) {
    let bars = scan
        .detail
        .iter()
        .filter(|d| d.count_mismatch.is_none() && !d.grid_mismatch)
        .count();
    let count_mismatch = scan
        .detail
        .iter()
        .filter(|d| d.count_mismatch.is_some())
        .count();
    let grid_mismatch = scan
        .detail
        .iter()
        .filter(|d| d.grid_mismatch && d.count_mismatch.is_none())
        .count();
    println!(
        "VERIFY(union grid) bars={bars} exact={} count_mismatch={count_mismatch} grid_mismatch={grid_mismatch}",
        scan.exact
    );
    println!(
        "  instances={} live={} grid_ok={} exact={} worst={:.2e}",
        scan.instances, scan.live, scan.grid_ok, scan.exact, scan.worst_rel_err
    );
    let mut modes: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for d in scan.detail.iter().filter(|d| d.count_mismatch.is_none()) {
        *modes.entry(d.mode).or_insert(0) += 1;
    }
    println!("  spacing mode: {modes:?}");
}

fn print_accept(scan: &DumpScan) {
    let ok = scan.live == scan.grid_ok && scan.grid_ok == scan.exact && scan.live > 0;
    println!(
        "{} ACCEPT(staff slot 0) live={} grid={} exact={} worst={:.2e}",
        if ok { "PASS" } else { "FAIL" },
        scan.live,
        scan.grid_ok,
        scan.exact,
        scan.worst_rel_err
    );
    if !scan.bad.is_empty() {
        println!("  bad: {:?}", scan.bad.iter().take(5).collect::<Vec<_>>());
    }
}

fn print_calibration(cal: &calibrate::Calibration, fit: Option<&calibrate::RuntimeFit>) {
    println!(
        "CALIBRATE body={:.3}mm systems_measured={} bars={} (unmeasured {} / unmapped {})",
        cal.body_width_mm,
        cal.systems_measured,
        cal.bars_total,
        cal.bars_unmeasured,
        cal.unmapped_bars
    );
    println!(
        "  190mm invariant: {}/{} systems within 0.005mm (max dev {:.4}mm)",
        cal.span_ok, cal.systems_measured, cal.span_max_dev
    );
    println!("  residual per bar, by content split hypothesis:");
    for (i, name) in HYPOTHESES.iter().enumerate() {
        println!(
            "    {:9} max {:7.3}mm  mean {:6.3}mm",
            name, cal.max_abs[i], cal.mean_abs[i]
        );
    }
    println!(
        "  {:>3} {:>4} {:>6} {:>5} {:>9} {:>9} {:>8}  max|res| uniform/beats/sqrt",
        "sys", "page", "y", "bars", "span", "fixed", "budget"
    );
    for r in &cal.rows {
        println!(
            "  {:>3} {:>4} {:>6.1} {:>5} {:>9.3} {:>9.3} {:>8.3}  {:.2}/{:.2}/{:.2}",
            r.index,
            r.page,
            r.y,
            r.bars_model,
            r.span_meas,
            r.sum_fixed,
            r.budget,
            r.max_abs[0],
            r.max_abs[1],
            r.max_abs[2]
        );
    }
    if let Some(f) = fit {
        println!(
            "  runtime fit: formula_ok {}/{} anchor={:.3} rightMargin={:.3} endExtra={:.3} f94={:.3}..{:.3}",
            f.formula_ok,
            f.bars_total,
            f.base_anchor_mm,
            f.right_margin_mm,
            f.end_barline_extra_mm,
            f.first_beat_offset_range.0,
            f.first_beat_offset_range.1
        );
        let heads: Vec<String> = f
            .header_by_mb
            .iter()
            .map(|(mb, mm)| format!("MB{mb}:{mm:.3}"))
            .collect();
        println!("  measured system-start headers: {}", heads.join(" "));
    }
}
