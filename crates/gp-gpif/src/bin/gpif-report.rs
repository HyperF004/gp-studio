//! `gpif-report <input.gp | input.gpif> <output.json>`
//!
//! Reads a GPIF document — from the `Content/score.gpif` entry of a `.gp` ZIP, or
//! from a bare XML file — and writes the oracle-compatible JSON report.
//!
//! `.gpx` (BCFZ) input is not supported yet; the container layer does not expose
//! it. Anything that is neither a ZIP nor bare XML is parsed as XML and fails
//! with a parse error rather than being silently misread.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use gp_gpif::{extract_score_xml, GpifDocument};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let input = args
        .next()
        .context("usage: gpif-report <input.gp | input.gpif> <output.json>")?;
    let output = args
        .next()
        .context("usage: gpif-report <input.gp | input.gpif> <output.json>")?;
    let input = PathBuf::from(input);

    let bytes = std::fs::read(&input)
        .with_context(|| format!("reading {}", input.display()))?;
    let xml = extract_score_xml(&bytes)
        .with_context(|| format!("extracting GPIF XML from {}", input.display()))?;
    let doc = GpifDocument::parse(&xml)
        .with_context(|| format!("parsing GPIF XML from {}", input.display()))?;

    let file_name = Path::new(&input)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let report = doc.report_json(&file_name, &xml);

    let json = serde_json::to_string_pretty(&report).context("serializing the report")?;
    std::fs::write(&output, json).with_context(|| format!("writing {}", Path::new(&output).display()))?;
    Ok(())
}
