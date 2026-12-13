//! `gpif-patch` — apply surgical edits to a GPIF document and write the result.
//!
//! Exists mainly so the reference implementation
//! (`analysis/tools/gpif_write.py`, byte-compatible, GP8-verified) and this one
//! can be run over the same input and diffed byte for byte. The acceptance gate
//! `tools/acceptance_writer.ps1` does exactly that.
//!
//! ```text
//! gpif-patch <input.gp|input.gpif> <output.gpif> [Title=.. Artist=.. ...]
//! gpif-patch <input> <output> --fret <note-index> <value>
//! ```
//!
//! Text fields are limited to the ones the reference implementation supports.

use std::process::ExitCode;

use anyhow::{Context, Result};
use gp_gpif::extract_score_xml;
use gp_gpif::patch::{apply_text_rewrites, set_property_value, REWRITABLE_PROPERTIES};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!(
            "usage: gpif-patch <input.gp|.gpif> <output.gpif> [Tag=value ...]\n\
             \x20      gpif-patch <input> <output> --property <NAME> <index> <value>"
        );
        return ExitCode::from(2);
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<()> {
    let input = &args[0];
    let output = &args[1];

    let container = std::fs::read(input).with_context(|| format!("reading {input}"))?;
    let xml = extract_score_xml(&container)?;

    let (new_xml, what) = if args.get(2).map(|s| s.as_str()) == Some("--property") {
        let name = args.get(3).context("--property needs a NAME")?;
        let index: usize = args.get(4).context("--property needs an INDEX")?.parse()?;
        let value: i64 = args.get(5).context("--property needs a VALUE")?.parse()?;
        let spec = REWRITABLE_PROPERTIES
            .iter()
            .find(|s| s.name == name)
            .with_context(|| {
                format!(
                    "unknown property {name}; known: {:?}",
                    REWRITABLE_PROPERTIES.iter().map(|s| s.name).collect::<Vec<_>>()
                )
            })?;
        let (out, start, _end) = set_property_value(&xml, spec, index, value, 0)?;
        (out, format!("{}[{}]={value} at byte {start}", spec.name, index))
    } else {
        let mut rewrites: Vec<(&str, &[u8])> = Vec::new();
        for a in &args[2..] {
            let (tag, value) = a
                .split_once('=')
                .with_context(|| format!("expected Tag=value, got {a:?}"))?;
            rewrites.push((tag, value.as_bytes()));
        }
        if rewrites.is_empty() {
            anyhow::bail!("nothing to do: pass at least one Tag=value or --property");
        }
        let (out, applied) = apply_text_rewrites(&xml, &rewrites)?;
        (out, applied.join(", "))
    };

    std::fs::write(output, &new_xml).with_context(|| format!("writing {output}"))?;
    eprintln!(
        "{input}: {} -> {} bytes ({}), applied {what}",
        xml.len(),
        new_xml.len(),
        if new_xml.len() >= xml.len() {
            format!("+{}", new_xml.len() - xml.len())
        } else {
            format!("-{}", xml.len() - new_xml.len())
        }
    );
    Ok(())
}
