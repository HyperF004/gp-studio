use super::*;
use std::sync::Arc;

#[derive(Clone)]
pub struct BarClip {
    pub xml: Arc<dyn AsRef<[u8]> + Send + Sync>,
    pub start: usize,
    pub count: usize,
}

pub(super) fn repeat(source: &[u8], start: usize, count: usize, passes: u8) -> Result<Vec<u8>> {
    let index = span::index(source)?;
    let total = index.child_count("MasterBars");
    ensure!(
        count > 0 && count <= total.saturating_sub(start) && (1..=16).contains(&passes),
        "反复范围或次数无效"
    );
    let end = start + count - 1;
    let mut patch = Patch {
        source,
        index,
        edits: vec![],
    };
    let mut depth = 0usize;
    let mut existing = false;
    for i in 0..=end {
        let (a, b) = patch.index.child("MasterBars", i).unwrap();
        let mut m = xml::parse(&source[a..b])?;
        let flag = |k| {
            m.child("Repeat")
                .and_then(|e| e.attr(k))
                .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        };
        let (left, right) = (flag("start"), flag("end"));
        if i < start {
            depth = (depth + usize::from(left)).saturating_sub(usize::from(right));
            continue;
        }
        ensure!(
            (depth == 0 || passes == 1) && (!left || i == start) && (!right || i == end),
            "与已有反复重叠，请先选中完整反复段"
        );
        if i == start {
            existing = left;
        }
        if i == end {
            ensure!(
                existing == right && (passes > 1 || existing),
                "请选中完整反复段"
            );
        }
        if i != start && i != end {
            continue;
        }
        if passes == 1 {
            set(&mut m, "Repeat", "");
        } else {
            let rep = child(&mut m, "Repeat");
            attr(rep, "start", i == start);
            attr(rep, "end", i == end);
            if i == end {
                attr(rep, "count", passes)
            }
        }
        let mut text = String::new();
        encode(&m, &mut text);
        patch.edits.push((a, b, text));
    }
    patch.finish()
}

// Clone reachable objects from the snapshot, including rhythms, so later edits,
// deletion of the original measures and undo cannot invalidate the clipboard.
struct Copier<'a> {
    src: Patch<'a>,
    pools: std::collections::HashMap<&'static str, (Id, Vec<Element>)>,
}
impl Copier<'_> {
    fn copy(&mut self, pool: &'static str, old: Id) -> Result<Id> {
        if old < 0 {
            return Ok(old);
        }
        let mut el = self.src.get(pool, old)?;
        match pool {
            "Bars" => self.links(&mut el, "Voices")?,
            "Voices" => self.links(&mut el, "Beats")?,
            "Beats" => {
                self.links(&mut el, "Notes")?;
                if let Some(id) = el.child("Rhythm").and_then(|r| r.attr("ref")) {
                    let new = self.copy("Rhythms", id.parse()?)?;
                    attr(child(&mut el, "Rhythm"), "ref", new);
                }
            }
            _ => {}
        }
        let (last, items) = self.pools.get_mut(pool).unwrap();
        *last = last.checked_add(1).context("ID 超限")?;
        items.push(el);
        Ok(*last)
    }
    fn links(&mut self, el: &mut Element, pool: &'static str) -> Result<()> {
        let mut refs = ids(el, pool)?;
        if !refs.is_empty() {
            for id in &mut refs {
                *id = self.copy(pool, *id)?
            }
            list(el, pool, &refs);
        }
        Ok(())
    }
}

pub(super) fn paste(source: &[u8], target: usize, before: bool, clip: BarClip) -> Result<Vec<u8>> {
    use crate::structure::Edit;
    let xml = clip.xml.as_ref().as_ref();
    let index = span::index(xml)?;
    ensure!(
        (1..=MAX_INSERT_BARS).contains(&clip.count)
            && clip.count <= index.child_count("MasterBars").saturating_sub(clip.start),
        "复制范围无效"
    );
    let mut dst = Patch {
        source,
        index: span::index(source)?,
        edits: vec![],
    };
    let (a, b) = dst
        .index
        .child("MasterBars", target)
        .context("目标小节不存在")?;
    let slots = ids(&xml::parse(&source[a..b])?, "Bars")?.len();
    let at = if before { a } else { b };
    let mut copier = Copier {
        src: Patch {
            source: xml,
            index,
            edits: vec![],
        },
        pools: ["Bars", "Voices", "Beats", "Notes", "Rhythms"]
            .into_iter()
            .map(|pool| {
                (
                    pool,
                    (
                        dst.index.object_ids(pool).into_iter().max().unwrap_or(-1),
                        Vec::new(),
                    ),
                )
            })
            .collect(),
    };
    let mut text = String::new();
    for i in clip.start..clip.start + clip.count {
        let (a, b) = copier.src.index.child("MasterBars", i).unwrap();
        let mut m = xml::parse(&xml[a..b])?;
        ensure!(ids(&m, "Bars")?.len() == slots, "音轨数量不匹配");
        // Do not introduce dangling jumps or repeated playback boundaries.
        m.children.retain(|e| {
            !matches!(
                e.name.as_str(),
                "Repeat" | "AlternateEndings" | "Directions" | "Anacrusis"
            )
        });
        copier.links(&mut m, "Bars")?;
        encode(&m, &mut text);
    }
    dst.edits.push((at, at, text));
    for (pool, (_, items)) in copier.pools {
        if !items.is_empty() {
            dst.append_many(pool, items)?;
        }
    }
    let first = (target + usize::from(!before)) as i32;
    let mut edits = Vec::new();
    crate::migrate::automation_edits(
        source,
        &|i| {
            Some(if i >= first {
                i.saturating_add(clip.count as i32)
            } else {
                i
            })
        },
        &mut edits,
    )?;
    for edit in edits {
        let (at, len, with) = match edit {
            Edit::Replace { at, len, with } => (at, len, with),
            Edit::Insert { at, with } => (at, 0, with),
        };
        dst.edits.push((at, at + len, String::from_utf8(with)?));
    }
    dst.finish()
}

// A continuation inherits the meter and key, but not a repeat ending,
// a section title, a jump or other one-off instructions from the old final bar.
pub(super) fn extend(source: &[u8], t: Target) -> Result<Vec<u8>> {
    let doc = crate::GpifDocument::parse(source)?;
    let next = doc.master_bars.len();
    ensure!(
        t.measure.checked_add(1) == Some(next) && t.voice < 4,
        "请从乐谱末尾追加小节"
    );
    let mut xml = doc.insert_bar(source, next)?.0;
    let index = span::index(&xml)?;
    let (a, b) = index
        .child("MasterBars", next)
        .context("未找到追加的小节")?;
    let mut master = xml::parse(&xml[a..b])?;
    master
        .children
        .retain(|e| matches!(e.name.as_str(), "Time" | "Key" | "Bars" | "TripletFeel"));
    for tag in ["Time", "Key"] {
        if master.child(tag).is_none() {
            for i in (0..next).rev() {
                let (x, y) = index.child("MasterBars", i).context("小节不存在")?;
                if let Some(value) = xml::parse(&xml[x..y])?.child(tag) {
                    master.children.insert(0, value.clone());
                    break;
                }
            }
        }
    }
    let mut text = String::new();
    encode(&master, &mut text);
    xml.splice(a..b, text.bytes());
    // GPIF voices are sequential. Keep earlier voices silent when continuing
    // in a secondary voice so the next note can be entered on the same voice.
    for voice in 0..t.voice {
        xml = edit(
            &xml,
            Target {
                measure: next,
                beat: 0,
                voice,
                ..t
            },
            Change::Rest,
        )?;
    }
    Ok(xml)
}
