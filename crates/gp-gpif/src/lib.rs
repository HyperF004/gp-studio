//! GPIF — the Guitar Pro Interchange Format. Guitar Pro 8's XML score dialect.
//!
//! A GPIF document is the `Content/score.gpif` member of a `.gp`/`.gpx`
//! container, or a bare XML file. `analysis/tools/gpif_oracle.py` is the
//! independent acceptance oracle — it is built on Python's
//! `xml.etree.ElementTree`, a different XML parser from `quick-xml`, so
//! agreement between the two is genuine cross-validation. This crate reproduces
//! that report exactly.
//!
//! Layer contract: **the parser takes XML bytes** ([`GpifDocument::parse`]) and
//! the report is one view of the parsed model ([`GpifDocument::report_json`]).
//! Getting bytes out of a `.gp`/`.gpx` is `gp-container`'s job; the small
//! [`container`] helper exists only for the `gpif-report` binary and its test.
//!
//! ```no_run
//! # fn main() -> anyhow::Result<()> {
//! let xml = std::fs::read("score.gpif")?;
//! let doc = gp_gpif::GpifDocument::parse(&xml)?;
//! println!("{} track(s), {} bar(s)", doc.tracks.len(), doc.bars.len());
//! let report = doc.report_json("score.gpif", &xml);
//! # let _ = report;
//! # Ok(())
//! # }
//! ```

pub mod container;
pub mod defaults;
pub mod edit;
pub mod fingerprint;
pub mod migrate;
pub mod model;
pub mod patch;
pub mod report;
pub mod span;
pub mod structure;
pub mod tab;
pub mod xml;

pub use container::extract_score_xml;
pub use defaults::{default_track, DEFAULT_TRACK_GPIF, DEFAULT_TRACK_STAVES};
pub use edit::{EditScopeReport, Located, Pitch, Position, ReferenceCounts, Scope};
pub use model::{
    ints, Automation, Bar, Beat, Encoding, GpifDocument, GraphStats, Id, Key, MasterBar,
    MasterTrack, Note, Property, Revision, Rhythm, ScoreHeader, ScoreView, Staff, Track, Voice,
    SCORE_TEXT_TAGS,
};
pub use patch::{
    apply_text_rewrites, find_element, set_cdata_element, set_property_value, PropertySpec,
    DEFAULT_SEARCH_WINDOW, REWRITABLE_PROPERTIES, REWRITABLE_TEXT,
};
pub use migrate::{AutomationReport, StemReport};
pub use structure::{BeatPos, Census, Collected, Pool, StructureReport, TieReport};
pub use xml::{count_cdata_sections, Element};
