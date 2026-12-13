//! Reader for the ZIP container that `.gp` really is.
//!
//! Guitar Pro's `.gp` looks like an ordinary ZIP, but six of its properties
//! differ from what a naive reader (or any ordinary ZIP writer) produces. They
//! were established by byte-level diffing, not by reading APPNOTE.TXT, and the
//! tests in `tests/gp_samples.rs` assert every one of them against real files:
//!
//! | # | Property | Value | A normal writer gives |
//! |---|---|---|---|
//! | 1 | compression method | file entries **8 (deflate)**, directory entries **0 (store)** | same |
//! | 2 | `version made by` | high byte `create_system = 3` (unix), low byte `create_version = 0` | 0x031E-ish |
//! | 3 | general purpose flag | file entries **`0x0008`** (data descriptor), directory entries `0x0000` | often 0x0800 (UTF-8 names) |
//! | 4 | DOS time/date | **all zero** | real timestamp |
//! | 5 | data descriptor field order | **`crc32, uncompressed, compressed`** — the *reverse* of APPNOTE 4.3.9.2 | `crc32, compressed, uncompressed` |
//! | 6 | deflate parameters | **level 6, raw** (windowBits −15) reproduces the original compressed size exactly | zlib wrapper / default level |
//!
//! Because of #5 the descriptor cannot be parsed by trusting the spec: both
//! field orders are tried and the one that agrees with the central directory
//! wins. That makes the reader self-validating on files we have never seen.

use std::io::Read;

use anyhow::{bail, Context, Result};
use flate2::read::DeflateDecoder;

pub const SIG_EOCD: u32 = 0x0605_4b50;
pub const SIG_CENTRAL: u32 = 0x0201_4b50;
pub const SIG_LOCAL: u32 = 0x0403_4b50;
pub const SIG_DESCRIPTOR: u32 = 0x0807_4b50;

/// Field order actually used by the 12-byte data descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescriptorOrder {
    /// `crc32, compressed_size, uncompressed_size` — APPNOTE 4.3.9.2.
    Spec,
    /// `crc32, uncompressed_size, compressed_size` — what Guitar Pro writes.
    GuitarPro,
    /// The two orders are numerically identical because the entry is stored
    /// with `compressed_size == uncompressed_size`, so no conclusion is
    /// possible. Several tiny entries (`LayoutConfiguration`, the stylesheets)
    /// are like this — do not read it as a counterexample.
    Ambiguous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataDescriptor {
    pub crc32: u32,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub order: DescriptorOrder,
    /// The optional `0x08074b50` signature. Guitar Pro does not emit it.
    pub has_signature: bool,
}

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub index: usize,
    pub name: String,
    pub version_made_by: u16,
    pub version_needed: u16,
    pub flags: u16,
    pub method: u16,
    pub mod_time: u16,
    pub mod_date: u16,
    pub crc32: u32,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub local_header_offset: u32,
    pub central_extra: Vec<u8>,
    pub local_extra: Vec<u8>,
    /// Absolute offset of the compressed payload inside the file.
    pub data_offset: usize,
    pub descriptor: Option<DataDescriptor>,
    pub local_crc32: u32,
    pub local_compressed_size: u32,
    pub local_uncompressed_size: u32,

    // ---- central directory fields the reader does not interpret but a writer
    // must reproduce. Capturing them is what lets `rebuild` be byte-exact
    // without needing to know what any of them mean.
    pub disk_number_start: u16,
    pub internal_attributes: u16,
    pub external_attributes: u32,
    pub comment: Vec<u8>,

    // ---- local header's own copies. These are normally identical to the
    // central ones, but nothing guarantees it, so they are captured separately.
    pub local_version_needed: u16,
    pub local_flags: u16,
    pub local_method: u16,
    pub local_mod_time: u16,
    pub local_mod_date: u16,

    /// Length of the local header including its name and extra fields.
    pub local_header_size: usize,

    /// Raw name bytes as they appear in the central directory and in the local
    /// header. Kept separately from `name` because flag `0x0800` is never set,
    /// so the encoding is not declared and a lossy UTF-8 round-trip would not
    /// be faithful.
    pub central_name_bytes: Vec<u8>,
    pub local_name_bytes: Vec<u8>,
}

impl ZipEntry {
    pub fn is_directory(&self) -> bool {
        self.name.ends_with('/')
    }

    /// `create_system` lives in the high byte of `version made by`.
    pub fn create_system(&self) -> u8 {
        (self.version_made_by >> 8) as u8
    }

    pub fn create_version(&self) -> u8 {
        (self.version_made_by & 0xff) as u8
    }

    pub fn has_data_descriptor(&self) -> bool {
        self.flags & 0x0008 != 0
    }

    /// True when the local header zeroed the sizes and we had to fall back to
    /// the central directory — exactly what flag `0x0008` implies.
    pub fn local_sizes_are_zero(&self) -> bool {
        self.local_crc32 == 0 && self.local_compressed_size == 0 && self.local_uncompressed_size == 0
    }

    /// Absolute offset just past the compressed payload.
    pub fn payload_end(&self) -> usize {
        self.data_offset + self.compressed_size as usize
    }
}

#[derive(Debug, Clone)]
pub struct ZipArchive {
    pub entries: Vec<ZipEntry>,
    pub comment: Vec<u8>,
    /// Offset of the end-of-central-directory record.
    pub eocd_offset: usize,
    pub central_directory_offset: usize,
    /// Total size of the central directory, as recorded in the EOCD.
    pub central_directory_size: usize,
    /// Entry counts / disk numbers from the EOCD, which need not agree with the
    /// number of entries actually parsed. Keep them so a rebuild is faithful.
    pub eocd_disk_number: u16,
    pub eocd_cd_start_disk: u16,
    pub eocd_entries_this_disk: u16,
    pub eocd_total_entries: u16,
    /// Bytes between the end of the central directory and the EOCD. Should be
    /// empty, but preserving whatever is there costs nothing.
    pub trailer: Vec<u8>,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn find_eocd(b: &[u8]) -> Result<usize> {
    if b.len() < 22 {
        bail!("file is smaller than an end-of-central-directory record");
    }
    // The record is at the end minus the archive comment (max 65535), and we
    // scan backwards because a comment may itself contain the signature.
    let start = b.len().saturating_sub(22 + 0xffff);
    let mut i = b.len() - 22;
    loop {
        if u32le(b, i) == SIG_EOCD {
            let name_len = u16le(b, i + 20) as usize;
            if i + 22 + name_len == b.len() {
                return Ok(i);
            }
        }
        if i == start {
            bail!("no end-of-central-directory record found");
        }
        i -= 1;
    }
}

impl ZipArchive {
    pub fn parse(data: &[u8]) -> Result<(Self, Vec<u8>)> {
        let eocd = find_eocd(data)?;
        let comment_len = u16le(data, eocd + 20) as usize;
        let comment = data[eocd + 22..eocd + 22 + comment_len].to_vec();
        let count = u16le(data, eocd + 10) as usize;
        let cd_size = u32le(data, eocd + 12) as usize;
        let cd_offset = u32le(data, eocd + 16) as usize;
        if cd_offset + cd_size > data.len() {
            bail!("central directory runs past end of file");
        }

        let mut entries = Vec::with_capacity(count);
        let mut p = cd_offset;
        for index in 0..count {
            if p + 46 > data.len() {
                bail!("central directory entry {index} is truncated");
            }
            if u32le(data, p) != SIG_CENTRAL {
                bail!("bad central directory signature at {p:#x}");
            }
            let version_made_by = u16le(data, p + 4);
            let version_needed = u16le(data, p + 6);
            let flags = u16le(data, p + 8);
            let method = u16le(data, p + 10);
            let mod_time = u16le(data, p + 12);
            let mod_date = u16le(data, p + 14);
            let crc32 = u32le(data, p + 16);
            let compressed_size = u32le(data, p + 20);
            let uncompressed_size = u32le(data, p + 24);
            let name_len = u16le(data, p + 28) as usize;
            let extra_len = u16le(data, p + 30) as usize;
            let cmt_len = u16le(data, p + 32) as usize;
            let disk_number_start = u16le(data, p + 34);
            let internal_attributes = u16le(data, p + 36);
            let external_attributes = u32le(data, p + 38);
            let local_header_offset = u32le(data, p + 42);

            let name_bytes = &data[p + 46..p + 46 + name_len];
            // Flag 0x0800 would mean UTF-8; Guitar Pro does not set it, so names
            // are decoded as UTF-8 anyway because that is what it actually writes.
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            let central_extra =
                data[p + 46 + name_len..p + 46 + name_len + extra_len].to_vec();
            let comment =
                data[p + 46 + name_len + extra_len..p + 46 + name_len + extra_len + cmt_len]
                    .to_vec();
            p += 46 + name_len + extra_len + cmt_len;

            // ---- local header ----
            let l = local_header_offset as usize;
            if l + 30 > data.len() {
                bail!("local header for {name} is out of range");
            }
            if u32le(data, l) != SIG_LOCAL {
                bail!("bad local header signature for {name}");
            }
            let local_version_needed = u16le(data, l + 4);
            let local_flags = u16le(data, l + 6);
            let local_method = u16le(data, l + 8);
            let local_mod_time = u16le(data, l + 10);
            let local_mod_date = u16le(data, l + 12);
            let local_name_len = u16le(data, l + 26) as usize;
            let local_extra_len = u16le(data, l + 28) as usize;
            let local_crc32 = u32le(data, l + 14);
            let local_compressed_size = u32le(data, l + 18);
            let local_uncompressed_size = u32le(data, l + 22);
            let local_extra = data[l + 30 + local_name_len..l + 30 + local_name_len + local_extra_len]
                .to_vec();
            let data_offset = l + 30 + local_name_len + local_extra_len;
            let local_header_size = data_offset - l;

            // ---- data descriptor ----
            let mut descriptor = None;
            if flags & 0x0008 != 0 {
                let d = data_offset + compressed_size as usize;
                if d + 12 <= data.len() {
                    let (has_signature, body) = if u32le(data, d) == SIG_DESCRIPTOR {
                        (true, d + 4)
                    } else {
                        (false, d)
                    };
                    if body + 12 <= data.len() {
                        let a = u32le(data, body);
                        let b = u32le(data, body + 4);
                        let c = u32le(data, body + 8);
                        // Decide the field order by agreement with the central
                        // directory instead of trusting the specification.
                        // When the two sizes are equal the orders coincide and
                        // the question is unanswerable.
                        let order = if a != crc32 {
                            None
                        } else if compressed_size == uncompressed_size {
                            if b == compressed_size && c == uncompressed_size {
                                Some(DescriptorOrder::Ambiguous)
                            } else {
                                None
                            }
                        } else if b == compressed_size && c == uncompressed_size {
                            Some(DescriptorOrder::Spec)
                        } else if b == uncompressed_size && c == compressed_size {
                            Some(DescriptorOrder::GuitarPro)
                        } else {
                            None
                        };
                        if let Some(order) = order {
                            let (cs, us) = if order == DescriptorOrder::Spec {
                                (b, c)
                            } else {
                                (c, b)
                            };
                            descriptor = Some(DataDescriptor {
                                crc32: a,
                                compressed_size: cs,
                                uncompressed_size: us,
                                order,
                                has_signature,
                            });
                        }
                    }
                }
            }

            entries.push(ZipEntry {
                index,
                name,
                version_made_by,
                version_needed,
                flags,
                method,
                mod_time,
                mod_date,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
                central_extra,
                local_extra,
                data_offset,
                descriptor,
                local_crc32,
                local_compressed_size,
                local_uncompressed_size,
                disk_number_start,
                internal_attributes,
                external_attributes,
                comment,
                local_version_needed,
                local_flags,
                local_method,
                local_mod_time,
                local_mod_date,
                local_header_size,
                central_name_bytes: name_bytes.to_vec(),
                local_name_bytes: data[l + 30..l + 30 + local_name_len].to_vec(),
            });
        }

        let eocd_disk_number = u16le(data, eocd + 4);
        let eocd_cd_start_disk = u16le(data, eocd + 6);
        let eocd_entries_this_disk = u16le(data, eocd + 8);
        let eocd_total_entries = u16le(data, eocd + 10);
        let cd_end = cd_offset + cd_size;
        let trailer = if cd_end <= eocd { data[cd_end..eocd].to_vec() } else { Vec::new() };

        Ok((
            ZipArchive {
                entries,
                comment,
                eocd_offset: eocd,
                central_directory_offset: cd_offset,
                central_directory_size: cd_size,
                eocd_disk_number,
                eocd_cd_start_disk,
                eocd_entries_this_disk,
                eocd_total_entries,
                trailer,
            },
            data.to_vec(),
        ))
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Ok(Self::parse(data)?.0)
    }

    pub fn from_path(path: &std::path::Path) -> Result<(Self, Vec<u8>)> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&bytes)
    }

    pub fn entry(&self, name: &str) -> Option<&ZipEntry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Extract one entry, inflating it when the method is deflate.
    pub fn read_entry(&self, data: &[u8], name: &str) -> Result<Vec<u8>> {
        let e = self.entry(name).with_context(|| format!("no entry named {name}"))?;
        self.read_entry_of(data, e)
    }

    pub fn read_entry_of(&self, data: &[u8], e: &ZipEntry) -> Result<Vec<u8>> {
        let start = e.data_offset;
        let end = start + e.compressed_size as usize;
        if end > data.len() {
            bail!("entry {} payload runs past end of file", e.name);
        }
        let raw = &data[start..end];
        let out = match e.method {
            0 => raw.to_vec(),
            8 => {
                let mut d = DeflateDecoder::new(raw);
                let mut v = Vec::with_capacity(e.uncompressed_size as usize);
                d.read_to_end(&mut v)
                    .with_context(|| format!("inflating {}", e.name))?;
                v
            }
            m => bail!("unsupported compression method {m} for {}", e.name),
        };
        if out.len() != e.uncompressed_size as usize {
            bail!(
                "entry {} inflated to {} bytes but the directory says {}",
                e.name,
                out.len(),
                e.uncompressed_size
            );
        }
        Ok(out)
    }

    pub fn names(&self) -> Vec<&str> {
        self.entries.iter().map(|e| e.name.as_str()).collect()
    }
}
