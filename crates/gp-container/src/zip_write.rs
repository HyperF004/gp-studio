//! Writer for the `.gp` ZIP container.
//!
//! Two operations, with very different risk profiles:
//!
//! * [`patch`] — **the one used for real work.** It splices: the target entry's
//!   compressed payload is replaced, then only the fields that describe that
//!   entry are updated (its data descriptor, its central-directory record, and
//!   the file offsets that shift). Every other byte of the file is carried over
//!   untouched, byte for byte.
//!
//! * [`rebuild`] — **a proof, not a code path.** It reconstructs the entire file
//!   from the parsed fields alone, and the tests assert that the result is
//!   byte-identical to the input. That is what demonstrates the reader captures
//!   everything a writer needs. If `rebuild` ever stops matching, we have found
//!   a field we do not understand — and the spliced writer is still safe,
//!   because it never needs to know.
//!
//! Why splice rather than rebuild for real work: the central directory contains
//! fields this project does not interpret (external attributes, internal
//! attributes, per-entry comments) and the local headers may carry extra fields
//! we have never seen. A rebuild has to reproduce all of them correctly *and
//! keep doing so for files we have not met*. A splice cannot get them wrong,
//! because it does not touch them.
//!
//! The one thing a splice must get right is the ripple: replacing a payload
//! changes its size, so every offset that points past it moves. That is handled
//! explicitly, and `tests/gp_write.rs` asserts that nothing outside the intended
//! range differs.

use anyhow::{bail, Context, Result};

use crate::zip::{
    DescriptorOrder, ZipArchive, SIG_CENTRAL, SIG_DESCRIPTOR, SIG_EOCD, SIG_LOCAL,
};

/// One entry's replacement payload. `data` is the *uncompressed* content.
///
/// The entry keeps whichever compression method it already had. Deliberately no
/// option to change it: switching between stored and deflated also changes the
/// meaning of flag `0x0008` and therefore whether a data descriptor follows, so
/// it is a different operation from replacing content, and it is not one this
/// writer implements.
pub struct Patch<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
}

impl<'a> Patch<'a> {
    pub fn new(name: &'a str, data: &'a [u8]) -> Self {
        Self { name, data }
    }
}

/// What a [`patch`] call actually did, for reporting and for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchReport {
    pub name: String,
    pub old_uncompressed_size: usize,
    pub new_uncompressed_size: usize,
    pub old_compressed_size: usize,
    pub new_compressed_size: usize,
    /// How many bytes the file grew (or shrank, if negative).
    pub size_delta: i64,
    /// Central-directory records whose `local_header_offset` had to move.
    pub offsets_shifted: usize,
    /// Whether the local header's crc/sizes were real values that needed
    /// updating (false when flag `0x0008` made them zeros, which GP8 then
    /// re-derives from the descriptor).
    pub local_header_updated: bool,
}

fn put_u32(v: &mut [u8], o: usize, x: u32) {
    v[o..o + 4].copy_from_slice(&x.to_le_bytes());
}
fn get_u16(v: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([v[o], v[o + 1]])
}
fn get_u32(v: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([v[o], v[o + 1], v[o + 2], v[o + 3]])
}

/// Raw deflate at level 6, matching Guitar Pro's own parameter choice.
pub fn deflate_level6(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
    e.write_all(data).expect("in-memory deflate cannot fail");
    e.finish().expect("in-memory deflate cannot fail")
}

/// Replace one entry's payload, leaving every other byte of the file alone.
///
/// Returns the new file bytes. Passing the entry's existing content back in is
/// *not* guaranteed to reproduce the input, because the deflate encoder may
/// choose different (equally valid) output. A byte-identical clone is obtained
/// by simply not writing at all — see [`clone_verbatim`].
pub fn patch(src: &[u8], p: &Patch<'_>) -> Result<(Vec<u8>, PatchReport)> {
    let (archive, raw) = ZipArchive::parse(src)?;
    let e = archive
        .entry(p.name)
        .with_context(|| format!("no entry named {} in the container", p.name))?;
    let idx = e.index;

    // ---- build the replacement payload -------------------------------------
    // The method is the entry's own; see `Patch` for why it is not selectable.
    let new_payload: Vec<u8> = match e.method {
        8 => deflate_level6(p.data),
        0 => p.data.to_vec(),
        m => bail!(
            "entry {} uses compression method {m}, which this writer cannot reproduce",
            e.name
        ),
    };
    let new_crc = crc32fast::hash(p.data);
    let new_usize = p.data.len() as u32;
    let new_csize = new_payload.len() as u32;

    let old_start = e.data_offset;
    let old_end = e.payload_end();
    if old_end > raw.len() {
        bail!("entry {} payload runs past end of file", e.name);
    }
    let delta = new_csize as i64 - e.compressed_size as i64;

    // ---- splice ------------------------------------------------------------
    let mut out = Vec::with_capacity((raw.len() as i64 + delta).max(0) as usize);
    out.extend_from_slice(&raw[..old_start]);
    out.extend_from_slice(&new_payload);
    out.extend_from_slice(&raw[old_end..]);

    // ---- fix up the local header ------------------------------------------
    // With flag 0x0008 the local crc/sizes are zeros and the descriptor is
    // authoritative, so they stay zeros: writing real values there would change
    // bytes GP8 never writes. Without the flag they are the real thing.
    let mut local_header_updated = false;
    if !e.has_data_descriptor() {
        let l = e.local_header_offset as usize;
        put_u32(&mut out, l + 14, new_crc);
        put_u32(&mut out, l + 18, new_csize);
        put_u32(&mut out, l + 22, new_usize);
        local_header_updated = true;
    }

    // ---- fix up the data descriptor ---------------------------------------
    if e.has_data_descriptor() {
        let d = old_start + new_payload.len();
        if d + 12 <= out.len() {
            let (has_sig, body) = if get_u32(&out, d) == SIG_DESCRIPTOR {
                (true, d + 4)
            } else {
                (false, d)
            };
            if body + 12 <= out.len() {
                // Preserve the entry's own field order; when it was Ambiguous the
                // two sizes are equal and either order is the same bytes.
                let spec_order = e
                    .descriptor
                    .map(|dd| dd.order == DescriptorOrder::Spec)
                    .unwrap_or(false);
                put_u32(&mut out, body, new_crc);
                if spec_order {
                    put_u32(&mut out, body + 4, new_csize);
                    put_u32(&mut out, body + 8, new_usize);
                } else {
                    put_u32(&mut out, body + 4, new_usize);
                    put_u32(&mut out, body + 8, new_csize);
                }
                let _ = has_sig;
            }
        }
    }

    // ---- fix up the central directory -------------------------------------
    let cd = archive.central_directory_offset as i64 + delta;
    if cd < 0 {
        bail!("central directory would move before the start of the file");
    }
    let cd = cd as usize;
    let mut p_off = cd;
    let mut offsets_shifted = 0usize;
    for i in 0..archive.entries.len() {
        if p_off + 46 > out.len() {
            bail!("central directory entry {i} is out of range after splicing");
        }
        if get_u32(&out, p_off) != SIG_CENTRAL {
            bail!("bad central directory signature at {p_off:#x} after splicing");
        }
        let name_len = get_u16(&out, p_off + 28) as usize;
        let extra_len = get_u16(&out, p_off + 30) as usize;
        let cmt_len = get_u16(&out, p_off + 32) as usize;

        if i == idx {
            put_u32(&mut out, p_off + 16, new_crc);
            put_u32(&mut out, p_off + 20, new_csize);
            put_u32(&mut out, p_off + 24, new_usize);
        }
        // Any entry stored after the payload we moved needs its offset shifted.
        let stored_offset = get_u32(&out, p_off + 42) as usize;
        if stored_offset >= old_end {
            put_u32(&mut out, p_off + 42, (stored_offset as i64 + delta) as u32);
            offsets_shifted += 1;
        }
        p_off += 46 + name_len + extra_len + cmt_len;
    }

    // ---- fix up the EOCD --------------------------------------------------
    let eocd = archive.eocd_offset as i64 + delta;
    if eocd < 0 || eocd as usize + 22 > out.len() {
        bail!("end-of-central-directory record is out of range after splicing");
    }
    let eocd = eocd as usize;
    if get_u32(&out, eocd) != SIG_EOCD {
        bail!("bad EOCD signature at {eocd:#x} after splicing");
    }
    put_u32(&mut out, eocd + 16, cd as u32);

    Ok((
        out,
        PatchReport {
            name: e.name.clone(),
            old_uncompressed_size: e.uncompressed_size as usize,
            new_uncompressed_size: p.data.len(),
            old_compressed_size: e.compressed_size as usize,
            new_compressed_size: new_payload.len(),
            size_delta: delta,
            offsets_shifted,
            local_header_updated,
        },
    ))
}

/// A clone with no modification: the input, unchanged.
///
/// Deliberately not a rebuild. "Zero-modification clone is byte-identical" is
/// then a property of the file, not of our deflate encoder.
pub fn clone_verbatim(src: &[u8]) -> Vec<u8> {
    src.to_vec()
}

/// Reconstruct the whole file from the parsed fields, without copying regions.
///
/// Used to prove the reader is complete: `rebuild(src)? == src` on every sample
/// is the evidence that nothing in a `.gp` escapes the parser.
pub fn rebuild(archive: &ZipArchive, data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());

    // Entries are written in physical order, which need not match the central
    // directory order, and the central directory then records where each landed.
    let mut physical: Vec<usize> = (0..archive.entries.len()).collect();
    physical.sort_by_key(|&i| archive.entries[i].local_header_offset);
    let mut written_offset = vec![0u32; archive.entries.len()];

    for &i in &physical {
        let e = &archive.entries[i];
        written_offset[i] = out.len() as u32;

        out.extend_from_slice(&SIG_LOCAL.to_le_bytes());
        out.extend_from_slice(&e.local_version_needed.to_le_bytes());
        out.extend_from_slice(&e.local_flags.to_le_bytes());
        out.extend_from_slice(&e.local_method.to_le_bytes());
        out.extend_from_slice(&e.local_mod_time.to_le_bytes());
        out.extend_from_slice(&e.local_mod_date.to_le_bytes());
        out.extend_from_slice(&e.local_crc32.to_le_bytes());
        out.extend_from_slice(&e.local_compressed_size.to_le_bytes());
        out.extend_from_slice(&e.local_uncompressed_size.to_le_bytes());
        out.extend_from_slice(&(e.local_name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(e.local_extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&e.local_name_bytes);
        out.extend_from_slice(&e.local_extra);

        let end = e.payload_end();
        if end > data.len() {
            bail!("entry {} payload runs past end of file", e.name);
        }
        out.extend_from_slice(&data[e.data_offset..end]);

        if let Some(d) = e.descriptor {
            if d.has_signature {
                out.extend_from_slice(&SIG_DESCRIPTOR.to_le_bytes());
            }
            out.extend_from_slice(&d.crc32.to_le_bytes());
            if d.order == DescriptorOrder::Spec {
                out.extend_from_slice(&d.compressed_size.to_le_bytes());
                out.extend_from_slice(&d.uncompressed_size.to_le_bytes());
            } else {
                out.extend_from_slice(&d.uncompressed_size.to_le_bytes());
                out.extend_from_slice(&d.compressed_size.to_le_bytes());
            }
        }
    }

    let cd_start = out.len();
    for (i, e) in archive.entries.iter().enumerate() {
        out.extend_from_slice(&SIG_CENTRAL.to_le_bytes());
        out.extend_from_slice(&e.version_made_by.to_le_bytes());
        out.extend_from_slice(&e.version_needed.to_le_bytes());
        out.extend_from_slice(&e.flags.to_le_bytes());
        out.extend_from_slice(&e.method.to_le_bytes());
        out.extend_from_slice(&e.mod_time.to_le_bytes());
        out.extend_from_slice(&e.mod_date.to_le_bytes());
        out.extend_from_slice(&e.crc32.to_le_bytes());
        out.extend_from_slice(&e.compressed_size.to_le_bytes());
        out.extend_from_slice(&e.uncompressed_size.to_le_bytes());
        out.extend_from_slice(&(e.central_name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(e.central_extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&(e.comment.len() as u16).to_le_bytes());
        out.extend_from_slice(&e.disk_number_start.to_le_bytes());
        out.extend_from_slice(&e.internal_attributes.to_le_bytes());
        out.extend_from_slice(&e.external_attributes.to_le_bytes());
        out.extend_from_slice(&written_offset[i].to_le_bytes());
        out.extend_from_slice(&e.central_name_bytes);
        out.extend_from_slice(&e.central_extra);
        out.extend_from_slice(&e.comment);
    }
    let cd_size = out.len() - cd_start;
    if cd_size != archive.central_directory_size {
        bail!(
            "rebuilt central directory is {cd_size} bytes but the original was {}",
            archive.central_directory_size
        );
    }

    out.extend_from_slice(&archive.trailer);

    out.extend_from_slice(&SIG_EOCD.to_le_bytes());
    out.extend_from_slice(&archive.eocd_disk_number.to_le_bytes());
    out.extend_from_slice(&archive.eocd_cd_start_disk.to_le_bytes());
    out.extend_from_slice(&archive.eocd_entries_this_disk.to_le_bytes());
    out.extend_from_slice(&archive.eocd_total_entries.to_le_bytes());
    out.extend_from_slice(&(cd_size as u32).to_le_bytes());
    out.extend_from_slice(&(cd_start as u32).to_le_bytes());
    out.extend_from_slice(&(archive.comment.len() as u16).to_le_bytes());
    out.extend_from_slice(&archive.comment);

    Ok(out)
}

/// First offset at which two byte strings differ.
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let n = a.len().min(b.len());
    for i in 0..n {
        if a[i] != b[i] {
            return Some(i);
        }
    }
    if a.len() == b.len() {
        None
    } else {
        Some(n)
    }
}
