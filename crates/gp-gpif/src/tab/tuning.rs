//! Retune one staff without changing fingerings or pitches on other tracks.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

type Ids = BTreeSet<Id>;

fn shift_note(n: &mut Element, old: &[i32], new: &[i32]) -> Result<bool> {
    let Some(s) = number(n, "String", "String") else {
        return Ok(false);
    };
    let i = s as usize;
    let delta = new.get(i).context("弦号超出调弦范围")? - old[i];
    if delta == 0 {
        return Ok(false);
    }
    if prop(n, "Midi").is_some() {
        let m = number(n, "Midi", "Number")
            .context("无效 MIDI 音高")?
            .saturating_add(delta);
        ensure!((0..=127).contains(&m), "调弦后音符超出 MIDI 音域");
        set(property(n, "Midi"), "Number", &m.to_string());
    }
    // Shift the two representations independently to preserve the original
    // transposition, capo and GP octave convention.
    for key in ["ConcertPitch", "TransposedPitch"] {
        if prop(n, key).is_none() {
            continue;
        }
        let p = child(property(n, key), "Pitch");
        let step = crate::edit::step_class(p.child_text_ref("Step").unwrap_or("").trim())
            .context("无效音名")?;
        let acc =
            crate::edit::accidental_offset(p.child_text_ref("Accidental").unwrap_or("").trim())
                .context("无效升降号")?;
        let octave = p
            .child_text_ref("Octave")
            .context("缺少八度")?
            .trim()
            .parse::<i32>()?;
        ensure!((-3..=14).contains(&octave), "无效八度");
        let pitch = Pitch::from_absolute(12 * octave + step + acc + delta, acc < 0);
        set(p, "Step", pitch.step);
        child(p, "Accidental").text = pitch.accidental.to_owned();
        set(p, "Octave", &pitch.octave.to_string());
    }
    Ok(true)
}

// Collect distinct paths once per pool, including GPIF objects reused by other staves.
fn children(patch: &Patch, parents: &Ids, pool: &str, field: &str) -> Result<Ids> {
    let mut out = Ids::new();
    for &id in parents {
        out.extend(
            ids(&patch.get(pool, id)?, field)?
                .into_iter()
                .filter(|i| *i >= 0),
        );
    }
    Ok(out)
}

pub(super) fn apply(source: &[u8], track: usize, slot: usize, pitches: &[i32]) -> Result<Vec<u8>> {
    ensure!(
        !pitches.is_empty() && pitches.iter().all(|n| (0..=127).contains(n)),
        "无效调弦"
    );
    let mut patch = Patch {
        source,
        index: span::index(source)?,
        edits: vec![],
    };
    let (a, b) = patch.index.child("Tracks", track).context("找不到音轨")?;
    let mut tr = xml::parse(&source[a..b])?;
    let staff = tr.child("Staves").and_then(|s| s.child("Staff"));
    let owner = if staff
        .and_then(|s| prop(s, "Tuning"))
        .and_then(|p| p.child_text_ref("Pitches"))
        .is_some_and(|s| !s.trim().is_empty())
    {
        child(child(&mut tr, "Staves"), "Staff")
    } else {
        &mut tr
    };
    let tuning = property(owner, "Tuning");
    let old: Vec<i32> = ids(tuning, "Pitches")?
        .into_iter()
        .map(i32::try_from)
        .collect::<Result<_, _>>()?;
    ensure!(
        old.len() == pitches.len() && old.iter().all(|n| (0..=127).contains(n)),
        "原调弦或弦数无效"
    );
    set(
        tuning,
        "Pitches",
        &pitches
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(" "),
    );
    set(tuning, "Label", "");
    patch.store("Tracks", tr, true)?;

    let mut paths = [Ids::new(), Ids::new()];
    for &(a, b) in patch.index.children_of("MasterBars") {
        let bars = ids(&xml::parse(&source[a..b])?, "Bars")?;
        ensure!(slot < bars.len(), "找不到目标谱表");
        for (i, id) in bars.into_iter().enumerate().filter(|(_, id)| *id >= 0) {
            paths[usize::from(i != slot)].insert(id);
        }
    }
    let mut levels = vec![paths];
    let pools = [
        ("Bars", "Voices"),
        ("Voices", "Beats"),
        ("Beats", "Notes"),
        ("Notes", ""),
    ];
    for &(pool, field) in &pools[..3] {
        let [ours, others] = levels.last().unwrap();
        levels.push([
            children(&patch, ours, pool, field)?,
            children(&patch, others, pool, field)?,
        ]);
    }

    // Only clone shared objects. Propagate their new IDs up to the first
    // private parent; batch each pool's inserts so allocated IDs stay unique.
    let mut remap = BTreeMap::new();
    for ((pool, field), [ours, others]) in pools.into_iter().zip(levels).rev() {
        let mut originals = vec![];
        let mut copies = vec![];
        for id in ours {
            let mut el = patch.get(pool, id)?;
            if pool == "Notes" {
                if !shift_note(&mut el, &old, pitches)? {
                    continue;
                }
            } else {
                let mut refs = ids(&el, field)?;
                if !refs.iter().any(|i| remap.contains_key(i)) {
                    continue;
                }
                for r in &mut refs {
                    if let Some(&new) = remap.get(r) {
                        *r = new
                    }
                }
                list(&mut el, field, &refs);
            }
            if others.contains(&id) {
                originals.push(id);
                copies.push(el);
            } else {
                patch.store(pool, el, true)?;
            }
        }
        if copies.is_empty() {
            break;
        }
        ensure!(pool != "Bars", "不同谱表共用了同一小节，无法独立调弦");
        remap = originals
            .into_iter()
            .zip(patch.append_many(pool, copies)?)
            .collect();
    }
    patch.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retune_isolates_shared_voices_and_keeps_capo_offset() {
        let src=br#"<GPIF><Tracks>
        <Track id="7"><Properties><Property name="Tuning"><Pitches>40</Pitches></Property></Properties></Track>
        <Track id="8"><Properties><Property name="Tuning"><Pitches>40</Pitches></Property></Properties></Track>
        </Tracks><MasterBars><MasterBar><Bars>0 1</Bars></MasterBar></MasterBars>
        <Bars><Bar id="0"><Voices>0</Voices></Bar><Bar id="1"><Voices>0</Voices></Bar></Bars>
        <Voices><Voice id="0"><Beats>0</Beats></Voice></Voices>
        <Beats><Beat id="0"><Notes>0</Notes></Beat></Beats>
        <Notes><Note id="0"><Properties>
        <Property name="String"><String>0</String></Property>
        <Property name="Fret"><Fret>0</Fret></Property>
        <Property name="Midi"><Number>42</Number></Property>
        <Property name="ConcertPitch"><Pitch><Step>F</Step><Accidental>#</Accidental><Octave>3</Octave></Pitch></Property>
        <Property name="TransposedPitch"><Pitch><Step>F</Step><Accidental>#</Accidental><Octave>4</Octave></Pitch></Property>
        </Properties></Note></Notes></GPIF>"#;
        let data = apply(src, 0, 0, &[38]).unwrap();
        let patch = Patch {
            source: &data,
            index: span::index(&data).unwrap(),
            edits: vec![],
        };
        for (bar, midi) in [(0, 40), (1, 42)] {
            let mut id = bar;
            for (pool, field) in [("Bars", "Voices"), ("Voices", "Beats"), ("Beats", "Notes")] {
                id = ids(&patch.get(pool, id).unwrap(), field).unwrap()[0];
            }
            let n = patch.get("Notes", id).unwrap();
            assert_eq!(number(&n, "Midi", "Number"), Some(midi));
            for (key, oct) in [("ConcertPitch", "3"), ("TransposedPitch", "4")] {
                let p = prop(&n, key).unwrap().child("Pitch").unwrap();
                assert_eq!(
                    p.child_text_ref("Step"),
                    Some(if bar == 0 { "E" } else { "F" })
                );
                assert_eq!(p.child_text_ref("Octave"), Some(oct));
            }
        }
        assert!(apply(src, 0, 0, &[127]).is_err());
    }
}
