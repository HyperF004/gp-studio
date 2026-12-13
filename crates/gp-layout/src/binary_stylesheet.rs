//! `Content/BinaryStylesheet` — the flat string-keyed style table.
//!
//! Wire format (from `analysis/tools/stylesheet_parse.py`, which round-trips
//! byte-for-byte on a 218-file corpus; re-verified here on the four layout
//! scores):
//!
//! ```text
//! u32 BE   entry count
//! entry*   u8 key_len, key_len ASCII bytes, u8 tag, payload
//!            tag 0x00 bool   -> u8
//!            tag 0x01 int    -> u32 BE
//!            tag 0x02 float  -> f32 BE
//!            tag 0x03 string -> u16 BE len + UTF-8
//!            tag 0x07 color  -> 4 bytes RGBA
//! ```
//!
//! Entry order is a hash-table artefact (two files with the same 654 keys carry
//! them in different orders) => every lookup is by key, never by index.
//!
//! The layout keys `gp-layout` consumes are listed in [LAYOUT_KEYS]; the full key
//! catalogue in the notes (`analysis/notes/stylesheet-keys.md`,
//! `stylesheet-keys-map.md`) is deliberately not duplicated here.
//!
//! Priority note [观测]: when `Content/Stylesheets/*.gpss` is present it wins over
//! this table for `rhythmPower` (`analysis/notes/format-beat-spacing.md` 5.10.2).
//! The `.gpss` layer is protobuf and is **not** parsed here yet — see the
//! "residual gaps" section of `analysis/notes/gp-layout-impl.md`.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Result};

pub const TAG_BOOL: u8 = 0x00;
pub const TAG_INT: u8 = 0x01;
pub const TAG_FLOAT: u8 = 0x02;
pub const TAG_STRING: u8 = 0x03;
pub const TAG_COLOR: u8 = 0x07;

/// Default `Global/rhythmPower` when the key is absent [观测] (GP8 ships 0.5).
pub const DEFAULT_RHYTHM_POWER: f64 = 0.5;
/// Default `Global/spaceSizeMM` [观测] (1.5 in every corpus file; the other
/// template seen in the wild uses 1.5875 and does *not* change the spacing law).
pub const DEFAULT_SPACE_SIZE_MM: f64 = 1.5;
/// Default `Global/spaceSizePixel` [观测] (5).
pub const DEFAULT_SPACE_SIZE_PIXEL: f64 = 5.0;

/// One decoded table entry.
#[derive(Clone, Debug, PartialEq)]
pub enum StyleValue {
    Bool(bool),
    Int(u32),
    Float(f32),
    Str(String),
    Color([u8; 4]),
}

impl StyleValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            StyleValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            StyleValue::Int(i) => Some(*i as f64),
            StyleValue::Float(f) => Some(*f as f64),
            StyleValue::Str(_) | StyleValue::Color(_) => None,
        }
    }

    pub fn tag(&self) -> u8 {
        match self {
            StyleValue::Bool(_) => TAG_BOOL,
            StyleValue::Int(_) => TAG_INT,
            StyleValue::Float(_) => TAG_FLOAT,
            StyleValue::Str(_) => TAG_STRING,
            StyleValue::Color(_) => TAG_COLOR,
        }
    }
}

/// The layout-relevant keys, with their GP8 type [观测] (654-key table).
pub const LAYOUT_KEYS: &[(&str, u8, &str)] = &[
    ("Global/rhythmPower", TAG_FLOAT, "spacing exponent rp (default 0.5 = sqrt)"),
    ("Global/spaceSizeMM", TAG_FLOAT, "one staff space in mm (1.5)"),
    ("Global/spaceSizePixel", TAG_INT, "one staff space in px (5)"),
    (
        "System/marginBeforeFirstNote",
        TAG_FLOAT,
        "bar head padding before the first note",
    ),
    (
        "System/marginMinimalBeforeFirstNote",
        TAG_FLOAT,
        "minimal variant of the above",
    ),
    (
        "System/marginAfterLastNote",
        TAG_FLOAT,
        "right padding after the last note",
    ),
    (
        "Global/horizontalSpacingRhythmicProportionRate",
        TAG_FLOAT,
        "rhythmic proportion compression rate",
    ),
];

/// A parsed `BinaryStylesheet`.
#[derive(Clone, Debug, Default)]
pub struct StyleSheet {
    entries: Vec<(String, StyleValue)>,
    by_key: BTreeMap<String, usize>,
}

impl StyleSheet {
    pub fn parse(blob: &[u8]) -> Result<StyleSheet> {
        if blob.len() < 4 {
            bail!("BinaryStylesheet too short ({} bytes)", blob.len());
        }
        let count = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
        let mut pos = 4usize;
        let mut entries: Vec<(String, StyleValue)> = Vec::with_capacity(count.min(4096));
        let mut by_key = BTreeMap::new();
        for n in 0..count {
            if pos >= blob.len() {
                bail!("BinaryStylesheet truncated at entry {n}: key length missing");
            }
            let klen = blob[pos] as usize;
            pos += 1;
            if pos + klen > blob.len() {
                bail!("BinaryStylesheet truncated at entry {n}: key bytes missing");
            }
            // Latin-1 on the Python side; every corpus key is plain ASCII.
            let key = String::from_utf8_lossy(&blob[pos..pos + klen]).into_owned();
            pos += klen;
            if pos >= blob.len() {
                bail!("BinaryStylesheet truncated at entry {n}: tag missing");
            }
            let tag = blob[pos];
            pos += 1;
            let (value, next) = decode_payload(blob, tag, pos)?;
            pos = next;
            by_key.insert(key.clone(), entries.len());
            entries.push((key, value));
        }
        if pos != blob.len() {
            bail!(
                "BinaryStylesheet has {} trailing byte(s) after {count} entries",
                blob.len() - pos
            );
        }
        Ok(StyleSheet { entries, by_key })
    }

    pub fn get(&self, key: &str) -> Option<&StyleValue> {
        self.by_key.get(key).map(|i| &self.entries[*i].1)
    }

    pub fn f64(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(StyleValue::as_f64)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries.iter().map(|(k, _)| k.as_str())
    }

    pub fn entries(&self) -> &[(String, StyleValue)] {
        &self.entries
    }

    /// `Global/rhythmPower`, falling back to 0.5 [观测].
    pub fn rhythm_power(&self) -> f64 {
        self.f64("Global/rhythmPower").unwrap_or(DEFAULT_RHYTHM_POWER)
    }

    pub fn space_size_mm(&self) -> f64 {
        self.f64("Global/spaceSizeMM").unwrap_or(DEFAULT_SPACE_SIZE_MM)
    }

    pub fn space_size_pixel(&self) -> f64 {
        self.f64("Global/spaceSizePixel").unwrap_or(DEFAULT_SPACE_SIZE_PIXEL)
    }

    /// Re-serialise in the order the entries were parsed (the Python
    /// `encode_stylesheet(sheet)` round-trip property).
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.entries.len() > u32::MAX as usize {
            bail!("too many stylesheet entries");
        }
        let mut out = Vec::with_capacity(4 + self.entries.len() * 16);
        out.extend_from_slice(&(self.entries.len() as u32).to_be_bytes());
        for (key, value) in &self.entries {
            let bytes = key.as_bytes();
            if bytes.len() > 255 {
                bail!("stylesheet key too long: {key:?}");
            }
            out.push(bytes.len() as u8);
            out.extend_from_slice(bytes);
            out.push(value.tag());
            encode_payload(&mut out, value)?;
        }
        Ok(out)
    }
}

fn decode_payload(blob: &[u8], tag: u8, pos: usize) -> Result<(StyleValue, usize)> {
    let short = || -> anyhow::Error {
        anyhow!("BinaryStylesheet payload truncated (tag 0x{tag:02x} at {pos})")
    };
    match tag {
        TAG_BOOL => {
            if pos + 1 > blob.len() {
                return Err(short());
            }
            Ok((StyleValue::Bool(blob[pos] != 0), pos + 1))
        }
        TAG_INT => {
            if pos + 4 > blob.len() {
                return Err(short());
            }
            Ok((
                StyleValue::Int(u32::from_be_bytes([
                    blob[pos],
                    blob[pos + 1],
                    blob[pos + 2],
                    blob[pos + 3],
                ])),
                pos + 4,
            ))
        }
        TAG_FLOAT => {
            if pos + 4 > blob.len() {
                return Err(short());
            }
            Ok((
                StyleValue::Float(f32::from_be_bytes([
                    blob[pos],
                    blob[pos + 1],
                    blob[pos + 2],
                    blob[pos + 3],
                ])),
                pos + 4,
            ))
        }
        TAG_COLOR => {
            if pos + 4 > blob.len() {
                return Err(short());
            }
            let mut c = [0u8; 4];
            c.copy_from_slice(&blob[pos..pos + 4]);
            Ok((StyleValue::Color(c), pos + 4))
        }
        TAG_STRING => {
            if pos + 2 > blob.len() {
                return Err(short());
            }
            let n = u16::from_be_bytes([blob[pos], blob[pos + 1]]) as usize;
            if pos + 2 + n > blob.len() {
                return Err(short());
            }
            let s = String::from_utf8_lossy(&blob[pos + 2..pos + 2 + n]).into_owned();
            Ok((StyleValue::Str(s), pos + 2 + n))
        }
        other => Err(anyhow!("unknown style value tag 0x{other:02x} at offset {pos}")),
    }
}

fn encode_payload(out: &mut Vec<u8>, value: &StyleValue) -> Result<()> {
    match value {
        StyleValue::Bool(b) => out.push(u8::from(*b)),
        StyleValue::Int(i) => out.extend_from_slice(&i.to_be_bytes()),
        StyleValue::Float(f) => out.extend_from_slice(&f.to_bits().to_be_bytes()),
        StyleValue::Color(c) => out.extend_from_slice(c),
        StyleValue::Str(s) => {
            let raw = s.as_bytes();
            if raw.len() > u16::MAX as usize {
                bail!("stylesheet string too long for a u16 length prefix");
            }
            out.extend_from_slice(&(raw.len() as u16).to_be_bytes());
            out.extend_from_slice(raw);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny table with one entry of every tag.
    fn sample() -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(&5u32.to_be_bytes());
        for (key, value) in [
            ("Global/rhythmPower", StyleValue::Float(0.5)),
            ("Global/spaceSizePixel", StyleValue::Int(5)),
            ("Global/foo", StyleValue::Bool(true)),
            ("Global/bar", StyleValue::Str("%PAGE%".into())),
            ("Global/colour", StyleValue::Color([1, 2, 3, 0xff])),
        ] {
            blob.push(key.len() as u8);
            blob.extend_from_slice(key.as_bytes());
            blob.push(value.tag());
            encode_payload(&mut blob, &value).unwrap();
        }
        blob
    }

    #[test]
    fn parse_all_tags_and_round_trip() {
        let blob = sample();
        let sheet = StyleSheet::parse(&blob).unwrap();
        assert_eq!(sheet.len(), 5);
        assert_eq!(sheet.rhythm_power(), 0.5);
        assert_eq!(sheet.space_size_pixel(), 5.0);
        assert_eq!(sheet.space_size_mm(), DEFAULT_SPACE_SIZE_MM);
        assert!(matches!(sheet.get("Global/colour"), Some(StyleValue::Color(c)) if c[3] == 0xff));
        assert_eq!(sheet.encode().unwrap(), blob);
    }

    #[test]
    fn an_empty_table_falls_back_to_defaults() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&0u32.to_be_bytes());
        let sheet = StyleSheet::parse(&blob).unwrap();
        assert!(sheet.is_empty());
        assert_eq!(sheet.rhythm_power(), DEFAULT_RHYTHM_POWER);
        assert_eq!(sheet.f64("nope"), None);
    }

    #[test]
    fn truncation_is_an_error_not_a_panic() {
        let blob = sample();
        for cut in [0usize, 3, 5, 12, blob.len() - 1] {
            assert!(StyleSheet::parse(&blob[..cut]).is_err(), "cut at {cut} should fail");
        }
    }

    #[test]
    fn unknown_tag_is_an_error() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&1u32.to_be_bytes());
        blob.push(3);
        blob.extend_from_slice(b"a/b");
        blob.push(0x42);
        assert!(StyleSheet::parse(&blob).is_err());
    }
}
