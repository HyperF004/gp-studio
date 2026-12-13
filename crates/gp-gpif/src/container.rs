//! Container convenience for the `gpif-report` binary.
//!
//! The parser layer itself takes XML bytes and knows nothing about containers.
//! This module exists only so the binary (and its integration test) can get those
//! bytes out of a Guitar Pro file without duplicating glue.
//!
//! All three container shapes are handled by delegating to
//! [`gp_container::score_gpif`], which understands ZIP (`.gp`), BCFZ/BCFS
//! (`.gpx`, incl. the Guitar Pro 6 format) and bare GPIF XML.

use anyhow::{Context, Result};

/// Where the GPIF document lives inside a `.gp` (ZIP) container. Kept as public
/// documentation of the layout; `score_gpif` does the actual lookup.
pub const SCORE_ENTRY: &str = "Content/score.gpif";

/// Return the raw GPIF XML bytes from a container or a bare XML file.
///
/// `.gpx` used to be rejected here because the container layer could not decode
/// BCFZ; now that it can, the whole thing is a single delegation.
pub fn extract_score_xml(container: &[u8]) -> Result<Vec<u8>> {
    gp_container::score_gpif(container).context("extracting score.gpif from the container")
}
