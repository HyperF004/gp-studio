//! Offline layout geometry for Guitar Pro scores.
//!
//! Four steps, all computable without starting Guitar Pro (the evidence and the
//! derivations live in `analysis/notes/s2-layout-model.md` and its two专题 notes):
//!
//! 1. **Beat grid** — per master bar, an exact rational onset set built from the
//!    rhythm durations ([score], [spacing]).
//! 2. **Per-beat share** — `share_i = gap_i^rp / sum_j gap_j^rp` with
//!    `rp = Global/rhythmPower` (default 0.5), read from
//!    `Content/BinaryStylesheet` ([binary_stylesheet]).
//! 3. **System division** — slot groups + packing, compared with the score's own
//!    `<SystemsLayout>` ([systems]).
//! 4. **Widths** — `bar_width = firstBeatXOffset + beginBarLineRightAnchor +
//!    contentWidth + rightMargin` in mm ([page]), with the page/style parameters
//!    that the engraver measures at runtime exposed as [PageStyle] and calibrated
//!    against GP8's own PDF ([calibrate]).
//!
//! Units are **millimetres**, origin = page top-left, x right, y down.
//!
//! ```no_run
//! # fn main() -> anyhow::Result<()> {
//! let score = gp_layout::load("score.gp")?;
//! let grids = gp_layout::spacing::grids_union(&score);
//! let rp = score.stylesheet.rhythm_power();
//! let shares = gp_layout::spacing::shares(&grids[0], rp);
//! println!("{} beat(s), first share {:?}", shares.len(), shares[0].share);
//! # Ok(())
//! # }
//! ```

pub mod binary_stylesheet;
pub mod calibrate;
pub mod cli;
pub mod page;
pub mod part_config;
pub mod rat;
pub mod score;
pub mod spacing;
pub mod systems;
pub mod verify;

pub use binary_stylesheet::{StyleSheet, StyleValue};
pub use cli::run_cli;
pub use page::{BarBox, BarHeader, PageStyle};
pub use part_config::{PartConfiguration, PartView};
pub use rat::Rat;
pub use score::{BarInfo, MasterBarInfo, Score, TrackInfo};
pub use spacing::{BeatSlot, Grid};
pub use systems::{Group, LayoutOptions, TrackLayout};
pub use verify::{DumpScan, GridSource};

/// Load a `.gp` / `.gpx` / bare-GPIF file into the layout model.
pub fn load(path: impl AsRef<std::path::Path>) -> anyhow::Result<Score> {
    Score::load_file(path)
}
