//! Guitar Pro file containers.
//!
//! `.gp` is a real ZIP (see [`zip`]); `.gpx` is BCFZ/BCFS; `.gpif` is bare XML.
//! This crate only deals with getting bytes out of a container — interpreting
//! the GPIF XML inside is a separate layer.
//!
//! [`members`] presents all three shapes through one interface, and
//! [`score_gpif`] is the 99% case: pull out the `score.gpif` document.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};

pub mod bcfs;
pub mod bcfz;
pub mod zip;
pub mod zip_write;

pub use bcfs::{BcfsImage, FseEntry, FseKind, RewriteReport};
pub use bcfz::{inflate, BitReader, BcfzVariant, Decoded, InflateStats};
pub use zip::{DataDescriptor, DescriptorOrder, ZipArchive, ZipEntry};
pub use zip_write::{clone_verbatim, patch, rebuild, Patch, PatchReport};

/// What a file actually is, decided by its leading bytes rather than its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// `PK\x03\x04` — a real ZIP.
    Zip,
    /// `BCFZ` — Guitar Pro's own compressed archive (`.gpx`).
    Bcfz,
    /// `BCFS` — a cluster image that is already decompressed.
    Bcfs,
    /// `<?xml` — a bare GPIF document.
    GpifXml,
    Unknown,
}

impl ContainerKind {
    pub fn sniff(data: &[u8]) -> Self {
        if data.len() >= 4 {
            match &data[0..4] {
                b"PK\x03\x04" => return ContainerKind::Zip,
                b"BCFZ" => return ContainerKind::Bcfz,
                b"BCFS" => return ContainerKind::Bcfs,
                _ => {}
            }
        }
        let head = &data[..data.len().min(5)];
        if head.starts_with(b"<?xml") || head.starts_with(b"<GPIF") {
            return ContainerKind::GpifXml;
        }
        ContainerKind::Unknown
    }
}

/// Every member of a container, keyed by an absolute `/`-rooted path.
///
/// * ZIP members keep their entry names (`/Content/score.gpif`).
/// * BCFS/BCFZ members come from the cluster filesystem walk, which is flat in
///   the samples (`/score.gpif`) — [`score_gpif`] accepts either.
/// * A bare GPIF document is a single member, `/score.gpif`.
pub fn members(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    match ContainerKind::sniff(data) {
        ContainerKind::Zip => {
            let (zip, raw) = ZipArchive::parse(data)?;
            let mut out = BTreeMap::new();
            for e in &zip.entries {
                if e.is_directory() {
                    continue;
                }
                let bytes = zip
                    .read_entry_of(&raw, e)
                    .with_context(|| format!("reading ZIP entry {}", e.name))?;
                let path = format!("/{}", e.name.trim_start_matches('/'));
                out.insert(path, bytes);
            }
            Ok(out)
        }
        ContainerKind::Bcfz | ContainerKind::Bcfs => {
            let decoded = bcfz::decode(data)?;
            let image = BcfsImage::new(decoded.image)?;
            Ok(image.walk())
        }
        ContainerKind::GpifXml => {
            let mut out = BTreeMap::new();
            out.insert("/score.gpif".to_string(), data.to_vec());
            Ok(out)
        }
        ContainerKind::Unknown => bail!("unrecognised container: magic {:?}", &data[..data.len().min(4)]),
    }
}


/// Put a new score.gpif into any container shape, and say what was done.
///
/// The three shapes need three different writes, and only the ZIP one was
/// implemented before this:
///
/// * ZIP (.gp): patch exactly that one member, carrying every other byte across
///   (zip_write.rs).
/// * BCFZ (.gpx): decode to the BCFS image, replace the file content in the image
///   (bcfs::BcfsImage::rewrite_file), re-encode with the bit-level LZ encoder
///   (bcfz::deflate). That encoder is a port of `cfs::Compress::deflate` and
///   reproduces Guitar Pro's own payload byte for byte on every `.gpx` sample in
///   the repository, so a written file lands within a few hundred bytes of the
///   size Guitar Pro would write (bcfz::deflate_stored, which emits raw runs
///   only, is still available but no longer used here).
/// * bare GPIF: the document is the file.
///
/// Returns the new file bytes and a one-line description of the path taken.
pub fn replace_score_gpif(data: &[u8], new_xml: &[u8]) -> Result<(Vec<u8>, String)> {
    match ContainerKind::sniff(data) {
        ContainerKind::Zip => {
            let (out, patch) = zip_write::patch(
                data,
                &zip_write::Patch::new("Content/score.gpif", new_xml),
            )?;
            Ok((out, format!("zip: {patch:?}")))
        }
        ContainerKind::Bcfz | ContainerKind::Bcfs => {
            let decoded = bcfz::decode(data)?;
            let mut image = BcfsImage::new(decoded.image)?;
            let report = image.rewrite_file("score.gpif", new_xml)?;
            let image = image.into_image();
            let note = format!(
                "bcfs rewrite: entry {} size {} -> {}, clusters {} -> {}, grown {}",
                report.entry,
                report.old_size,
                report.new_size,
                report.clusters_before,
                report.clusters_after,
                report.grown
            );
            if ContainerKind::sniff(data) == ContainerKind::Bcfs {
                return Ok((image, note + "; left as a raw BCFS image"));
            }
            let (encoded, stats) = bcfz::deflate(&image);
            Ok((
                encoded,
                format!(
                    "{note}; LZ BCFZ re-encode: {} match(es), {} raw run(s), {} bytes",
                    stats.matches, stats.raw_runs, stats.bytes_out
                ),
            ))
        }
        ContainerKind::GpifXml => Ok((new_xml.to_vec(), "bare GPIF document".to_string())),
        ContainerKind::Unknown => {
            bail!("unrecognised container: magic {:?}", &data[..data.len().min(4)])
        }
    }
}

/// Extract the `score.gpif` document from any container shape.
pub fn score_gpif(data: &[u8]) -> Result<Vec<u8>> {
    let all = members(data)?;
    if let Some((_, bytes)) = all
        .iter()
        .find(|(path, _)| path.ends_with("/score.gpif") || path.ends_with("score.gpif"))
    {
        return Ok(bytes.clone());
    }
    bail!(
        "no score.gpif in container; members = {:?}",
        all.keys().collect::<Vec<_>>()
    )
}
