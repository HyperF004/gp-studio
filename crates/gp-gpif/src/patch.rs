//! Surgical GPIF editing: byte-splicing, never re-serialisation.
//!
//! The hard-won rule of this project is that a GPIF document must never be
//! reparsed and rewritten as a whole. That was tried: `gp8-cli`'s `gp8edit.py`
//! round-tripped the document through `ElementTree`, which silently dropped all
//! 15 CDATA sections, and the next save in Guitar Pro **wiped the score metadata
//! and the embedded audio** (7,682,275 bytes → 69,226).
//!
//! So every edit here is a byte splice: locate the exact literal bytes of the
//! element, replace only its content, and copy everything else through
//! untouched. Attributes, whitespace, entity spellings, CDATA, element order and
//! anything else we do not understand survive because they are never touched.
//!
//! Two deliberate restrictions, both inherited from the reference implementation
//! these functions are byte-compatible with (`analysis/tools/gpif_write.py`,
//! which has been verified end-to-end against a live Guitar Pro 8):
//!
//! * text fields are searched only in the **first 512 bytes**. `<Title>` could
//!   plausibly also appear inside a rich-text header CDATA further down, and
//!   those must not be touched.
//! * a replacement value containing `]]>` is refused, because it would terminate
//!   the CDATA section early and corrupt the document.

use anyhow::{bail, Result};

/// Bytes of the document searched when locating a metadata element.
pub const DEFAULT_SEARCH_WINDOW: usize = 512;

/// The score metadata fields that can be rewritten, in the order the reference
/// implementation applies them. Order matters only for determinism.
pub const REWRITABLE_TEXT: [&str; 5] = ["Title", "SubTitle", "Artist", "Album", "Tabber"];

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Locate the literal byte range of `<tag>...</tag>`.
///
/// Returns `(start, end)` spanning the whole element. The match must lie entirely
/// within `window` bytes of the start, and the *leftmost* start wins — matching
/// `re.compile(rb"<tag>.*?</tag>", re.S).search(raw, 0, window)` exactly, which
/// is what makes this function byte-compatible with the Python writer.
pub fn find_element(raw: &[u8], tag: &str, window: usize, from: usize) -> Option<(usize, usize)> {
    let open = [b"<".as_slice(), tag.as_bytes(), b">".as_slice()].concat();
    let close = [b"</".as_slice(), tag.as_bytes(), b">".as_slice()].concat();
    let limit = window.min(raw.len());

    let mut i = from;
    while i + open.len() <= limit {
        if raw[i..i + open.len()] == open {
            // Non-greedy: the nearest closing tag after this opening one.
            let mut j = i + open.len();
            while j + close.len() <= limit {
                if raw[j..j + close.len()] == close {
                    return Some((i, j + close.len()));
                }
                j += 1;
            }
            // This opening tag has no close inside the window; the regex engine
            // would move on and try a later one, so do the same.
        }
        i += 1;
    }
    None
}

/// Replace `<tag>`'s content with `<![CDATA[value]]>`.
///
/// Whatever was between the tags is discarded and replaced by the CDATA form,
/// exactly as the reference implementation does.
pub fn set_cdata_element(raw: &[u8], tag: &str, value: &[u8]) -> Result<Vec<u8>> {
    let (start, end) = find_element(raw, tag, DEFAULT_SEARCH_WINDOW, 0).ok_or_else(|| {
        anyhow::anyhow!(
            "element <{tag}> not found within the first {DEFAULT_SEARCH_WINDOW} bytes of the \
             GPIF metadata block; refusing to guess"
        )
    })?;
    if contains(value, b"]]>") {
        bail!("value for <{tag}> contains \"]]>\", which would terminate the CDATA section early");
    }
    let mut out = Vec::with_capacity(raw.len() + value.len() + 32);
    out.extend_from_slice(&raw[..start]);
    out.extend_from_slice(format!("<{tag}><![CDATA[").as_bytes());
    out.extend_from_slice(value);
    out.extend_from_slice(format!("]]></{tag}>").as_bytes());
    out.extend_from_slice(&raw[end..]);
    Ok(out)
}

/// Apply every present field in [`REWRITABLE_TEXT`] order.
///
/// Returns the new document and the list of tags actually applied, in order.
pub fn apply_text_rewrites(
    xml: &[u8],
    rewrites: &[(&str, &[u8])],
) -> Result<(Vec<u8>, Vec<String>)> {
    let mut cur = xml.to_vec();
    let mut applied = Vec::new();
    for tag in REWRITABLE_TEXT {
        let Some((_, value)) = rewrites.iter().find(|(t, _)| *t == tag) else {
            continue;
        };
        cur = set_cdata_element(&cur, tag, value)?;
        applied.push(tag.to_string());
    }
    Ok((cur, applied))
}

/// A `<Property name="..">` field holding a single child element with the value,
/// e.g. `<Property name="Fret"><Fret>3</Fret></Property>`.
///
/// These are *not* CDATA, which is why they need a separate splice: only the
/// text between `<Fret>` and `</Fret>` changes.
pub struct PropertySpec {
    /// Value of the `name` attribute, e.g. `Fret`.
    pub name: &'static str,
    /// The child element carrying the value, e.g. `Fret`.
    pub child: &'static str,
}

/// The note-level properties worth rewriting, with the child element that holds
/// each value.
///
/// Read off real files, not guessed. `Божевілля двох.gp` carries six note
/// properties — `ConcertPitch`, `Fret`, `Midi`, `String`, `TransposedPitch`,
/// `Slide` — and the value-carrying child is **not** always named after the
/// property: `Midi`'s child is `<Number>`. The real byte form also has newlines
/// around the child:
///
/// ```text
/// <Property name="Fret">
/// <Fret>38</Fret>
/// </Property>
/// ```
///
/// which is why the search for the child is whitespace-tolerant rather than
/// assuming `<Property name="Fret"><Fret>`.
pub const REWRITABLE_PROPERTIES: [PropertySpec; 3] = [
    PropertySpec { name: "Fret", child: "Fret" },
    PropertySpec { name: "String", child: "String" },
    PropertySpec { name: "Midi", child: "Number" },
];

/// Replace the value inside the `n`-th occurrence of
/// `<Property name="NAME"><CHILD>old</CHILD></Property>`, starting the search at
/// byte offset `from`.
///
/// Returns the new document, the byte range that was replaced, and the offset
/// just past the rewritten property so a caller can walk a sequence of them.
///
/// The value is written as decimal ASCII, which is what Guitar Pro writes.
pub fn set_property_value(
    xml: &[u8],
    spec: &PropertySpec,
    occurrence: usize,
    value: i64,
    from: usize,
) -> Result<(Vec<u8>, usize, usize)> {
    let open = format!("<Property name=\"{}\">", spec.name);
    let child_open = format!("<{}>", spec.child);
    let child_close = format!("</{}>", spec.child);
    let prop_close = "</Property>";

    let mut search = from;
    let mut found = 0usize;
    loop {
        let Some(rel) = find_bytes(&xml[search..], open.as_bytes()) else {
            bail!(
                "no occurrence #{occurrence} of <Property name=\"{}\"> at or after byte {from}",
                spec.name
            );
        };
        let p = search + rel;
        let body_start = p + open.len();
        let Some(co_rel) = find_bytes(&xml[body_start..], child_open.as_bytes()) else {
            bail!("<Property name=\"{}\"> at {p} has no <{}> child", spec.name, spec.child);
        };
        let co = body_start + co_rel;
        let val_start = co + child_open.len();
        let Some(vc_rel) = find_bytes(&xml[val_start..], child_close.as_bytes()) else {
            bail!("<{}> at {co} is not closed", spec.child);
        };
        let val_end = val_start + vc_rel;
        let after_child = val_end + child_close.len();
        let Some(pc_rel) = find_bytes(&xml[after_child..], prop_close.as_bytes()) else {
            bail!("<Property name=\"{}\"> at {p} is not closed", spec.name);
        };
        let p_end = after_child + pc_rel + prop_close.len();

        if found == occurrence {
            let new_value = value.to_string();
            let mut out = Vec::with_capacity(xml.len() + new_value.len());
            out.extend_from_slice(&xml[..val_start]);
            out.extend_from_slice(new_value.as_bytes());
            out.extend_from_slice(&xml[val_end..]);
            return Ok((out, val_start, p_end));
        }
        found += 1;
        search = p_end;
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &[u8] =
        b"<?xml version=\"1.0\"?>\n<GPIF><Score><Title><![CDATA[old]]></Title>\
<Artist><![CDATA[a]]></Artist></Score><Notes><Note id=\"0\"><Properties>\
<Property name=\"Fret\"><Fret>3</Fret></Property></Properties></Note></Notes></GPIF>";

    #[test]
    fn replaces_cdata_content_only() {
        let out = set_cdata_element(DOC, "Title", b"new").unwrap();
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains("<Title><![CDATA[new]]></Title>"));
        assert!(text.contains("<![CDATA[a]]>"), "other fields untouched");
        assert_eq!(out.len(), DOC.len() - 3 + 3);
    }

    #[test]
    fn refuses_a_value_that_would_end_the_cdata_early() {
        let err = set_cdata_element(DOC, "Title", b"a]]>b").unwrap_err().to_string();
        assert!(err.contains("]]>"), "got: {err}");
    }

    #[test]
    fn refuses_a_missing_element_instead_of_guessing() {
        assert!(set_cdata_element(DOC, "Album", b"x").is_err());
    }

    #[test]
    fn a_tag_outside_the_window_is_not_found() {
        // Push the element past the window: it must not be touched.
        let mut doc = vec![b' '; DEFAULT_SEARCH_WINDOW];
        doc.extend_from_slice(b"<Title><![CDATA[far]]></Title>");
        assert!(set_cdata_element(&doc, "Title", b"x").is_err());
        assert!(find_element(&doc, "Title", DEFAULT_SEARCH_WINDOW, 0).is_none());
    }

    #[test]
    fn apply_order_follows_the_rewritable_list() {
        let (out, applied) = apply_text_rewrites(
            DOC,
            &[("Artist", b"b".as_slice()), ("Title", b"t".as_slice())],
        )
        .unwrap();
        // Title precedes Artist in REWRITABLE_TEXT, so it is applied first.
        assert_eq!(applied, vec!["Title".to_string(), "Artist".to_string()]);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("<Title><![CDATA[t]]></Title>"));
        assert!(text.contains("<Artist><![CDATA[b]]></Artist>"));
    }

    #[test]
    fn finds_the_leftmost_element_when_several_exist() {
        let doc = b"<A><Title><![CDATA[1]]></Title></A><B><Title><![CDATA[2]]></Title></B>";
        let (out, _) = apply_text_rewrites(doc, &[("Title", b"Z".as_slice())]).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("<![CDATA[Z]]></Title></A>"));
        assert!(text.contains("1") == false);
        assert!(text.contains("<Title><![CDATA[2]]></Title></B>"), "the later one survives");
    }

    #[test]
    fn rewrites_a_property_value() {
        let spec = PropertySpec { name: "Fret", child: "Fret" };
        let (out, start, end) = set_property_value(DOC, &spec, 0, 14, 0).unwrap();
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains("<Property name=\"Fret\"><Fret>14</Fret></Property>"));
        assert!(out.len() == DOC.len() + 1, "3 -> 14 adds one byte");
        assert_eq!(&out[start..start + 2], b"14");
        assert!(end <= out.len());
    }

    #[test]
    fn property_occurrence_index_selects_the_right_one() {
        let doc = b"<P1><Property name=\"Fret\"><Fret>1</Fret></Property>\
<P2><Property name=\"Fret\"><Fret>2</Fret></Property>";
        let spec = PropertySpec { name: "Fret", child: "Fret" };
        let (out, _, _) = set_property_value(doc, &spec, 1, 9, 0).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("<Fret>1</Fret>"), "first stays");
        assert!(text.contains("<Fret>9</Fret>"), "second replaced");
    }
}
