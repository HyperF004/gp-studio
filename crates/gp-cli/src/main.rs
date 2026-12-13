//! `gp` — inspect Guitar Pro files without Guitar Pro.
//!
//! Written to be a drop-in structural counterpart of the Python oracles in
//! `analysis/tools/` so results can be cross-checked against them.

use std::collections::BTreeMap;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use gp_container::bcfs::BcfsImage;
use gp_container::bcfz::{self, BcfzVariant};
use gp_container::zip::{DescriptorOrder, ZipArchive};
use gp_container::{members, score_gpif, ContainerKind};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return ExitCode::from(2);
    }
    let result = match args[0].as_str() {
        "inspect" => match args.get(1) {
            Some(p) => inspect(p),
            None => {
                eprintln!("usage: gp inspect <file>");
                return ExitCode::from(2);
            }
        },
        "members" => match args.get(1) {
            Some(p) => list_members(p),
            None => {
                eprintln!("usage: gp members <file>");
                return ExitCode::from(2);
            }
        },
        "extract" => match (args.get(1), args.get(2)) {
            (Some(p), Some(dir)) => extract(p, dir),
            _ => {
                eprintln!("usage: gp extract <file> <outdir>");
                return ExitCode::from(2);
            }
        },
        "gpif" => match args.get(1) {
            Some(a) if a == "--json" => match args.get(2) {
                Some(p) => dump_gpif_report(p),
                None => {
                    eprintln!("usage: gp gpif --json <file>");
                    return ExitCode::from(2);
                }
            },
            Some(p) => dump_gpif(p),
            None => {
                eprintln!("usage: gp gpif [--json] <file>");
                return ExitCode::from(2);
            }
        },
        "score" => match args.get(1) {
            Some(p) => summarise_score(p),
            None => {
                eprintln!("usage: gp score <file>");
                return ExitCode::from(2);
            }
        },
        "write" => {
            if args.len() < 3 {
                eprintln!("usage: gp write <input.gp> <output.gp> Tag=value [Tag=value ...]");
                return ExitCode::from(2);
            }
            write_score(&args[1], &args[2], &args[3..])
        }
        "set-fret" => {
            if args.len() < 3 {
                eprintln!(
                    "usage: gp set-fret <in.gp> <out.gp> --track T --mbar M --fret F \
                     [--staff S] [--slot S] [--beat B] [--note N] [--scope object|position]"
                );
                return ExitCode::from(2);
            }
            set_fret(&args[1], &args[2], &args[3..])
        }
        "insert-bar" | "remove-bar" | "insert-bar-range" | "remove-bar-range" => {
            if args.len() < 3 {
                eprintln!("usage: gp {0} <in.gp> <out.gp> --mbar M", args[0]);
                return ExitCode::from(2);
            }
            structural(&args[0], &args[1], &args[2], &args[3..])
        }
        "insert-beat" | "remove-beat" | "insert-beat-range" | "remove-beat-range" => {
            if args.len() < 3 {
                eprintln!(
                    "usage: gp {0} <in.gp> <out.gp> --track T --mbar M --beat B                      [--staff S] [--slot S]",
                    args[0]
                );
                return ExitCode::from(2);
            }
            structural(&args[0], &args[1], &args[2], &args[3..])
        }
        "insert-track" | "remove-track" => {
            if args.len() < 3 {
                eprintln!("usage: gp {0} <in.gp> <out.gp> --track N", args[0]);
                return ExitCode::from(2);
            }
            structural(&args[0], &args[1], &args[2], &args[3..])
        }
        // Offline layout geometry lives in its own crate; the subcommand is a straight
        // delegation, so "gp layout" and the standalone gp-layout binary cannot drift.
        "layout" => {
            return match gp_layout::run_cli(&args[1..]) {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::FAILURE
                }
            };
        }
        // Single-page SVG rendering, delegated to the gp-render crate for the same
        // reason as "layout": one binary, no process boundary, one set of tests.
        "render" => {
            return match gp_render::run_cli(&args[1..]) {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::FAILURE
                }
            };
        }
        // Self-contained HTML player: every page inline + a silent playhead.
        "player" | "play" => {
            return match gp_render::player_argv(&args[1..]) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::FAILURE
                }
            };
        }
        // Local web UI: pick a score, get the player. Binds 127.0.0.1 only.
        "serve" => {
            return match gp_render::serve_argv(&args[1..]) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::FAILURE
                }
            };
        }
        "help" | "-h" | "--help" => {
            usage();
            return ExitCode::SUCCESS;
        }
        other => {
            eprintln!("unknown command: {other}");
            usage();
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn usage() {
    eprintln!("usage: gp <command> [args]");
    eprintln!();
    eprintln!("  inspect <file>            container structure + decode statistics");
    eprintln!("  members <file>            list every member with size and digest");
    eprintln!("  extract <file> <outdir>   write every member to disk");
    eprintln!("  score <file>              title, tracks and note counts (human summary)");
    eprintln!("  gpif <file>               extract the score.gpif document");
    eprintln!("  gpif --json <file>        parse it and print the oracle-compatible report");
    eprintln!("  write <in.gp> <out.gp> Tag=value   surgical rewrite of score.gpif");
    eprintln!();
    eprintln!("  structural editing (M2 step 2):");
    eprintln!("  insert-bar <in.gp> <out.gp> --mbar M          insert an empty master bar at M");
    eprintln!("  remove-bar <in.gp> <out.gp> --mbar M          remove master bar M");
    eprintln!("  insert-beat <in.gp> <out.gp> --track T --mbar M --beat B [--staff S] [--slot S]");
    eprintln!("  remove-beat <in.gp> <out.gp> --track T --mbar M --beat B [--staff S] [--slot S]");
    eprintln!("  insert-track <in.gp> <out.gp> [--track N]     append a track: Guitar Pro's");
    eprintln!("                                                default one, or a copy of track N");
    eprintln!("                                                (--template N is the same thing)");
    eprintln!("  remove-track <in.gp> <out.gp> --track N       remove track N");
    eprintln!();
    eprintln!("  range variants (same semantics as the single-unit ones, applied COUNT times):");
    eprintln!("  remove-bar-range <in.gp> <out.gp> --mbar M --count N");
    eprintln!("  insert-bar-range <in.gp> <out.gp> --mbar M --count N");
    eprintln!("  remove-beat-range <in.gp> <out.gp> --track T --mbar M --beat B --count N [--staff S] [--slot S]");
    eprintln!("  insert-beat-range <in.gp> <out.gp> --track T --mbar M --beat B --count N [--staff S] [--slot S]");
    eprintln!("    byte-for-byte equal to COUNT successive single-unit calls (tests/structure_range.rs)");
    eprintln!();
    eprintln!("  offline layout geometry (no Guitar Pro needed):");
    eprintln!("  layout <file> [--json [PATH]] [--dump DUMP.json] [--systems] [--calibrate ...]");
    eprintln!("  render <file> <out.svg> [--page N] [--system N]
  player <file> <out.html>   single-file player: inline SVG + silent playhead
  serve [--port N] [--root DIR]...   local web UI (127.0.0.1): pick a score,
                                     get the same player, pages built on demand");
}

/// Rewrite score metadata and write a new `.gp`.
///
/// Two layers, both byte-splicing: the GPIF text fields are edited in place
/// inside the XML, and then that XML replaces exactly one member of the ZIP.
/// Every other byte of the container is carried across untouched.
fn write_score(input: &str, output: &str, rewrites: &[String]) -> Result<()> {
    let src = std::fs::read(input).with_context(|| format!("reading {input}"))?;
    if ContainerKind::sniff(&src) != ContainerKind::Zip {
        bail!(
            "the writer only handles `.gp` (ZIP) containers; {input} is {:?}",
            ContainerKind::sniff(&src)
        );
    }
    let xml = score_gpif(&src).with_context(|| format!("extracting score.gpif from {input}"))?;

    let mut pairs: Vec<(&str, &[u8])> = Vec::new();
    for r in rewrites {
        let (tag, value) = r
            .split_once('=')
            .with_context(|| format!("expected Tag=value, got {r:?}"))?;
        pairs.push((tag, value.as_bytes()));
    }
    if pairs.is_empty() {
        bail!("nothing to write: pass at least one Tag=value");
    }

    let (new_xml, applied) = gp_gpif::apply_text_rewrites(&xml, &pairs)?;
    let (dst, report) = gp_container::zip_write::patch(
        &src,
        &gp_container::zip_write::Patch::new("Content/score.gpif", &new_xml),
    )?;

    // Refuse to hand back something we cannot read ourselves.
    let check = gp_container::score_gpif(&dst).context("re-reading the file we just wrote")?;
    if check != new_xml {
        bail!("the written file does not read back as the XML we wrote; refusing to save");
    }
    let _ = gp_gpif::GpifDocument::parse(&check).context("parsing the file we just wrote")?;

    std::fs::write(output, &dst).with_context(|| format!("writing {output}"))?;
    println!(
        "{output}: {} bytes ({}), score.gpif {} -> {} bytes compressed ({}), \
         {} container offset(s) shifted",
        dst.len(),
        signed(dst.len() as i64 - src.len() as i64),
        report.old_compressed_size,
        report.new_compressed_size,
        signed(report.size_delta),
        report.offsets_shifted
    );
    println!("applied: {}", applied.join(", "));
    Ok(())
}

fn signed(v: i64) -> String {
    if v >= 0 {
        format!("+{v}")
    } else {
        format!("{v}")
    }
}

/// Change one note's fret by position, then write the container back.
///
/// The edit itself is a byte splice inside the `<Note>` element; the container
/// is then patched the same way `write` does it, so nothing else moves.
fn set_fret(input: &str, output: &str, opts: &[String]) -> Result<()> {
    use gp_gpif::edit::Position;

    let mut pos = Position::default();
    let mut fret: Option<i64> = None;
    let mut scope = gp_gpif::Scope::Object;

    let mut i = 0;
    while i < opts.len() {
        let key = opts[i].as_str();
        let value = || -> Result<String> {
            opts.get(i + 1)
                .cloned()
                .with_context(|| format!("{key} needs a value"))
        };
        match key {
            "--track" => pos.track = value()?.parse()?,
            "--mbar" => pos.master_bar = value()?.parse()?,
            "--staff" => pos.staff = value()?.parse()?,
            "--slot" => pos.voice_slot = value()?.parse()?,
            "--beat" => pos.beat = value()?.parse()?,
            "--note" => pos.note = value()?.parse()?,
            "--fret" => fret = Some(value()?.parse()?),
            "--scope" => {
                scope = match value()?.as_str() {
                    "object" => gp_gpif::Scope::Object,
                    "position" => gp_gpif::Scope::Position,
                    other => bail!("--scope must be object or position, got {other:?}"),
                }
            }
            other => bail!("unknown option {other}"),
        }
        i += 2;
    }
    let fret = fret.context("--fret is required")?;

    let src = std::fs::read(input).with_context(|| format!("reading {input}"))?;
    let xml = score_gpif(&src).with_context(|| format!("extracting score.gpif from {input}"))?;
    let doc = gp_gpif::GpifDocument::parse(&xml)
        .with_context(|| format!("parsing the GPIF document in {input}"))?;

    let located = doc.locate(&pos)?;
    println!(
        "position T{} MB{} staff{} slot{} beat{} note{} -> bar {} voice {} beat {} note {}",
        pos.track, pos.master_bar, pos.staff, pos.voice_slot, pos.beat, pos.note,
        located.bar_id, located.voice_id, located.beat_id, located.note_id
    );
    println!(
        "sharing: beat referenced by {} position(s), note by {}",
        located.beat_sharers, located.note_sharers
    );

    let (new_xml, report) = doc.set_note_fret(&xml, &pos, fret, scope)?;
    println!(
        "edit: scope {:?}, changed {:?}, {} bytes -> {} bytes",
        report.scope,
        report.properties_changed,
        xml.len(),
        new_xml.len()
    );

    let (dst, patch) = gp_container::zip_write::patch(
        &src,
        &gp_container::zip_write::Patch::new("Content/score.gpif", &new_xml),
    )?;
    std::fs::write(output, &dst).with_context(|| format!("writing {output}"))?;
    println!(
        "{output}: {} bytes ({}), {} container offset(s) shifted",
        dst.len(),
        signed(dst.len() as i64 - src.len() as i64),
        patch.offsets_shifted
    );
    Ok(())
}

/// The user-facing answer to "what is in this file": title, tracks, note counts.
///
/// Reads the typed model rather than the JSON report, because that is the point
/// of having a model at all.
fn summarise_score(path: &str) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let kind = ContainerKind::sniff(&data);
    let gpif = score_gpif(&data).with_context(|| format!("extracting score.gpif from {path}"))?;
    let doc = gp_gpif::GpifDocument::parse(&gpif)
        .with_context(|| format!("parsing the GPIF document in {path}"))?;

    let blank = |s: &Option<String>| -> String {
        match s {
            Some(v) if !v.trim().is_empty() => v.clone(),
            Some(_) => "(empty)".to_string(),
            None => "(absent)".to_string(),
        }
    };

    println!("file        : {path}");
    println!("container   : {kind:?} ({} bytes)", data.len());
    println!(
        "GPIF version: {}   <- document format version, NOT the application version",
        doc.gp_version.as_deref().unwrap_or("?")
    );
    if let Some(r) = &doc.revision {
        println!(
            "revision    : {} (required {}, recommended {})",
            r.value,
            r.required.as_deref().unwrap_or("-"),
            r.recommended.as_deref().unwrap_or("-")
        );
    }
    println!();
    println!("title       : {}", blank(&doc.score.title));
    println!("artist      : {}", blank(&doc.score.artist));
    println!("album       : {}", blank(&doc.score.album));
    println!("tabber      : {}", blank(&doc.score.tabber));
    println!();

    let bars_per_track = doc.track_bar_ids();
    println!(
        "tracks      : {}   ({} staff in total, {} master bar)",
        doc.tracks.len(),
        doc.total_staves(),
        doc.master_bars.len()
    );
    for (i, t) in doc.tracks.iter().enumerate() {
        let bars = bars_per_track.get(i).map(|v| v.len()).unwrap_or(0);
        let short = t
            .short_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        println!(
            "  [{:<2}] {:<28}{}  bars={:<4} staves={} [{}]",
            t.id,
            t.name.as_deref().unwrap_or("?"),
            short,
            bars,
            t.staff_count(),
            t.staff_count_source()
        );
    }

    let g = doc.graph_stats();
    println!();
    println!(
        "unique      : bar={} voice={} beat={} note={}  (elements in the XML)",
        doc.bars.len(),
        doc.voices.len(),
        doc.beats.len(),
        doc.notes.len()
    );
    println!(
        "expanded    : bar={} voice={} beat={} note={}  (after resolving shared ids)",
        g.bar_instances, g.voice_instances, g.beat_instances, g.note_instances
    );
    if g.dangling_bars + g.dangling_voices + g.dangling_beats + g.dangling_notes > 0 {
        println!(
            "DANGLING    : bar={} voice={} beat={} note={}  <- references to missing ids",
            g.dangling_bars, g.dangling_voices, g.dangling_beats, g.dangling_notes
        );
    }
    println!(
        "other       : rhythm={} scoreview={} cdata_sections={}",
        doc.rhythms.len(),
        doc.score_views.len(),
        gp_gpif::count_cdata_sections(&gpif)
    );
    let mismatches = doc.master_bar_width_mismatches();
    if !mismatches.is_empty() {
        println!(
            "WARNING     : {} master bar(s) whose <Bars> width != total staffs, e.g. {:?}",
            mismatches.len(),
            &mismatches[..mismatches.len().min(3)]
        );
    }
    Ok(())
}

fn human(n: usize) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.2} {}", UNITS[u])
    }
}

fn list_members(path: &str) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let all = members(&data)?;
    println!("{path}: {} member(s)", all.len());
    let mut total = 0usize;
    for (name, bytes) in &all {
        total += bytes.len();
        println!("  {:<40} {:>10}  {}", name, bytes.len(), human(bytes.len()));
    }
    println!("  {:<40} {:>10}  {}", "TOTAL (uncompressed)", total, human(total));
    Ok(())
}

fn extract(path: &str, outdir: &str) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let all = members(&data)?;
    let root = std::path::Path::new(outdir);
    let mut written = 0usize;
    for (name, bytes) in &all {
        let rel = name.trim_start_matches('/');
        let dest = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&dest, bytes).with_context(|| format!("writing {}", dest.display()))?;
        written += 1;
    }
    println!("wrote {written} member(s) under {}", root.display());
    Ok(())
}

fn dump_gpif(path: &str) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let gpif = score_gpif(&data)?;
    println!("{}: score.gpif is {} bytes", path, gpif.len());
    println!("{}", String::from_utf8_lossy(&gpif));
    Ok(())
}

/// Parse the GPIF document and print the oracle-compatible report.
///
/// All three container shapes go through [`score_gpif`], so `--json` works on
/// `.gp`, `.gpx` (BCFZ) and bare GPIF XML alike — unlike the `gpif-report`
/// binary in `gp-gpif`, which deliberately only knows about ZIP.
fn dump_gpif_report(path: &str) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let gpif = score_gpif(&data).with_context(|| format!("extracting score.gpif from {path}"))?;
    let doc = gp_gpif::GpifDocument::parse(&gpif)
        .with_context(|| format!("parsing the GPIF document in {path}"))?;
    let name = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let report = doc.report_json(&name, &gpif);
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn inspect(path: &str) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
    let kind = ContainerKind::sniff(&data);
    println!("file    : {path}");
    println!("size    : {} bytes ({})", data.len(), human(data.len()));
    println!("kind    : {kind:?}");

    match kind {
        ContainerKind::Zip => inspect_zip(&data),
        ContainerKind::Bcfz | ContainerKind::Bcfs => inspect_bcfs(&data),
        ContainerKind::GpifXml => {
            let text = String::from_utf8_lossy(&data);
            println!("GPIF root found: {}", text.contains("<GPIF"));
            println!("CDATA sections : {}", text.matches("<![CDATA[").count());
            Ok(())
        }
        ContainerKind::Unknown => bail!(
            "unrecognised container: leading bytes {:02x?} (not PK\\x03\\x04, BCFZ, BCFS or XML)",
            &data[..data.len().min(8)]
        ),
    }
}

fn inspect_zip(data: &[u8]) -> Result<()> {
    let (zip, raw) = ZipArchive::parse(data)?;
    println!("entries : {}", zip.entries.len());
    println!("comment : {} bytes", zip.comment.len());
    println!();
    println!(
        "{:<44} {:>6} {:>8} {:>10} {:>10}  {}",
        "name", "method", "flags", "compressed", "raw", "descriptor"
    );
    for e in &zip.entries {
        let d = match e.descriptor {
            None => "-".to_string(),
            Some(d) => {
                let order = match d.order {
                    DescriptorOrder::Spec => "spec",
                    DescriptorOrder::GuitarPro => "gp",
                    DescriptorOrder::Ambiguous => "gp/amb",
                };
                format!("{order}{}", if d.has_signature { "+sig" } else { "" })
            }
        };
        println!(
            "{:<44} {:>6} {:#08x} {:>10} {:>10}  {}",
            e.name, e.method, e.flags, e.compressed_size, e.uncompressed_size, d
        );
    }
    // Prove every deflated entry still inflates to its stated size.
    let mut ok = 0usize;
    for e in &zip.entries {
        if e.method == 8 {
            let bytes = zip.read_entry_of(&raw, e)?;
            assert_eq!(bytes.len(), e.uncompressed_size as usize);
            ok += 1;
        }
    }
    println!("\ninflated {ok} deflated entries, all sizes match the directory");
    Ok(())
}

fn inspect_bcfs(data: &[u8]) -> Result<()> {
    let decoded = bcfz::decode(data)?;
    match decoded.variant {
        BcfzVariant::Compressed => {
            println!(
                "BCFZ    : declared image {} bytes {} ; expansion {:.2}x over the {}-byte file",
                decoded.declared_size,
                format!("({})", human(decoded.declared_size)),
                decoded.declared_size as f64 / data.len() as f64,
                data.len()
            );
            println!(
                "codec   : {} raw runs, {} matches, {}/{} bits used ({:.2}%)",
                decoded.stats.raw_runs,
                decoded.stats.matches,
                decoded.stats.bits_used,
                decoded.stats.bits_available,
                100.0 * decoded.stats.bits_used as f64 / decoded.stats.bits_available as f64
            );
        }
        BcfzVariant::Stored => {
            println!("BCFS    : stored image, {} bytes, no decompression needed", decoded.image.len());
        }
    }

    let fs = BcfsImage::new(decoded.image)?;
    println!(
        "clusters: {} ({} bytes each); bitmap popcount {} = {} of {} in range marked free",
        fs.cluster_count(),
        gp_container::bcfs::CLUSTER,
        fs.free_bitmap_popcount(),
        fs.clusters_marked_free().len(),
        fs.cluster_count()
    );
    let stale = fs.clusters_marked_free_but_in_use();
    if !stale.is_empty() {
        println!(
            "          NOTE bitmap is stale: {stale:?} are marked FREE but are live data \
             (bitmap padding accounts for the rest)"
        );
    }
    println!();
    println!(
        "{:<6} {:>4} {:<24} {:>9} {:>9}  {}",
        "cl", "type", "name", "size", "clusters", "chain"
    );
    for e in fs.entries() {
        let chain = if e.chain.len() > 6 {
            format!("{:?}... (+{})", &e.chain[..6], e.chain.len() - 6)
        } else {
            format!("{:?}", e.chain)
        };
        println!(
            "{:<6} {:>4} {:<24} {:>9} {:>9}  {}",
            e.cluster,
            match e.kind {
                gp_container::bcfs::FseKind::Directory => "dir",
                gp_container::bcfs::FseKind::File => "file",
            },
            e.name,
            e.size,
            e.chain.len(),
            chain
        );
    }

    let files = fs.walk();
    println!();
    println!("{:<32} {:>10}  {}", "file", "bytes", "(reached from root)");
    let mut total = 0usize;
    for (name, bytes) in &files {
        total += bytes.len();
        println!("{:<32} {:>10}  {}", name, bytes.len(), human(bytes.len()));
    }
    println!("{:<32} {:>10}", "TOTAL", total);

    // Anything the root walk cannot reach is either free space or a bug. Note
    // the bitmap is NOT trustworthy here (see the stale-cluster note above), so
    // this only reports the byte-level slack, not an allocation verdict.
    let image_bytes = 4 + fs.cluster_count() * gp_container::bcfs::CLUSTER;
    let slack = image_bytes.saturating_sub(total);
    println!(
        "image {image_bytes} bytes, reachable file bytes {total}, slack in partly-filled \
         clusters {slack}"
    );
    Ok(())
}

/// Kept so the compiler catches a new container kind being added without an
/// inspection path; `members` covers every kind uniformly.
#[allow(dead_code)]
fn _assert_members_covers_all(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    members(data)
}

/// One structural edit: parse the GPIF document, splice it, and patch exactly one
/// container member.
///
/// The GPIF layer and the container layer stay independent (same as set-fret), so a
/// structural edit rewrites one member and carries every other byte of the .gp
/// across untouched.
fn structural(command: &str, input: &str, output: &str, opts: &[String]) -> Result<()> {
    use gp_gpif::BeatPos;

    let mut mbar = 0usize;
    let mut track = 0usize;
    // insert-track: --template N (or --track N) copies that track, which is what
    // Guitar Pro's add-track does with track 0; --default asks for the
    // factory-default track instead (see gp_gpif::defaults).
    let mut template: Option<usize> = None;
    let mut factory_default = false;
    let mut staff = 0usize;
    let mut slot = 0usize;
    let mut beat = 0usize;
    // Range operations (remove-bar-range &c): how many units go at once. The
    // control layer calls this `count` and rejects 0 (control-surface-2 §6.1), so
    // the library refuses 0 and the CLI passes it through untouched.
    let mut count = 1usize;
    let mut seen: Vec<&str> = Vec::new();

    let mut i = 0;
    while i < opts.len() {
        let key = opts[i].as_str();
        let value = || -> Result<usize> {
            Ok(opts
                .get(i + 1)
                .with_context(|| format!("{key} needs a value"))?
                .parse::<usize>()?)
        };
        match key {
            "--mbar" => {
                mbar = value()?;
                seen.push("mbar");
            }
            "--track" => {
                track = value()?;
                seen.push("track");
            }
            "--default" => {
                // a bare flag, not a key/value pair: consume one slot and go on
                factory_default = true;
                seen.push("default");
                i += 1;
                continue;
            }
            "--template" => {
                template = Some(value()?);
                seen.push("template");
            }
            "--staff" => staff = value()?,
            "--slot" => slot = value()?,
            "--beat" => {
                beat = value()?;
                seen.push("beat");
            }
            "--count" => {
                count = value()?;
                seen.push("count");
            }
            other => bail!("unknown option {other}"),
        }
        i += 2;
    }

    // Defaults are only safe for the positions that have them, so the options an
    // operation cannot work without have to be given explicitly.
    let required: &[&str] = match command {
        "insert-bar" | "remove-bar" => &["mbar"],
        "insert-bar-range" | "remove-bar-range" => &["mbar", "count"],
        "insert-beat" | "remove-beat" => &["track", "mbar", "beat"],
        "insert-beat-range" | "remove-beat-range" => &["track", "mbar", "beat", "count"],
        // a new track needs no donor: without one it is Guitar Pro's default track
        "insert-track" => &[],
        _ => &["track"],
    };
    for name in required {
        if !seen.contains(name) {
            bail!("{command} needs --{name}");
        }
    }

    let src = std::fs::read(input).with_context(|| format!("reading {input}"))?;
    let xml = score_gpif(&src).with_context(|| format!("extracting score.gpif from {input}"))?;
    let doc = gp_gpif::GpifDocument::parse(&xml)
        .with_context(|| format!("parsing the GPIF document in {input}"))?;

    let pos = BeatPos { track, master_bar: mbar, staff, voice_slot: slot, beat };
    let (new_xml, report) = match command {
        "insert-bar" => doc.insert_bar(&xml, mbar)?,
        "remove-bar" => doc.remove_bar(&xml, mbar)?,
        "insert-beat" => doc.insert_beat(&xml, &pos)?,
        "remove-beat" => doc.remove_beat(&xml, &pos)?,
        // Range variants: `count` units starting at the same address. The library
        // defines them as byte-for-byte equal to `count` successive single calls
        // (tests/structure_range.rs asserts exactly that), so the CLI is a thin
        // pass-through and `--count 1` must equal the single-unit command.
        "insert-bar-range" => doc.insert_bar_range(&xml, mbar, count)?,
        "remove-bar-range" => doc.remove_bar_range(&xml, mbar, count)?,
        "insert-beat-range" => {
            doc.insert_beat_range_at(&xml, track, mbar, beat, count, staff, slot)?
        }
        "remove-beat-range" => {
            doc.remove_beat_range_at(&xml, track, mbar, beat, count, staff, slot)?
        }
        "insert-track" => {
            // Guitar Pro's add-track copies track 0 (measured), so --track is only
            // needed to copy a different one; --default asks for the factory-default
            // track instead, which is what File > New writes.
            if factory_default {
                doc.insert_default_track(&xml)?
            } else {
                let donor = match template {
                    Some(index) => Some(index),
                    None if seen.contains(&"track") => Some(track),
                    // no flag at all: Guitar Pro's own add-track copies track 0
                    None => None,
                };
                doc.insert_track(&xml, donor)?
            }
        }
        "remove-track" => doc.remove_track(&xml, track)?,
        other => bail!("unknown structural command {other}"),
    };
    println!("{}", report.summary());
    println!(
        "score.gpif {} -> {} bytes; {} master bar(s), {} track(s)",
        report.bytes_before,
        report.bytes_after,
        report.pool_after.master_bars,
        report.pool_after.tracks
    );

    // Every container shape goes through the same call: ZIP patches one member,
    // .gpx rebuilds its cluster image and re-encodes, a bare GPIF is the file.
    let (dst, how) = gp_container::replace_score_gpif(&src, &new_xml)?;
    let readback = gp_container::score_gpif(&dst).context("re-reading the file we just wrote")?;
    if readback != new_xml {
        bail!("the written file does not read back as the XML we wrote; refusing to save");
    }
    std::fs::write(output, &dst).with_context(|| format!("writing {output}"))?;
    println!(
        "{output}: {} bytes ({}) via {how}",
        dst.len(),
        signed(dst.len() as i64 - src.len() as i64),
    );
    Ok(())
}
