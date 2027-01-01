//! Byte spans for the elements a structural edit has to splice.
//!
//! edit.rs finds elements with the literal-anchor heuristics it needs for a
//! *single* note (a literal tag and id), and that is enough when the edit only
//! ever touches one object. Structural editing deletes and duplicates whole
//! elements, and a heuristic that quietly resolves to the wrong element of a
//! repeated name (the <Bars> id list inside a <MasterBar> instead of the <Bar>
//! container of the same name) would corrupt the document while still producing
//! parseable XML - exactly the failure mode the pool-count guard in edit.rs was
//! written to catch.
//!
//! So this module asks the XML tokenizer itself for the offsets. It is a second,
//! offset-recording pass over the same bytes (quick-xml reports the consumed
//! position after every event), which keeps the DOM in xml.rs untouched: adding
//! spans to crate::xml::Element would change its PartialEq and every test that
//! compares elements.
//!
//! The index is intentionally shallow. Only two levels are recorded, because those
//! are the only ones a structural edit rewrites:
//!
//! <GPIF>                          <- root, not recorded
//! <MasterBars>                    <- container span
//! <MasterBar>...</MasterBar>      <- child #0, #1, ... by position
//! <Bars>9 10 11</Bars>            <- NOT recorded: one level too deep
//! <Bars>                          <- container span (a different element!)
//! <Bar id="9">...</Bar>           <- child #0 + object span keyed by id
//!
//! Documenting that distinction here rather than at each call site is deliberate:
//! "the two <Bars> elements are different things" is the mistake that silently
//! loses half a score (see model.rs on MasterBar::bar_ids).

use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::model::Id;

/// A byte range [start, end) in the GPIF source.
pub type Span = (usize, usize);

/// Where every splice-relevant element lives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocSpans {
    /// Direct children of the root, first occurrence per tag (MasterBars, Bars, ...).
    containers: BTreeMap<String, Span>,
    /// Element children of a container, in document order.
    children: BTreeMap<String, Vec<Span>>,
    /// Element children of a container that carry an id, keyed by that id.
    objects: BTreeMap<String, BTreeMap<Id, Span>>,
}

impl DocSpans {
    /// Span of a top-level container.
    pub fn container(&self, tag: &str) -> Option<Span> {
        self.containers.get(tag).copied()
    }

    /// Span of the ordinal-th element child of a container.
    pub fn child(&self, container: &str, ordinal: usize) -> Option<Span> {
        self.children.get(container)?.get(ordinal).copied()
    }

    /// Every recorded child span of a container, in document order.
    pub fn children_of(&self, container: &str) -> &[Span] {
        self.children.get(container).map(Vec::as_slice).unwrap_or_default()
    }

    /// How many element children a container has.
    pub fn child_count(&self, container: &str) -> usize {
        self.children.get(container).map_or(0, Vec::len)
    }

    /// Span of the child of a container whose id attribute is id.
    pub fn object(&self, container: &str, id: Id) -> Option<Span> {
        self.objects.get(container)?.get(&id).copied()
    }

    /// All ids recorded under a container, ascending.
    pub fn object_ids(&self, container: &str) -> Vec<Id> {
        self.objects
            .get(container)
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The byte just before the span, when it is the newline that separates the
    /// element from its previous sibling. Deleting one child has to delete that
    /// newline too, or the container collects blank lines on every edit.
    pub fn leading_newline(&self, xml: &[u8], span: Span) -> Option<usize> {
        match span.0.checked_sub(1).map(|i| xml.get(i).copied()) {
            Some(Some(b'\n')) => Some(span.0 - 1),
            _ => None,
        }
    }

    /// Where a new child of a container should be appended: the offset of the
    /// newline that precedes the container close tag.
    ///
    /// Children are one per line, so inserting a newline plus the element at that
    /// offset puts the new child last while keeping the file shape.
    pub fn append_point(&self, xml: &[u8], container: &str) -> Result<usize> {
        let (start, end) = self
            .container(container)
            .ok_or_else(|| anyhow!("the document has no <{container}> container"))?;
        let close = format!("</{container}>");
        if end < start + close.len() || xml[end - close.len()..end] != *close.as_bytes() {
            return Err(anyhow!("<{container}> does not end with its close tag"));
        }
        let at = end - close.len();
        if at > start && xml[at - 1] == b'\n' {
            Ok(at - 1)
        } else {
            Ok(at)
        }
    }
}

/// One element seen while walking the document.
struct Frame {
    name: String,
    start: usize,
    id: Option<Id>,
    /// How many element children have been completed so far.
    ordinals: usize,
}

/// Record the spans of every container, its children, and their ids.
pub fn index(xml: &[u8]) -> Result<DocSpans> {
    index_with_lists(xml, |_,_| Ok(()))
}

/// Feed object references to the edit pass while scanning spans, avoiding a second DOM.
pub(crate) fn index_with_lists(xml:&[u8],mut list:impl FnMut(&str,&[u8])->Result<()>)->Result<DocSpans>{
    let mut reader = Reader::from_reader(xml);
    let mut spans = DocSpans::default();
    let mut stack: Vec<Frame> = Vec::new();
    let mut buf = Vec::new();

    loop {
        // The position *before* the event is the event own start offset: the
        // reader consumes a single slice, so this is a true byte offset.
        let at = reader.buffer_position() as usize;
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| anyhow!("XML error at byte {at}: {e}"))?;
        let end = reader.buffer_position() as usize;

        match event {
            Event::Start(e) => {
                let name = e.name().as_ref().to_string();
                stack.push(Frame { id: id_attribute(&e), name, start: at, ordinals: 0 });
            }
            Event::Empty(e) => {
                let name = e.name().as_ref().to_string();
                let id = id_attribute(&e);
                record(&mut spans, &mut stack, &name, id, (at, end));
            }
            Event::End(_) => {
                let frame = stack
                    .pop()
                    .ok_or_else(|| anyhow!("unbalanced end tag at byte {at}"))?;
                if stack.len()==3 && matches!((stack[2].name.as_str(), frame.name.as_str()),
                    ("MasterBar","Bars")|("Bar","Voices")|("Voice","Beats")|("Beat","Notes")){
                    list(&frame.name,&xml[frame.start..end])?;
                }
                record(&mut spans, &mut stack, &frame.name, frame.id, (frame.start, end));
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    if let Some(last) = stack.last() {
        return Err(anyhow!("the document ends inside <{}>", last.name));
    }
    Ok(spans)
}

/// File one completed element into the index, judged by how deep it is: root
/// children become containers, their children become children/objects.
fn record(spans: &mut DocSpans, stack: &mut [Frame], name: &str, id: Option<Id>, span: Span) {
    match stack.len() {
        // A direct child of the root: a container.
        1 => {
            spans.containers.entry(name.to_string()).or_insert(span);
        }
        // A child of a container: an addressable object.
        2 => {
            let parent = stack[1].name.clone();
            let ordinal = stack[1].ordinals;
            stack[1].ordinals += 1;
            let slot = spans.children.entry(parent.clone()).or_default();
            debug_assert_eq!(slot.len(), ordinal, "children must be recorded in order");
            slot.push(span);
            if let Some(id) = id {
                spans.objects.entry(parent).or_default().entry(id).or_insert(span);
            }
        }
        // Deeper elements (a MasterBar's <Bars> id list, a Track's <Staves>) are
        // not spliced by structural edits, and recording them would collide with
        // the containers of the same name.
        _ => {}
    }
}

fn id_attribute(e: &quick_xml::events::BytesStart<'_>) -> Option<Id> {
    for attr in e.attributes() {
        let Ok(attr) = attr else { continue };
        if attr.key.as_ref() == "id" {
            return attr.value.trim().parse::<Id>().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "<GPIF>\n<MasterBars>\n<MasterBar>\n<Bars>0 1</Bars>\n</MasterBar>\n<MasterBar>\n<Bars>2 3</Bars>\n</MasterBar>\n</MasterBars>\n<Bars>\n<Bar id=\"0\"><Voices>-1 -1 -1 -1</Voices></Bar>\n<Bar id=\"7\"><Voices>-1 -1 -1 -1</Voices></Bar>\n</Bars>\n</GPIF>";

    #[test]
    fn the_two_bars_elements_are_told_apart() {
        let spans = index(DOC.as_bytes()).unwrap();
        // The container is the top-level one, not the id list inside a MasterBar.
        let (cs, ce) = spans.container("Bars").unwrap();
        assert!(DOC[cs..ce].starts_with("<Bars>\n<Bar id=\"0\">"));
        assert!(DOC[cs..ce].ends_with("</Bars>"));
        assert_eq!(spans.child_count("Bars"), 2);
        assert_eq!(spans.child_count("MasterBars"), 2);
    }

    #[test]
    fn children_are_addressable_by_ordinal_and_by_id() {
        let spans = index(DOC.as_bytes()).unwrap();
        let first = spans.child("MasterBars", 0).unwrap();
        let text = &DOC[first.0..first.1];
        assert!(text.starts_with("<MasterBar>") && text.ends_with("</MasterBar>"));
        assert_eq!(text.matches("<MasterBar>").count(), 1);
        assert_eq!(spans.object_ids("Bars"), vec![0, 7]);
        let seven = spans.object("Bars", 7).unwrap();
        assert_eq!(DOC[seven.0..seven.1], *"<Bar id=\"7\"><Voices>-1 -1 -1 -1</Voices></Bar>");
        assert_eq!(spans.child("MasterBars", 5), None);
    }

    #[test]
    fn newline_helpers_agree_with_the_file_layout() {
        let spans = index(DOC.as_bytes()).unwrap();
        let second = spans.child("MasterBars", 1).unwrap();
        assert_eq!(spans.leading_newline(DOC.as_bytes(), second), Some(second.0 - 1));
        let at = spans.append_point(DOC.as_bytes(), "Bars").unwrap();
        assert_eq!(DOC.as_bytes()[at], b'\n');
        assert!(DOC[at..].starts_with("\n</Bars>"));
    }

    #[test]
    fn self_closing_elements_are_indexed_without_a_stack_push() {
        let xml = b"<GPIF>\n<ScoreViews>\n<ScoreView id=\"0\"/>\n<ScoreView id=\"1\"/>\n</ScoreViews>\n</GPIF>";
        let spans = index(xml).unwrap();
        assert_eq!(spans.child_count("ScoreViews"), 2);
        assert_eq!(spans.object_ids("ScoreViews"), vec![0, 1]);
    }
}
