//! `Content/PartConfiguration` — one `u8 multiRest` per **view**.
//!
//! This is where the multirest folding switch lives (it is *not* a GPIF field);
//! see `analysis/notes/format-layout-widths.md` 1 / 4 and
//! `analysis/tools/stylesheet_parse.py`'s `parse_part`.
//!
//! ```text
//! u32 BE  view count
//! per view:
//!   u8      multiRest
//!   u32 BE  trackViewGroup count
//!   u8      flags per group (bit0 standardNotation, bit1 tablature, bit2 slash, bit3 numbered)
//! u32 BE  active view index
//! ```
//!
//! View 0 is the full-score view (its group count is > 1 for multi-track
//! scores); view N (N >= 1) is the single-track view of track N-1 [观测].

use anyhow::{bail, Result};

/// One view record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartView {
    /// The folding switch (`ScoreView::isMultiRest`, GPCore `+0x48`).
    pub multi_rest: bool,
    /// One byte of zone bits per trackViewGroup (standardNotation/tablature/...).
    pub group_flags: Vec<u8>,
}

impl PartView {
    pub fn group_count(&self) -> usize {
        self.group_flags.len()
    }
}

/// A parsed `PartConfiguration`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartConfiguration {
    pub views: Vec<PartView>,
    pub active_view: usize,
}

impl PartConfiguration {
    pub fn view(&self, index: usize) -> Option<&PartView> {
        self.views.get(index)
    }
}

/// Parse the member blob. Trailing bytes are an error (the Python parser is
/// equally strict — it catches layout/part mismatches early).
pub fn parse(blob: &[u8]) -> Result<PartConfiguration> {
    if blob.len() < 8 {
        bail!("PartConfiguration too short ({} bytes)", blob.len());
    }
    let mut pos = 0usize;
    let count = be_u32(blob, pos)? as usize;
    pos += 4;
    if count > 64 {
        bail!("PartConfiguration claims {count} views — implausible");
    }
    let mut views = Vec::with_capacity(count);
    for v in 0..count {
        if pos >= blob.len() {
            bail!("PartConfiguration truncated in view {v}");
        }
        let multi_rest = blob[pos] != 0;
        pos += 1;
        let groups = be_u32(blob, pos)? as usize;
        pos += 4;
        if pos + groups > blob.len() {
            bail!("PartConfiguration truncated in view {v} group flags");
        }
        let group_flags = blob[pos..pos + groups].to_vec();
        pos += groups;
        views.push(PartView {
            multi_rest,
            group_flags,
        });
    }
    let active_view = be_u32(blob, pos)? as usize;
    pos += 4;
    if pos != blob.len() {
        bail!("PartConfiguration has {} trailing byte(s)", blob.len() - pos);
    }
    Ok(PartConfiguration {
        views,
        active_view,
    })
}

fn be_u32(blob: &[u8], pos: usize) -> Result<u32> {
    if pos + 4 > blob.len() {
        bail!("PartConfiguration truncated at offset {pos}");
    }
    Ok(u32::from_be_bytes([
        blob[pos],
        blob[pos + 1],
        blob[pos + 2],
        blob[pos + 3],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(views: &[(bool, &[u8])], active: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(views.len() as u32).to_be_bytes());
        for (mr, flags) in views {
            out.push(u8::from(*mr));
            out.extend_from_slice(&(flags.len() as u32).to_be_bytes());
            out.extend_from_slice(flags);
        }
        out.extend_from_slice(&active.to_be_bytes());
        out
    }

    #[test]
    fn two_views_round_trip() {
        let blob = build(&[(false, &[3, 1, 1]), (true, &[1])], 1);
        let part = parse(&blob).unwrap();
        assert_eq!(part.views.len(), 2);
        assert!(!part.views[0].multi_rest);
        assert_eq!(part.views[0].group_flags, vec![3, 1, 1]);
        assert!(part.views[1].multi_rest);
        assert_eq!(part.active_view, 1);
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut blob = build(&[(false, &[1])], 0);
        blob.push(0);
        assert!(parse(&blob).is_err());
    }

    #[test]
    fn truncation_is_an_error() {
        let blob = build(&[(false, &[1, 3])], 0);
        for cut in [0, 2, 4, 5, 6, blob.len() - 1] {
            assert!(parse(&blob[..cut]).is_err(), "cut at {cut}");
        }
    }
}
