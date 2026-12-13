//! The BCFS cluster filesystem — what a decoded `.gpx` actually contains.
//!
//! A `BCFS` image is a flat sequence of 4096-byte clusters:
//!
//! ```text
//! "BCFS" | cluster[0] | cluster[1] | ...
//! ```
//!
//! * **cluster 0** — a 1-bit-per-cluster allocation bitmap (`1` = free).
//! * **cluster 1** — the root directory FSE; its name is `/` and its data
//!   cluster holds a list of `u32` child-FSE cluster numbers.
//! * **any other cluster** may be an FSE (file-system entry) with this layout:
//!
//!   ```text
//!   0x00  u32   type (1 = directory, 2 = file)
//!   0x04  char  name, NUL-terminated (validated as printable ASCII)
//!   0x88  u32   flags (observed == 1)
//!   0x8C  u32   byte size
//!   0x90  u32   reserved
//!   0x94  u32[] data-cluster chain, 0-terminated
//!   ```
//!
//! * **everything else** is file data, one cluster at a time, following the
//!   chain. A chain entry always names a whole cluster, so the last one is
//!   truncated to the entry's declared size.
//!
//! Directory listings use the same `u32`-list shape as the chain, which is why
//! [`BcfsImage::root_children`] and [`BcfsImage::walk`] read them identically.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Result};

/// Cluster size, fixed by the format.
pub const CLUSTER: usize = 4096;

const FSE_TYPE: usize = 0x00;
const FSE_NAME: usize = 0x04;
const FSE_NAME_MAX: usize = 96;
const FSE_FLAGS: usize = 0x88;
const FSE_SIZE: usize = 0x8C;
const FSE_CHAIN: usize = 0x94;

/// Whether an FSE describes a directory or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FseKind {
    Directory,
    File,
}

/// One parsed file-system entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FseEntry {
    /// The cluster this entry lives in; entries are addressed by it.
    pub cluster: u32,
    pub kind: FseKind,
    pub name: String,
    /// Declared byte size (files only; directories carry 0).
    pub size: u32,
    /// Data-cluster chain, or child-FSE list for a directory.
    pub chain: Vec<u32>,
}

/// A parsed BCFS image.
pub struct BcfsImage {
    image: Vec<u8>,
    cluster_count: usize,
    entries: BTreeMap<u32, FseEntry>,
}

impl BcfsImage {
    /// Validate and index a decoded image.
    pub fn new(image: Vec<u8>) -> Result<Self> {
        if image.len() < 4 || &image[0..4] != b"BCFS" {
            bail!(
                "BCFS image must start with \"BCFS\", got {:?}",
                &image[..image.len().min(4)]
            );
        }
        let cluster_count = (image.len() - 4) / CLUSTER;
        let mut this = Self {
            image,
            cluster_count,
            entries: BTreeMap::new(),
        };
        this.parse_fses();
        Ok(this)
    }

    pub fn cluster_count(&self) -> usize {
        self.cluster_count
    }

    /// Set bits in the whole 4096-byte allocation bitmap.
    ///
    /// This is the figure the reference decoder reports. Note that the bitmap
    /// is 4096 bytes = 32768 bits while an image has far fewer clusters, so most
    /// of this count is padding beyond the meaningful range. Prefer
    /// [`Self::clusters_marked_free`] for anything that must mean something.
    pub fn free_bitmap_popcount(&self) -> usize {
        self.raw_cluster(0)
            .map(|c| c.iter().map(|b| b.count_ones() as usize).sum())
            .unwrap_or(0)
    }

    /// Cluster indices in `0..cluster_count` whose bitmap bit is set (1 = free).
    ///
    /// **Not an authoritative allocation map.** On every sample measured, the
    /// trailing clusters are marked free while the FSE chains still reference
    /// them as live data — see [`Self::clusters_marked_free_but_in_use`]. Read
    /// the chains, never this.
    pub fn clusters_marked_free(&self) -> Vec<u32> {
        let Some(bm) = self.raw_cluster(0) else {
            return Vec::new();
        };
        (0..self.cluster_count)
            .filter(|&i| (bm[i >> 3] >> (7 - (i & 7))) & 1 == 1)
            .map(|i| i as u32)
            .collect()
    }

    /// Clusters the bitmap calls free but which are actually occupied by an FSE
    /// or by a file's data chain.
    ///
    /// Empty would mean the bitmap can be trusted; it is not empty on any
    /// sample. Two consequences: reading must follow the chains, and a writer
    /// must reproduce the bitmap verbatim rather than recomputing it.
    pub fn clusters_marked_free_but_in_use(&self) -> Vec<u32> {
        let mut in_use: BTreeSet<u32> = BTreeSet::new();
        in_use.insert(0); // the bitmap cluster itself
        in_use.insert(1); // the root directory FSE
        for e in self.entries.values() {
            in_use.insert(e.cluster);
            in_use.extend(e.chain.iter().copied());
        }
        self.clusters_marked_free()
            .into_iter()
            .filter(|c| in_use.contains(c))
            .collect()
    }

    /// Every entry, ordered by the cluster it lives in.
    pub fn entries(&self) -> impl Iterator<Item = &FseEntry> {
        self.entries.values()
    }

    pub fn entry(&self, cluster: u32) -> Option<&FseEntry> {
        self.entries.get(&cluster)
    }

    fn raw_cluster(&self, k: usize) -> Option<&[u8]> {
        if k >= self.cluster_count {
            return None;
        }
        let b = 4 + k * CLUSTER;
        self.image.get(b..b + CLUSTER)
    }

    /// Cluster `k`, or an error naming the valid range.
    pub fn cluster(&self, k: usize) -> Result<&[u8]> {
        self.raw_cluster(k).ok_or_else(|| {
            anyhow::anyhow!(
                "cluster {k} out of range (image holds {} clusters)",
                self.cluster_count
            )
        })
    }

    /// Read a `u32` list (0-terminated) out of a whole cluster.
    fn u32_list(&self, cluster: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let Ok(b) = self.cluster(cluster as usize) else {
            return out;
        };
        let mut off = 0;
        while off + 4 <= b.len() {
            let n = u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
            if n == 0 {
                break;
            }
            out.push(n);
            off += 4;
        }
        out
    }

    /// Index every cluster that looks like a valid FSE.
    ///
    /// The layout has no magic number, so this validates structurally: a legal
    /// type, a non-empty NUL-terminated printable-ASCII name, and `flags == 1`.
    /// That combination is specific enough that file data does not pass it —
    /// verified by the entry count matching the independent Python decoder on
    /// every sample.
    fn parse_fses(&mut self) {
        for k in 0..self.cluster_count {
            let Some(b) = self.raw_cluster(k) else { continue };
            let kind = match u32::from_le_bytes([
                b[FSE_TYPE],
                b[FSE_TYPE + 1],
                b[FSE_TYPE + 2],
                b[FSE_TYPE + 3],
            ]) {
                1 => FseKind::Directory,
                2 => FseKind::File,
                _ => continue,
            };
            let raw = &b[FSE_NAME..FSE_NAME + FSE_NAME_MAX];
            let Some(nul) = raw.iter().position(|&c| c == 0) else {
                continue;
            };
            if nul == 0 {
                continue; // empty name: not an entry
            }
            let name_bytes = &raw[..nul];
            if !name_bytes.iter().all(|&c| (32..127).contains(&c)) {
                continue;
            }
            if u32::from_le_bytes([
                b[FSE_FLAGS],
                b[FSE_FLAGS + 1],
                b[FSE_FLAGS + 2],
                b[FSE_FLAGS + 3],
            ]) != 1
            {
                continue;
            }
            let size = u32::from_le_bytes([
                b[FSE_SIZE],
                b[FSE_SIZE + 1],
                b[FSE_SIZE + 2],
                b[FSE_SIZE + 3],
            ]);
            let mut chain = Vec::new();
            let mut off = FSE_CHAIN;
            while off + 4 <= CLUSTER {
                let c = u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]);
                if c == 0 {
                    break;
                }
                chain.push(c);
                off += 4;
            }
            self.entries.insert(
                k as u32,
                FseEntry {
                    cluster: k as u32,
                    kind,
                    name: String::from_utf8_lossy(name_bytes).into_owned(),
                    size,
                    chain,
                },
            );
        }
    }

    /// Concatenate a file's cluster chain and truncate to `size`.
    pub fn read_chain(&self, chain: &[u32], size: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(size as usize);
        for &c in chain {
            let Ok(b) = self.cluster(c as usize) else { break };
            out.extend_from_slice(b);
            if out.len() >= size as usize {
                break;
            }
        }
        out.truncate(size as usize);
        out
    }

    /// Child FSE clusters of the root directory (cluster 1).
    pub fn root_children(&self) -> Vec<u32> {
        let Some(root) = self.entries.get(&1) else {
            return Vec::new();
        };
        let mut kids = Vec::new();
        for &c in &root.chain {
            kids.extend(self.u32_list(c));
        }
        kids
    }

    /// Walk the tree from the root and return `path -> bytes` for every file.
    ///
    /// Paths are absolute with a leading `/` (matching the reference decoder),
    /// e.g. `/score.gpif` or `/Content/score.gpif`.
    pub fn walk(&self) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut seen = BTreeSet::new();
        self.visit(1, "", &mut files, &mut seen);
        files
    }

    fn visit(
        &self,
        fse_cluster: u32,
        prefix: &str,
        files: &mut BTreeMap<String, Vec<u8>>,
        seen: &mut BTreeSet<u32>,
    ) {
        if !seen.insert(fse_cluster) {
            return; // cycle guard
        }
        let Some(e) = self.entries.get(&fse_cluster) else {
            return;
        };
        let path = if e.name == "/" {
            String::new()
        } else {
            format!("{prefix}/{}", e.name)
        };
        match e.kind {
            FseKind::File => {
                files.insert(path, self.read_chain(&e.chain, e.size));
            }
            FseKind::Directory => {
                for &c in &e.chain {
                    for n in self.u32_list(c) {
                        self.visit(n, &path, files, seen);
                    }
                }
            }
        }
    }

    /// Find a file by path, tolerating both the flat BCFS layout and the
    /// `Content/`-prefixed layout the ZIP form uses.
    ///
    /// `find("score.gpif")` matches `/score.gpif` and `/Content/score.gpif`.
    pub fn find(&self, needle: &str) -> Option<(String, Vec<u8>)> {
        let needle = format!("/{}", needle.trim_start_matches('/'));
        self.walk()
            .into_iter()
            .find(|(path, _)| *path == needle || path.ends_with(&needle))
    }
}

// ---------------------------------------------------------------------------
// writing: replace one file's content in place
// ---------------------------------------------------------------------------

/// What a rewrite did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewriteReport {
    /// The FSE cluster that describes the file.
    pub entry: u32,
    pub old_size: u32,
    pub new_size: u32,
    /// Data clusters the old content used.
    pub clusters_before: usize,
    /// Data clusters it uses now.
    pub clusters_after: usize,
    /// Whether the image had to grow to fit the new content.
    pub grown: bool,
}

impl BcfsImage {
    /// The whole image, header included, ready to be compressed again.
    pub fn into_image(self) -> Vec<u8> {
        self.image
    }

    pub fn image(&self) -> &[u8] {
        &self.image
    }

    /// Replace the content of the file whose path matches `needle`.
    ///
    /// The chain is rewritten in place when it is long enough, extended with
    /// clusters appended to the end of the image when it is not, and shortened
    /// (dropping the extra clusters and zeroing them) when the new content is
    /// smaller. Both the declared size and the chain live in the FSE cluster,
    /// whose layout is documented at the top of this file, so no directory has to
    /// be touched: the name and the parent do not change.
    ///
    /// The allocation bitmap is deliberately left alone: on every sample measured
    /// it already disagrees with the chains (see
    /// [`Self::clusters_marked_free_but_in_use`]) and readers follow the chains, so
    /// writing it here would be inventing a rule the format does not keep.
    pub fn rewrite_file(&mut self, needle: &str, data: &[u8]) -> Result<RewriteReport> {
        let wanted = format!("/{}", needle.trim_start_matches('/'));
        let mut matching = Vec::new();
        self.collect_paths(1, "", &mut matching);
        let mut target = None;
        for (path, cluster) in &matching {
            if *path == wanted || path.ends_with(&wanted) {
                target = Some(*cluster);
                break;
            }
        }
        let entry =
            target.ok_or_else(|| anyhow::anyhow!("no file named {needle} in the image"))?;
        let old = self
            .entries
            .get(&entry)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("cluster {entry} is not an entry"))?;
        if old.kind != FseKind::File {
            bail!("{} is a directory, not a file", old.name);
        }

        let needed = data.len().div_ceil(CLUSTER).max(1);
        let mut chain = old.chain.clone();
        let grown = needed > chain.len();
        while chain.len() < needed {
            let next = ((self.image.len() - 4) / CLUSTER) as u32;
            self.image.extend_from_slice(&vec![0u8; CLUSTER]);
            chain.push(next);
        }
        if needed < chain.len() {
            for &c in &chain[needed..] {
                let base = 4 + c as usize * CLUSTER;
                if base + CLUSTER <= self.image.len() {
                    self.image[base..base + CLUSTER].fill(0);
                }
            }
            chain.truncate(needed);
        }

        for (i, chunk) in data.chunks(CLUSTER).enumerate() {
            let base = 4 + chain[i] as usize * CLUSTER;
            if base + CLUSTER > self.image.len() {
                bail!("chain entry {} points past the image", chain[i]);
            }
            self.image[base..base + chunk.len()].copy_from_slice(chunk);
            let tail = base + chunk.len();
            self.image[tail..base + CLUSTER].fill(0);
        }

        let fse = 4 + entry as usize * CLUSTER;
        self.image[fse + FSE_SIZE..fse + FSE_SIZE + 4]
            .copy_from_slice(&(data.len() as u32).to_le_bytes());
        let chain_at = fse + FSE_CHAIN;
        for (i, cluster) in chain.iter().enumerate() {
            let at = chain_at + i * 4;
            self.image[at..at + 4].copy_from_slice(&cluster.to_le_bytes());
        }
        let end = chain_at + chain.len() * 4;
        self.image[end..end + 4].copy_from_slice(&0u32.to_le_bytes());

        self.entries.insert(
            entry,
            FseEntry { size: data.len() as u32, chain: chain.clone(), ..old.clone() },
        );
        self.cluster_count = (self.image.len() - 4) / CLUSTER;
        Ok(RewriteReport {
            entry,
            old_size: old.size,
            new_size: data.len() as u32,
            clusters_before: old.chain.len(),
            clusters_after: chain.len(),
            grown,
        })
    }

    /// Every file path in the image, with the FSE cluster that owns it.
    fn collect_paths(&self, fse: u32, prefix: &str, out: &mut Vec<(String, u32)>) {
        if out.len() > 4096 {
            return; // cycle guard, mirrors visit()
        }
        let Some(e) = self.entries.get(&fse) else { return };
        let path = if e.name == "/" { String::new() } else { format!("{prefix}/{}", e.name) };
        match e.kind {
            FseKind::File => out.push((path, fse)),
            FseKind::Directory => {
                for &c in &e.chain {
                    for n in self.u32_list(c) {
                        self.collect_paths(n, &path, out);
                    }
                }
            }
        }
    }
}
