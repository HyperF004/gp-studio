use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrackSource {
    Strings { program: u8, strings: usize },
    Existing(usize),
}

impl TrackSource {
    pub fn tuning(self) -> Option<&'static [i32]> {
        match self {
            Self::Strings {
                program: 24..=30,
                strings: 6,
            } => Some(&[40, 45, 50, 55, 59, 64]),
            Self::Strings {
                program: 27..=30,
                strings: 7,
            } => Some(&[35, 40, 45, 50, 55, 59, 64]),
            Self::Strings {
                program: 33..=34,
                strings: 4,
            } => Some(&[28, 33, 38, 43]),
            Self::Strings {
                program: 33..=34,
                strings: 5,
            } => Some(&[23, 28, 33, 38, 43]),
            _ => None,
        }
    }
}

fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 64 && !name.chars().any(char::is_control),
        "音轨名称应为 1 至 64 个可打印字符"
    );
    Ok(name)
}

pub(super) fn rename(source: &[u8], track: usize, name: &str) -> Result<Vec<u8>> {
    let name = valid_name(name)?;
    let mut patch = Patch {
        source,
        index: span::index(source)?,
        edits: vec![],
    };
    let (a, b) = patch.index.child("Tracks", track).context("找不到音轨")?;
    let mut tr = xml::parse(&source[a..b])?;
    set(&mut tr, "Name", name);
    set(
        &mut tr,
        "ShortName",
        &name.chars().take(8).collect::<String>(),
    );
    patch.store("Tracks", tr, true)?;
    patch.finish()
}

pub(super) fn add(source: &[u8], name: &str, instrument: TrackSource) -> Result<Vec<u8>> {
    let name = valid_name(name)?;
    let doc = crate::GpifDocument::parse(source)?;
    let (xml, report) = match instrument {
        TrackSource::Existing(i) => doc.insert_track(source, Some(i))?,
        TrackSource::Strings { .. } => doc.insert_default_track(source)?,
    };
    let id = report.new_track_id.context("缺少新音轨 ID")?;
    configure(
        &xml,
        name,
        instrument,
        id,
        doc.tracks.len(),
        report.new_bar_ids,
    )
}

pub(super) fn configure(
    xml: &[u8],
    name: &str,
    instrument: TrackSource,
    id: Id,
    slot: usize,
    bars: Vec<Id>,
) -> Result<Vec<u8>> {
    let name = valid_name(name)?;
    let mut patch = Patch {
        index: span::index(xml)?,
        source: xml,
        edits: Vec::new(),
    };
    let mut tr = patch.get("Tracks", id)?;
    set(&mut tr, "Name", name);
    set(
        &mut tr,
        "ShortName",
        &name.chars().take(8).collect::<String>(),
    );
    set(&mut tr, "PlaybackState", "Default");
    set(&mut tr, "Lyrics", "");
    // Keep the initial sound, not performance automation from the donor.
    if let Some(autos) = tr.children.iter_mut().find(|e| e.name == "Automations") {
        autos.children.retain(|v| {
            v.child_text_ref("Type") == Some("Sound")
                && v.child_text_ref("Bar") == Some("0")
                && v.child_text_ref("Position") == Some("0")
        });
    }
    let drum = tr
        .child("InstrumentSet")
        .and_then(|e| e.child_text_ref("Type"))
        .is_some_and(|v| v.eq_ignore_ascii_case("drumKit"))
        || tr
            .child("GeneralMidi")
            .and_then(|e| e.attr("table"))
            .is_some_and(|v| v.eq_ignore_ascii_case("Percussion"));

    let channel = if drum {
        9
    } else {
        [0, 2, 4, 6, 10, 12, 14][slot % 7]
    };
    let conn = child(&mut tr, "MidiConnection");
    set(conn, "Port", &(slot / 7).to_string());
    set(conn, "PrimaryChannel", &channel.to_string());
    set(
        conn,
        "SecondaryChannel",
        &(if drum { 9 } else { channel + 1 }).to_string(),
    );
    if let TrackSource::Strings { program, strings } = instrument {
        let pitches = instrument.tuning().context("无效弦数")?;
        let bass = program >= 32;
        let (kind, label) = match program {
            24 => ("nylonGuitar", "Nylon Guitar"),
            25 => ("steelGuitar", "Steel Guitar"),
            33 | 34 => ("electricBass", "Electric Bass"),
            _ => ("electricGuitar", "Electric Guitar"),
        };
        let set_el = child(&mut tr, "InstrumentSet");
        set(set_el, "Type", kind);
        set(set_el, "Name", label);
        set(
            &mut tr,
            "IconId",
            if bass {
                "4"
            } else if program >= 26 {
                "2"
            } else {
                "1"
            },
        );
        let staff = child(child(&mut tr, "Staves"), "Staff");
        set(
            property(staff, "PartialCapoStringFlags"),
            "Bitset",
            &"0".repeat(strings),
        );
        let tuning = property(staff, "Tuning");
        set(
            tuning,
            "Pitches",
            &pitches
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(" "),
        );
        set(tuning, "Instrument", if bass { "Bass" } else { "Guitar" });
        let gm = child(&mut tr, "GeneralMidi");
        attr(gm, "table", "Instrument");
        set(gm, "Program", &program.to_string());
        set(gm, "Port", &(slot / 7).to_string());
        set(gm, "PrimaryChannel", &channel.to_string());
        set(gm, "SecondaryChannel", &(channel + 1).to_string());
        let sound = child(child(&mut tr, "Sounds"), "Sound");
        set(child(sound, "MIDI"), "Program", &program.to_string());
        if program != 25 {
            set(sound, "RSE", "");
            set(sound, "Name", label);
            set(sound, "Label", label);
            set(sound, "Path", label);
            set(&mut tr, "Automations", "");
            set(&mut tr, "AudioEngineState", "MIDI");
        }
        if bass {
            for bar in bars {
                let mut el = patch.get("Bars", bar)?;
                set(&mut el, "Clef", "F4");
                patch.store("Bars", el, true)?;
            }
        }
    }
    patch.store("Tracks", tr, true)?;
    patch.finish()
}
