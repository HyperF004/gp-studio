//! Write a contiguous voice range, cloning only the affected paths through GPIF pools.
use super::*;

pub struct Note {
    pub string: usize,
    pub fret: i32,
    pub fingers: Fingers,
    pub slide: u8,
    pub bend: Option<[u16; 3]>,
    pub tie: bool,
}
pub struct Beat {
    pub notes: Vec<Note>,
    pub value: usize,
    pub dots: u8,
    pub tuplet: Option<(u8, u8)>,
    pub dynamic: String,
    pub text: String,
    pub lyrics: String,
}

pub fn prepare(
    source: &[u8],
    title: &str,
    name: &str,
    instrument: TrackSource,
    count: usize,
    time: (u8, u8),
) -> Result<Vec<u8>> {
    let index = span::index(source)?;
    let id = *index
        .object_ids("Tracks")
        .first()
        .context("Missing template track")?;
    let source = tracks::configure(source, name, instrument, id, 0, index.object_ids("Bars"))?;
    let index = span::index(&source)?;
    let mut p = Patch {
        source: &source,
        index,
        edits: vec![],
    };
    let (a, b) = p.index.container("Score").context("Missing score")?;
    let mut info = xml::parse(&source[a..b])?;
    set(&mut info, "Title", title);
    let mut buf = String::new();
    encode(&info, &mut buf);
    p.edits.push((a, b, buf));
    let (a, b) = p.index.child("MasterBars", 0).context("Missing bar")?;
    let mut master = xml::parse(&source[a..b])?;
    measure_tool(&mut master, Measure::Time(time.0, time.1))?;
    let mut masters = String::from("<MasterBars>");
    for _ in 0..count {
        encode(&master, &mut masters);
    }
    masters.push_str("</MasterBars>");
    let (a, b) = p.index.container("MasterBars").unwrap();
    p.edits.push((a, b, masters));
    prune(p.finish()?)
}

pub fn replace(
    source: &[u8],
    target: Target,
    opens: &[i32],
    offset: i32,
    measures: Vec<Vec<Beat>>,
) -> Result<Vec<u8>> {
    let mut p = Patch {
        source,
        index: span::index(source)?,
        edits: vec![],
    };
    let mut notes = Vec::<Element>::new();
    let mut rhythms = vec![];
    let mut beats = vec![];
    let mut voices = vec![];
    let mut bars = vec![];
    let mut masters = vec![];
    let mut pending = std::collections::BTreeMap::new();
    let next = |pool: &str| {
        p.index
            .object_ids(pool)
            .into_iter()
            .max()
            .unwrap_or(-1)
            .checked_add(1)
            .context("ID overflow")
    };
    let (note0, rhythm0, beat0, voice0, bar0) = (
        next("Notes")?,
        next("Rhythms")?,
        next("Beats")?,
        next("Voices")?,
        next("Bars")?,
    );
    let id = |base: Id, i: usize| base.checked_add(i as Id).context("ID overflow");
    for (i, events) in measures.into_iter().enumerate() {
        let (a, b) = p
            .index
            .child("MasterBars", target.measure + i)
            .context("Measure out of range")?;
        let mut master = xml::parse(&source[a..b])?;
        let mut refs = ids(&master, "Bars")?;
        let bar_ref = refs.get_mut(target.slot).context("No staff")?;
        let mut bar = p.get("Bars", *bar_ref)?;
        ensure!(
            bar.child("SimileMark").is_none(),
            "Cannot replace a simile bar"
        );
        *bar_ref = id(bar0, i)?;
        list(&mut master, "Bars", &refs);
        masters.push((a, b, master));
        let mut lanes = ids(&bar, "Voices")?;
        lanes.resize(4, -1);
        let lane = lanes
            .iter()
            .enumerate()
            .filter(|(_, v)| **v >= 0)
            .nth(target.voice)
            .map(|(j, _)| j)
            .or_else(|| {
                (lanes.iter().filter(|v| **v >= 0).count() == target.voice)
                    .then(|| lanes.iter().rposition(|v| *v >= 0).map_or(0, |j| j + 1))
            })
            .context("Create voices in order")?;
        *lanes.get_mut(lane).context("No voice slot")? = id(voice0, i)?;
        list(&mut bar, "Voices", &lanes);
        bars.push(bar);
        let mut voice = node("Voice", "");
        let mut events_ids = vec![];
        for e in events {
            let mut beat = node("Beat", "");
            set(&mut beat, "Dynamic", &e.dynamic);
            if !e.text.is_empty() {
                beat_tool(&mut beat, BeatTool::Text(e.text));
            }
            if !e.lyrics.is_empty() {
                beat_tool(&mut beat, BeatTool::Lyrics(e.lyrics));
            }
            let mut r = node("Rhythm", "");
            set(
                &mut r,
                "NoteValue",
                VALUES.get(e.value).context("Invalid rhythm")?,
            );
            if e.dots > 0 {
                attr(child(&mut r, "AugmentationDot"), "count", e.dots);
            }
            if let Some((n, d)) = e.tuplet {
                let t = child(&mut r, "PrimaryTuplet");
                attr(t, "num", n);
                attr(t, "den", d);
            }
            attr(
                child(&mut beat, "Rhythm"),
                "ref",
                id(rhythm0, rhythms.len())?,
            );
            rhythms.push(r);
            let mut ns = vec![];
            let mut ties = std::collections::BTreeMap::new();
            let mut seen = std::collections::BTreeSet::new();
            for v in e.notes {
                ensure!(
                    seen.insert(v.string),
                    "Duplicate string in measure {}",
                    target.measure + i + 1
                );
                let mut n = node("Note", "");
                n.children.push(node("InstrumentArticulation", 0));
                set(property(&mut n, "String"), "String", &v.string.to_string());
                write_note(
                    &mut n,
                    v.fret,
                    *opens.get(v.string).context("Unknown string")?,
                    offset,
                    &v.fingers,
                )?;
                if v.slide != 0 {
                    mark(&mut n, Mark::Slide(v.slide))?;
                }
                if let Some([start, mid, end]) = v.bend {
                    mark(&mut n, Mark::Bend(100))?;
                    for (k, x) in [
                        ("BendOriginValue", start),
                        ("BendMiddleValue", mid),
                        ("BendDestinationValue", end),
                    ] {
                        set(property(&mut n, k), "Float", &x.to_string());
                    }
                }
                if let Some(fret) = pending.remove(&v.string) {
                    ensure!(
                        fret == v.fret && !v.fingers.muted,
                        "Invalid tie destination"
                    );
                    mark(&mut n, Mark::Tie(false, true))?;
                }
                if v.tie {
                    ensure!(!v.fingers.muted, "Muted tie");
                    ties.insert(v.string, v.fret);
                    mark(&mut n, Mark::Tie(true, true))?;
                }
                ns.push(id(note0, notes.len())?);
                notes.push(n);
            }
            ensure!(pending.is_empty(), "Tie needs same string on next beat");
            pending = ties;
            if !ns.is_empty() {
                list(&mut beat, "Notes", &ns);
            }
            events_ids.push(id(beat0, beats.len())?);
            beats.push(beat);
        }
        list(&mut voice, "Beats", &events_ids);
        voices.push(voice);
    }
    ensure!(pending.is_empty(), "Tie outside range");
    for (pool, items) in [
        ("Notes", notes),
        ("Rhythms", rhythms),
        ("Beats", beats),
        ("Voices", voices),
        ("Bars", bars),
    ] {
        if !items.is_empty() {
            p.append_many(pool, items)?;
        }
    }
    for (a, b, m) in masters {
        let mut buf = String::new();
        encode(&m, &mut buf);
        p.edits.push((a, b, buf));
    }
    prune(p.finish()?)
}

// Shared bars, voices, beats and notes must survive as long as another path uses them.
fn prune(source: Vec<u8>) -> Result<Vec<u8>> {
    let doc = crate::GpifDocument::parse(&source)?;
    let (bars, voices, beats, notes) = crate::fingerprint::orphaned(&doc);
    let mut p = Patch {
        source: &source,
        index: span::index(&source)?,
        edits: vec![],
    };
    for (pool, ids) in [
        ("Bars", bars),
        ("Voices", voices),
        ("Beats", beats),
        ("Notes", notes),
    ] {
        for id in ids {
            p.remove(pool, id)?;
        }
    }
    p.finish()
}
