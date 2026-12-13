//! A small XML DOM built on `quick-xml`.
//!
//! The acceptance oracle (`analysis/tools/gpif_oracle.py`) uses Python's
//! `xml.etree.ElementTree`, so this module deliberately reproduces the two
//! ElementTree semantics the report depends on:
//!
//! * **`.text` stops at the first child element.** `Element::text` is the
//!   concatenation of every character-data run that appears *before* the first
//!   child element — exactly what `ElementTree.Element.text` returns. Text
//!   between/after child elements (ElementTree's `.tail`) is not retained,
//!   because nothing in the format or the report needs it.
//! * **CDATA and entity references are resolved transparently.** GPIF writes
//!   every text field as `<Name><![CDATA[...]]></Name>` and the empty ones as
//!   `<Title><![CDATA[]]></Title>`, which must come back as `""`. quick-xml
//!   splits such content into `Event::CData` (and, for plain text, into
//!   `Event::Text` plus `Event::GeneralRef` for each `&...;`), so all three are
//!   concatenated here.
//!
//! Comments, the XML declaration and processing instructions are dropped, just
//! as the default ElementTree parser drops them.

use anyhow::{anyhow, Result};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// One XML element.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Element {
    /// Element (tag) name, without any namespace handling — GPIF has none.
    pub name: String,
    /// Attributes in document order, values already unescaped.
    pub attributes: Vec<(String, String)>,
    /// Character data before the first child element (`ElementTree.text`).
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    /// First attribute with this name, if any.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// First *direct* child with this tag (ElementTree `.find`).
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    /// All direct children with this tag, in document order.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// `elem.find(tag).text or ""`, and `None` when the child is absent
    /// (the oracle's `child_text`).
    pub fn child_text(&self, name: &str) -> Option<String> {
        self.child(name).map(|c| c.text.clone())
    }

    /// Like [`Element::child_text`] but borrowed.
    pub fn child_text_ref(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.as_str())
    }

    /// Direct children that carry no child elements, as `tag -> text`.
    pub fn scalar_fields(&self, skip: &[&str]) -> std::collections::BTreeMap<String, String> {
        self.children
            .iter()
            .filter(|c| c.children.is_empty() && !skip.contains(&c.name.as_str()))
            .map(|c| (c.name.clone(), c.text.clone()))
            .collect()
    }
}

/// Parse a whole GPIF document into a DOM, returning its root element.
pub fn parse(xml: &[u8]) -> Result<Element> {
    let mut reader = Reader::from_reader(xml);
    {
        let cfg = reader.config_mut();
        // Match ElementTree: no whitespace trimming, self-closing elements are
        // real elements, mismatched end tags are an error.
        cfg.check_end_names = true;
        cfg.expand_empty_elements = false;
        cfg.trim_text_start = false;
        cfg.trim_text_end = false;
    }

    let mut buf = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;

    loop {
        // `Event` borrows `buf` only, so `reader` stays free for the message.
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| anyhow!("XML error at byte {}: {e}", reader.buffer_position()))?;

        match event {
            Event::Start(e) => stack.push(element_from_start(&e)),
            Event::Empty(e) => {
                // `<AutoBrush />`, `<ScoreView id="0"/>`, `<Rhythm ref="0" />`:
                // a complete element that never goes on the stack.
                let el = element_from_start(&e);
                attach(&mut stack, &mut root, el)?;
            }
            Event::End(_) => {
                let el = stack
                    .pop()
                    .ok_or_else(|| anyhow!("unbalanced end tag in GPIF document"))?;
                attach(&mut stack, &mut root, el)?;
            }
            Event::Text(t) => {
                let s = t.xml10_content();
                push_text(&mut stack, &s);
            }
            Event::CData(c) => {
                let s = c.xml10_content();
                push_text(&mut stack, &s);
            }
            Event::GeneralRef(r) => {
                let s = resolve_reference(&r);
                push_text(&mut stack, &s);
            }
            Event::Eof => break,
            // Comments / declaration / PI / doctype carry no report data.
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
        buf.clear();
    }

    root.ok_or_else(|| anyhow!("GPIF document has no root element"))
}

fn element_from_start(e: &BytesStart<'_>) -> Element {
    let name = e.name().as_ref().to_string();
    let mut attributes = Vec::with_capacity(4);
    for attr in e.attributes() {
        let Ok(attr) = attr else { continue };
        let key = attr.key.as_ref().to_string();
        // Attribute values arrive escaped (`&amp;`); normalize them the way an
        // XML parser does, but never fail the whole parse on an entity that
        // ElementTree would also reject.
        let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
            Ok(v) => v.into_owned(),
            Err(_) => attr.value.to_string(),
        };
        attributes.push((key, value));
    }
    Element {
        name,
        attributes,
        text: String::new(),
        children: Vec::new(),
    }
}

fn attach(stack: &mut Vec<Element>, root: &mut Option<Element>, el: Element) -> Result<()> {
    match stack.last_mut() {
        Some(parent) => parent.children.push(el),
        None => {
            if root.is_some() {
                return Err(anyhow!("GPIF document has more than one root element"));
            }
            *root = Some(el);
        }
    }
    Ok(())
}

/// Append character data, but only while the element still has no children:
/// that is precisely ElementTree's `.text`.
fn push_text(stack: &mut [Element], text: &str) {
    if let Some(top) = stack.last_mut() {
        if top.children.is_empty() {
            top.text.push_str(text);
        }
    }
}

/// Resolve one `&...;` reference the way ElementTree does.
///
/// Character references (`&#49;`, `&#x31;`) and the five predefined entities are
/// resolved. An undefined entity is kept verbatim instead of failing the parse;
/// ElementTree would raise there, so such a document has no oracle output to
/// match anyway.
fn resolve_reference(r: &BytesRef<'_>) -> String {
    if let Ok(Some(ch)) = r.resolve_char_ref() {
        return ch.to_string();
    }
    match r.as_ref() {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "apos" => "'".to_string(),
        "quot" => "\"".to_string(),
        other => format!("&{other};"),
    }
}

/// Byte-level count of `<![CDATA[` occurrences (the oracle's `cdata_sections`).
pub fn count_cdata_sections(xml: &[u8]) -> usize {
    const NEEDLE: &[u8] = b"<![CDATA[";
    if xml.len() < NEEDLE.len() {
        return 0;
    }
    xml.windows(NEEDLE.len()).filter(|w| *w == NEEDLE).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdata_and_empty_cdata_are_text() {
        let el = parse(b"<A><T><![CDATA[]]></T><U><![CDATA[x<y & z]]></U></A>").unwrap();
        assert_eq!(el.child_text("T").as_deref(), Some(""));
        assert_eq!(el.child_text("U").as_deref(), Some("x<y & z"));
    }

    #[test]
    fn text_stops_at_first_child() {
        let el = parse(b"<A>head<B/>tail</A>").unwrap();
        assert_eq!(el.text, "head");
        assert_eq!(el.children.len(), 1);
    }

    #[test]
    fn entities_and_attributes() {
        let el = parse(br#"<A x="a&amp;b"><T>1 &lt; 2 &#65;</T></A>"#).unwrap();
        assert_eq!(el.attr("x"), Some("a&b"));
        assert_eq!(el.child_text("T").as_deref(), Some("1 < 2 A"));
    }

    #[test]
    fn comments_are_dropped_but_text_keeps_flowing() {
        let el = parse(b"<A><!-- c --><B>1</B></A>").unwrap();
        assert_eq!(el.children.len(), 1);
        assert_eq!(el.child_text("B").as_deref(), Some("1"));
    }

    #[test]
    fn cdata_count_is_byte_level() {
        assert_eq!(count_cdata_sections(b"<![CDATA[]]><![CDATA[a]]>"), 2);
        assert_eq!(count_cdata_sections(b"nope"), 0);
    }
}
