//! `.gp7bank` (`AMARCHIVE`) container and `Samples.xml` model.
//!
//! The container layout follows the AMSoundFont `SoundFontV7` reader: a 25-byte
//! little-endian header, a record table of `(u64 offset, u32 size, NUL name)`,
//! then contiguous payloads beginning with `Samples.xml` and followed by Ogg
//! files. The XML parser walks the observed `SoundBank/SamplesTree/Node`
//! hierarchy; unknown elements and attributes are ignored.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::error::{Result, RseError};
use crate::ogg::SampleData;

const MAGIC: &[u8; 9] = b"AMARCHIVE";
const HEADER_SIZE: usize = 25;

/// Fixed 25-byte `AMARCHIVE` header. `version` is read but not enforced by AMAudio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankHeader {
    pub version: u32,
    pub entry_count: u32,
    pub table_size: u32,
    pub table_offset: u32,
}

/// One record of the archive table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankEntry {
    pub name: String,
    pub offset: u64,
    pub size: u32,
}

/// `<SoundBank>` attributes. `kind` is the XML `type` attribute; `tuning` is
/// the space-separated MIDI tuning list (empty for unpitched banks).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BankInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub tuning: Vec<i32>,
}

/// One articulation path (`Node@class` values from root to leaf) and its samples.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Group {
    pub path: Vec<String>,
    pub samples: Vec<Sample>,
}

/// One `<Sample>`: recorded pitch, string, dynamic token, option and waves.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sample {
    pub midi: i32,
    pub string: i32,
    pub dynamic: String,
    /// Optional explicit layer index attribute; absent from all 350 retail banks.
    pub dynamic_index: Option<u32>,
    pub option: String,
    pub waves: Vec<Wave>,
}

/// One `<Wave>` assignment of a pickup to an Ogg payload.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Wave {
    pub pickup: String,
    pub file: String,
    /// Raw XML `repitch` value in centitones (1/100 semitone); not yet scaled.
    pub repitch: f32,
    /// XML `gain` in dB; not yet converted to a linear multiplier.
    pub gain_db: f32,
    /// XML `ratio` when explicitly present; absent from the retail corpus.
    /// Consumed by the voice as a linear gain multiplier, never as playback rate.
    pub ratio: Option<f32>,
}

/// Parsed, fully-owned `.gp7bank` archive.
#[derive(Debug, Clone)]
pub struct Bank {
    pub header: BankHeader,
    pub info: BankInfo,
    pub groups: Vec<Group>,
    pub entries: Vec<BankEntry>,
    payloads: BTreeMap<String, (usize, usize)>,
    data: Vec<u8>,
}

impl Bank {
    /// Reads and parses a `.gp7bank` file into memory.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let data = fs::read(path)?;
        Self::from_bytes(data)
    }

    /// Parses an in-memory `.gp7bank` archive.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self> {
        if data.len() < HEADER_SIZE {
            return Err(RseError::InvalidBank(format!(
                "file is {} bytes, shorter than the 25-byte AMARCHIVE header",
                data.len()
            )));
        }
        if &data[..MAGIC.len()] != MAGIC {
            return Err(RseError::InvalidBank("magic is not AMARCHIVE".into()));
        }
        let header = BankHeader {
            version: u32_at(&data, 9)?,
            entry_count: u32_at(&data, 13)?,
            table_size: u32_at(&data, 17)?,
            table_offset: u32_at(&data, 21)?,
        };
        let table_start = usize::try_from(header.table_offset)
            .map_err(|_| RseError::InvalidBank("table offset overflows usize".into()))?;
        if table_start > data.len() {
            return Err(RseError::InvalidBank(format!(
                "record table offset {table_start} is past EOF ({})",
                data.len()
            )));
        }
        let table_end = table_start
            .checked_add(header.table_size as usize)
            .ok_or_else(|| RseError::InvalidBank("record table end overflows usize".into()))?;
        if table_end > data.len() {
            return Err(RseError::InvalidBank(format!(
                "record table ends at {table_end}, past EOF ({})",
                data.len()
            )));
        }

        let mut pos = table_start;
        let mut entries = Vec::with_capacity((header.entry_count as usize).min(4096));
        for _ in 0..header.entry_count {
            let fixed_end = pos
                .checked_add(12)
                .ok_or_else(|| RseError::InvalidBank("record position overflow".into()))?;
            let fixed = data.get(pos..fixed_end).ok_or_else(|| {
                RseError::InvalidBank("record table is shorter than entry_count".into())
            })?;
            let offset = u64::from_le_bytes([
                fixed[0], fixed[1], fixed[2], fixed[3], fixed[4], fixed[5], fixed[6], fixed[7],
            ]);
            let size = u32::from_le_bytes([fixed[8], fixed[9], fixed[10], fixed[11]]);
            pos = fixed_end;
            let nul = data[pos..]
                .iter()
                .position(|byte| *byte == 0)
                .ok_or_else(|| RseError::InvalidBank("unterminated record name".into()))?;
            let name = String::from_utf8_lossy(&data[pos..pos + nul]).into_owned();
            pos += nul + 1;

            let payload_start = usize::try_from(offset)
                .map_err(|_| RseError::InvalidBank(format!("payload offset for {name} overflows usize")))?;
            let payload_end = payload_start
                .checked_add(size as usize)
                .ok_or_else(|| RseError::InvalidBank(format!("payload end for {name} overflows usize")))?;
            if payload_end > data.len() {
                return Err(RseError::InvalidBank(format!(
                    "payload for {name} spans {payload_start}..{payload_end}, past EOF ({})",
                    data.len()
                )));
            }
            entries.push(BankEntry { name, offset, size });
        }

        let xml_entry = entries
            .iter()
            .find(|entry| entry.name == "Samples.xml")
            .ok_or_else(|| RseError::InvalidBank("archive has no Samples.xml entry".into()))?;
        let xml_start = xml_entry.offset as usize;
        let xml_end = xml_start + xml_entry.size as usize;
        let xml_text = std::str::from_utf8(&data[xml_start..xml_end])
            .map_err(|error| RseError::InvalidXml(format!("Samples.xml is not UTF-8: {error}")))?;
        let (info, groups) = parse_samples_xml(xml_text)?;

        let mut payloads = BTreeMap::new();
        for entry in &entries {
            let start = entry.offset as usize;
            payloads.insert(entry.name.clone(), (start, start + entry.size as usize));
        }
        Ok(Self { header, info, groups, entries, payloads, data })
    }

    /// Returns an archive payload by exact record name (typically an `.ogg` file).
    pub fn ogg_bytes(&self, file: &str) -> Option<&[u8]> {
        let &(start, end) = self.payloads.get(file)?;
        self.data.get(start..end)
    }

    /// Alias for [`Bank::ogg_bytes`] for callers that want a format-neutral name.
    pub fn payload(&self, name: &str) -> Option<&[u8]> {
        self.ogg_bytes(name)
    }

    /// Decodes one Ogg payload, including its Vorbis comments and `smpl`/`cue ` metadata.
    pub fn sample_data(&self, file: &str) -> Result<SampleData> {
        let bytes = self
            .ogg_bytes(file)
            .ok_or_else(|| RseError::MissingSample(file.to_owned()))?;
        SampleData::decode(bytes)
    }
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or_else(|| RseError::InvalidBank(format!("header field at {offset} is truncated")))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn parse_attrs(element: &BytesStart<'_>) -> Result<BTreeMap<String, String>> {
    let mut attrs = BTreeMap::new();
    for attribute in element.attributes() {
        let attribute = attribute
            .map_err(|error| RseError::InvalidXml(format!("malformed attribute: {error}")))?;
        let key = attribute.key.as_ref().to_owned();
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| RseError::InvalidXml(format!("invalid value for {key}: {error}")))?
            .into_owned();
        attrs.insert(key, value);
    }
    Ok(attrs)
}

fn tag_name(name: &str) -> Result<String> {
    Ok(name.to_owned())
}

fn parse_i32_attr(attrs: &BTreeMap<String, String>, owner: &str, key: &str) -> Result<i32> {
    let raw = attrs.get(key).ok_or_else(|| {
        RseError::InvalidXml(format!("<{owner}> is missing required attribute {key}"))
    })?;
    raw.trim().parse::<i32>().map_err(|error| {
        RseError::InvalidXml(format!("<{owner} {key}=\"{raw}\"> is not an i32: {error}"))
    })
}

fn parse_f32_attr(attrs: &BTreeMap<String, String>, owner: &str, key: &str, default: f32) -> Result<f32> {
    match attrs.get(key) {
        None => Ok(default),
        Some(raw) if raw.trim().is_empty() => Ok(default),
        Some(raw) => raw.trim().parse::<f32>().map_err(|error| {
            RseError::InvalidXml(format!("<{owner} {key}=\"{raw}\"> is not an f32: {error}"))
        }),
    }
}

fn parse_info(attrs: &BTreeMap<String, String>) -> Result<BankInfo> {
    let mut tuning = Vec::new();
    if let Some(raw) = attrs.get("tuning") {
        for token in raw.split_whitespace() {
            tuning.push(token.parse::<i32>().map_err(|error| {
                RseError::InvalidXml(format!("invalid SoundBank tuning token {token:?}: {error}"))
            })?);
        }
    }
    Ok(BankInfo {
        id: attrs.get("id").cloned().unwrap_or_default(),
        name: attrs.get("name").cloned().unwrap_or_default(),
        kind: attrs.get("type").cloned().unwrap_or_default(),
        tuning,
    })
}

fn parse_sample(attrs: &BTreeMap<String, String>) -> Result<Sample> {
    let dynamic_index_raw = attrs
        .get("dynamic_index")
        .or_else(|| attrs.get("dynamicIndex"))
        .or_else(|| attrs.get("dynamicindex"));
    let dynamic_index = match dynamic_index_raw.map(|raw| raw.trim()) {
        Some(raw) if !raw.is_empty() => Some(raw.parse::<u32>().map_err(|error| {
            RseError::InvalidXml(format!("invalid Sample dynamic_index {raw:?}: {error}"))
        })?),
        _ => None,
    };
    Ok(Sample {
        midi: parse_i32_attr(attrs, "Sample", "midi")?,
        string: parse_i32_attr(attrs, "Sample", "string")?,
        dynamic: attrs.get("dynamic").cloned().unwrap_or_default(),
        dynamic_index,
        option: attrs.get("option").cloned().unwrap_or_default(),
        waves: Vec::new(),
    })
}

fn parse_wave(attrs: &BTreeMap<String, String>) -> Result<Wave> {
    let ratio = match attrs.get("ratio").map(|raw| raw.trim()) {
        Some(raw) if !raw.is_empty() => Some(raw.parse::<f32>().map_err(|error| {
            RseError::InvalidXml(format!("invalid Wave ratio {raw:?}: {error}"))
        })?),
        _ => None,
    };
    Ok(Wave {
        pickup: attrs.get("pickup").cloned().unwrap_or_default(),
        file: attrs.get("file").cloned().unwrap_or_default(),
        repitch: parse_f32_attr(attrs, "Wave", "repitch", 0.0)?,
        gain_db: parse_f32_attr(attrs, "Wave", "gain", 0.0)?,
        ratio,
    })
}

/// Parses the `SoundBank` XML subset used by the retail banks.
pub fn parse_samples_xml(xml: &str) -> Result<(BankInfo, Vec<Group>)> {
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let mut reader = Reader::from_str(xml);
    let mut info = BankInfo::default();
    let mut groups: Vec<Group> = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut node_has_class: Vec<bool> = Vec::new();
    let mut current_sample: Option<Sample> = None;

    loop {
        match reader
            .read_event()
            .map_err(|error| RseError::InvalidXml(error.to_string()))?
        {
            Event::Start(element) => {
                let name = tag_name(element.local_name().as_ref())?;
                match name.as_str() {
                    "SoundBank" => info = parse_info(&parse_attrs(&element)?)?,
                    "Node" => {
                        let attrs = parse_attrs(&element)?;
                        let class = attrs.get("class").filter(|value| !value.is_empty());
                        node_has_class.push(class.is_some());
                        if let Some(class) = class {
                            path.push(class.clone());
                        }
                    }
                    "Samples" => groups.push(Group { path: path.clone(), samples: Vec::new() }),
                    "Sample" => current_sample = Some(parse_sample(&parse_attrs(&element)?)?),
                    "Wave" => {
                        let wave = parse_wave(&parse_attrs(&element)?)?;
                        let sample = current_sample.as_mut().ok_or_else(|| {
                            RseError::InvalidXml("<Wave> appears outside a <Sample>".into())
                        })?;
                        sample.waves.push(wave);
                    }
                    _ => {}
                }
            }
            Event::Empty(element) => {
                let name = tag_name(element.local_name().as_ref())?;
                match name.as_str() {
                    "SoundBank" => info = parse_info(&parse_attrs(&element)?)?,
                    "Samples" => groups.push(Group { path: path.clone(), samples: Vec::new() }),
                    "Sample" => {
                        let sample = parse_sample(&parse_attrs(&element)?)?;
                        let group = groups.last_mut().ok_or_else(|| {
                            RseError::InvalidXml("<Sample> appears outside <Samples>".into())
                        })?;
                        group.samples.push(sample);
                    }
                    "Wave" => {
                        let wave = parse_wave(&parse_attrs(&element)?)?;
                        let sample = current_sample.as_mut().ok_or_else(|| {
                            RseError::InvalidXml("<Wave> appears outside a <Sample>".into())
                        })?;
                        sample.waves.push(wave);
                    }
                    _ => {}
                }
            }
            Event::End(element) => {
                let name = tag_name(element.local_name().as_ref())?;
                match name.as_str() {
                    "Node" => {
                        if node_has_class.pop() == Some(true) {
                            path.pop();
                        }
                    }
                    "Sample" => {
                        let sample = current_sample.take().ok_or_else(|| {
                            RseError::InvalidXml("unexpected </Sample>".into())
                        })?;
                        let group = groups.last_mut().ok_or_else(|| {
                            RseError::InvalidXml("</Sample> appears outside <Samples>".into())
                        })?;
                        group.samples.push(sample);
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if current_sample.is_some() {
        return Err(RseError::InvalidXml("unterminated <Sample>".into()));
    }
    Ok((info, groups))
}
