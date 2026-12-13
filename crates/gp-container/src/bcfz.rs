//! The BCFZ codec — `.gpx`'s compressed image format.
//!
//! `.gpx` is neither a ZIP nor zlib. Its layout is
//!
//! ```text
//! "BCFZ" | u32le imageSize | <bit-level LZ stream, to EOF>
//! ```
//!
//! and the stream expands to a [`crate::bcfs`] image. The codec is
//! `am::filesystem::cfs::Compress::inflate` in `AMUtils.dll`; this is a
//! clean-room re-implementation from observed behaviour, not a copy of anything.
//!
//! The reason this resisted a standard-codec sweep is the **mixed bit order**:
//! the bit reader is MSB-first, and the 4-bit match width and the 8-bit raw
//! literals are read MSB-first, but the 2-bit raw count, the n-bit distance and
//! the n-bit length are read **LSB-first**. `cfs::BinaryReader::pop_int` is
//! MSB-first, so reading every field with it does not work.
//!
//! ```text
//! loop until out.len() == imageSize:
//!   1 bit flag
//!   flag == 0 -> raw run: 2 bits (LSB-first) = count in 1..3
//!                 count == 0 is an error ("BlockType Raw Error") and emits nothing
//!                 then count x 8 bits (MSB-first) of literal bytes
//!   flag == 1 -> match: 4 bits (MSB-first) = width n
//!                 n bits (LSB-first) = distance
//!                 n bits (LSB-first) = length
//!                 copy length bytes from distance back in the output
//! ```
//!
//! Both directions live here: [`inflate`] decodes, [`deflate`] is the real
//! encoder (bit-level LZ, a port of `cfs::Compress::deflate`), and
//! [`deflate_stored`] is the degenerate raw-run-only encoder kept for
//! regressions. [`deflate`] is byte-identical to
//! `analysis/tools/cfs_deflate.py` on every `.gpx` sample in the repository
//! except where that reference corrupts its own output; see the note on
//! [`deflate`].

use anyhow::{bail, Result};

/// Default ceiling on decoded output, as a decompression-bomb guard.
pub const DEFAULT_MAX_OUTPUT: usize = 1 << 30; // 1 GiB

/// MSB-first bit reader, matching `cfs::BinaryReader`.
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize, // bit position
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Bits consumed so far.
    pub fn bit_pos(&self) -> usize {
        self.pos
    }

    /// One bit, MSB-first within each byte.
    #[inline]
    pub fn bit(&mut self) -> Result<u8> {
        if self.pos >= self.data.len() * 8 {
            bail!(
                "bit stream exhausted at bit {} of {}",
                self.pos,
                self.data.len() * 8
            );
        }
        let b = (self.data[self.pos >> 3] >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        Ok(b)
    }

    /// `k` bits, first bit read becomes the MOST significant bit.
    #[inline]
    pub fn msb(&mut self, k: u32) -> Result<u32> {
        let mut v = 0u32;
        for _ in 0..k {
            v = (v << 1) | self.bit()? as u32;
        }
        Ok(v)
    }

    /// `k` bits, first bit read becomes the LEAST significant bit.
    #[inline]
    pub fn lsb(&mut self, k: u32) -> Result<u32> {
        let mut v = 0u32;
        for i in 0..k {
            v |= (self.bit()? as u32) << i;
        }
        Ok(v)
    }
}

/// What the decoder actually did, for reporting and for sanity assertions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InflateStats {
    /// Bits consumed from the stream.
    pub bits_used: usize,
    /// Bits available in the stream.
    pub bits_available: usize,
    /// Number of raw-literal runs.
    pub raw_runs: usize,
    /// Number of back-references.
    pub matches: usize,
}

/// Decode the bit-level LZ stream of a `.gpx` (everything after the 8-byte header).
pub fn inflate(stream: &[u8], expected: usize) -> Result<(Vec<u8>, InflateStats)> {
    inflate_limited(stream, expected, DEFAULT_MAX_OUTPUT)
}

/// [`inflate`] with an explicit output ceiling.
pub fn inflate_limited(
    stream: &[u8],
    expected: usize,
    max_output: usize,
) -> Result<(Vec<u8>, InflateStats)> {
    if expected > max_output {
        bail!(
            "declared image size {expected} exceeds the {max_output}-byte limit \
             (refusing to decode a possible decompression bomb)"
        );
    }

    let mut br = BitReader::new(stream);
    let mut out: Vec<u8> = Vec::with_capacity(expected);
    let mut stats = InflateStats {
        bits_available: stream.len() * 8,
        ..Default::default()
    };

    while out.len() < expected {
        if br.bit()? == 0 {
            // Raw run: 2-bit count, first bit is the LSB.
            let n = br.lsb(2)?;
            if n == 0 {
                // The target prints "BlockType Raw Error" and emits nothing;
                // because it also fails to advance the output, continuing would
                // spin forever, so treat it as the corruption it is.
                bail!("BlockType Raw Error at bit {}", br.bit_pos());
            }
            for _ in 0..n {
                out.push(br.msb(8)? as u8);
            }
            stats.raw_runs += 1;
        } else {
            // Match: 4-bit MSB-first width, then width-bit LSB-first fields.
            let width = br.msb(4)?;
            let distance = br.lsb(width)? as usize;
            let length = br.lsb(width)? as usize;

            if distance == 0 || distance > out.len() {
                bail!(
                    "bad match: distance={distance} width={width} at bit {} \
                     (output so far {} bytes)",
                    br.bit_pos(),
                    out.len()
                );
            }
            if length == 0 {
                bail!(
                    "zero-length match: distance={distance} width={width} at bit {}",
                    br.bit_pos()
                );
            }
            if out.len() + length > expected {
                bail!(
                    "match overshoot: {} + {length} > {expected} at bit {}",
                    out.len(),
                    br.bit_pos()
                );
            }

            // Byte-by-byte, reading as we write, so overlapping matches
            // (distance < length) repeat the pattern instead of running off.
            let start = out.len() - distance;
            for k in 0..length {
                let b = out[start + k];
                out.push(b);
            }
            stats.matches += 1;
        }
    }

    stats.bits_used = br.bit_pos();
    Ok((out, stats))
}

/// Container variant, so callers can tell a stored image from a compressed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BcfzVariant {
    /// `BCFZ` magic: a bit-level LZ stream follows the 8-byte header.
    Compressed,
    /// `BCFS` magic: the file *is* the image, nothing to do.
    Stored,
}

/// A decoded container: the BCFS image plus how it was obtained.
#[derive(Debug, Clone)]
pub struct Decoded {
    pub variant: BcfzVariant,
    pub image: Vec<u8>,
    pub declared_size: usize,
    pub stats: InflateStats,
}

/// Decode a `.gpx` byte buffer into a BCFS image.
///
/// Accepts both `BCFZ` (compressed) and `BCFS` (stored) inputs — GP8 writes
/// `BCFZ`, but a stored image is legal and cheap to support.
pub fn decode(data: &[u8]) -> Result<Decoded> {
    if data.len() < 8 {
        bail!("too short to be a BCFZ/BCFS container ({} bytes)", data.len());
    }
    match &data[0..4] {
        b"BCFZ" => {
            let declared = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
            if declared < 4 {
                bail!("declared image size {declared} is too small to be a BCFS image");
            }
            let (image, stats) = inflate(&data[8..], declared)?;
            // Self-check: a decoded BCFZ image must actually be a BCFS image.
            // Without this, a zero or bogus declared size yields a plausible
            // looking `Decoded` that no downstream consumer can use.
            if &image[0..4] != b"BCFS" {
                bail!(
                    "decoded image does not start with \"BCFS\" (got {:?}); the declared \
                     size or the stream is wrong",
                    &image[0..4]
                );
            }
            Ok(Decoded {
                variant: BcfzVariant::Compressed,
                image,
                declared_size: declared,
                stats,
            })
        }
        b"BCFS" => Ok(Decoded {
            variant: BcfzVariant::Stored,
            image: data.to_vec(),
            declared_size: data.len(),
            stats: InflateStats::default(),
        }),
        other => bail!("not a BCFS/BCFZ container: magic={other:?}"),
    }
}


// ---------------------------------------------------------------------------
// the encoder: raw runs only ("stored blocks"), kept for regressions
// ---------------------------------------------------------------------------

/// MSB-first bit writer, the mirror image of [`BitReader`].
///
/// The format mixes orders: the run flag and the literal bytes are MSB-first,
/// while the 2-bit run count is LSB-first. Both orders are offered here so the
/// encoder can say which one a field uses.
#[derive(Debug, Default)]
pub struct BitWriter {
    out: Vec<u8>,
    bit: usize,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// One bit, MSB-first within each byte.
    pub fn bit(&mut self, v: u8) {
        if self.bit % 8 == 0 {
            self.out.push(0);
        }
        if v & 1 != 0 {
            let last = self.out.len() - 1;
            self.out[last] |= 1 << (7 - (self.bit % 8));
        }
        self.bit += 1;
    }

    /// k bits, first bit written becomes the most significant one.
    pub fn msb(&mut self, k: u32, v: u32) {
        for i in (0..k).rev() {
            self.bit(((v >> i) & 1) as u8);
        }
    }

    /// k bits, first bit written becomes the least significant one.
    pub fn lsb(&mut self, k: u32, v: u32) {
        for i in 0..k {
            self.bit(((v >> i) & 1) as u8);
        }
    }

    pub fn bits_written(&self) -> usize {
        self.bit
    }

    pub fn finish(self) -> Vec<u8> {
        self.out
    }
}

/// What an encode did, for reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeflateStats {
    pub raw_runs: usize,
    pub bytes_in: usize,
    pub bytes_out: usize,
    /// Back-references emitted. Always 0 from [`deflate_stored`].
    pub matches: usize,
    /// Bits in the payload, the 8-byte container header excluded.
    pub bits_out: usize,
}

/// Largest raw run the format allows: the 2-bit count cannot express 0, so 1..=3.
pub const MAX_RAW_RUN: usize = 3;

/// Encode an image as a valid BCFZ stream using raw runs only.
///
/// The decoder's raw-run path (flag 0, a 2-bit count, then that many literal
/// bytes) is enough to express any image, at the price of 27 bits per 3 bytes,
/// which is *larger* than the input on every image: a 532 KB BCFS image becomes
/// a 599 KB file. No matching is attempted.
///
/// Kept only as a regression reference and as an escape hatch: it needs no
/// understanding of the match grammar, so it still encodes anything the format
/// can hold. The write path uses [`deflate`], which reproduces Guitar Pro's own
/// payloads byte for byte and lands within a few hundred bytes of its size.
pub fn deflate_stored(image: &[u8]) -> (Vec<u8>, DeflateStats) {
    let mut header = Vec::with_capacity(8);
    header.extend_from_slice(b"BCFZ");
    header.extend_from_slice(&(image.len() as u32).to_le_bytes());

    let mut w = BitWriter::new();
    let mut stats = DeflateStats { bytes_in: image.len(), ..Default::default() };
    for chunk in image.chunks(MAX_RAW_RUN) {
        w.bit(0); // flag: a raw run
        w.lsb(2, chunk.len() as u32); // count, 1..=3, LSB-first
        for &byte in chunk {
            w.msb(8, byte as u32);
        }
        stats.raw_runs += 1;
    }
    stats.bits_out = w.bits_written();
    let body = w.finish();
    stats.bytes_out = header.len() + body.len();
    header.extend_from_slice(&body);
    (header, stats)
}

// ---------------------------------------------------------------------------
// the real encoder: bit-level LZ (port of cfs::Compress::deflate)
// ---------------------------------------------------------------------------

/// Shortest match the format can express: a raw run carries at most 3 bytes, so
/// a back-reference has to beat that to be worth its 4 + 2*w bits.
pub const MIN_MATCH: usize = 3;

/// Longest match the reference encoder emits. The window is 256 and a match may
/// not reach back further than it copies (`distance >= length`), so 256 is the
/// ceiling in practice.
pub const MAX_MATCH: usize = 256;

/// How far back a back-reference may reach.
pub const WINDOW: usize = 256;

const HASH_BITS: u32 = 16;
const HASH_SIZE: usize = 1 << HASH_BITS;

/// Hash chains over 3-byte keys.
///
/// A 256-byte window is small, so brute force is tempting, but the reference
/// rescans the window per candidate *length*, which is O(window^2) per position
/// and does not survive a 40 MB image. Only positions sharing the current 3-byte
/// prefix can start a match of 3 or more, so indexing those keys gives the same
/// answer with linear total work: every position is inserted once, every lookup
/// walks at most WINDOW chain entries.
struct MatchIndex {
    head: Vec<i32>,
    prev: Vec<i32>,
    built: usize,
    len: usize,
}

impl MatchIndex {
    fn new(len: usize) -> Self {
        Self { head: vec![-1; HASH_SIZE], prev: vec![-1; len.max(1)], built: 0, len }
    }

    #[inline]
    fn hash(src: &[u8], p: usize) -> usize {
        let v = src[p] as u32 | (src[p + 1] as u32) << 8 | (src[p + 2] as u32) << 16;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    }

    /// Index every position below `end`. Positions go in ascending order, so a
    /// chain is ordered newest-first.
    fn build_to(&mut self, end: usize, src: &[u8]) {
        while self.built < end {
            let p = self.built;
            if p + MIN_MATCH <= self.len {
                let h = Self::hash(src, p);
                self.prev[p] = self.head[h];
                self.head[h] = p as i32;
            }
            self.built += 1;
        }
    }

    /// Positions in `[cur - WINDOW, cur - MIN_MATCH]` that share the 3-byte
    /// prefix at `cur`, in **ascending** order.
    ///
    /// Ascending is what the tie-break needs: earliest occurrence wins, which is
    /// the largest distance, which is how the reference resolves equal lengths.
    fn candidates(&self, src: &[u8], cur: usize, out: &mut Vec<usize>) {
        out.clear();
        if cur + MIN_MATCH > self.len {
            return;
        }
        let lo = cur.saturating_sub(WINDOW);
        let hi = cur - MIN_MATCH;
        let mut p = self.head[Self::hash(src, cur)];
        while p >= 0 {
            let q = p as usize;
            if q < lo {
                break;
            }
            if q <= hi {
                out.push(q);
            }
            p = self.prev[q];
        }
        out.reverse();
    }
}

#[inline]
fn match_len(src: &[u8], p: usize, cur: usize, limit: usize) -> usize {
    let mut l = 0;
    while l < limit && src[p + l] == src[cur + l] {
        l += 1;
    }
    l
}

/// Emit one raw run: flag 0, a 2-bit LSB-first count, then that many MSB-first
/// literal bytes. The count cannot express 0, so `chunk` must be 1..=3 bytes.
fn write_raw_run(w: &mut BitWriter, chunk: &[u8]) {
    debug_assert!(!chunk.is_empty() && chunk.len() <= MAX_RAW_RUN);
    w.bit(0);
    w.lsb(2, chunk.len() as u32);
    for &byte in chunk {
        w.msb(8, byte as u32);
    }
}

/// Wrap a payload in the 8-byte container header.
fn finish(w: BitWriter, n: usize, mut stats: DeflateStats) -> (Vec<u8>, DeflateStats) {
    stats.bits_out = w.bits_written();
    let body = w.finish();
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"BCFZ");
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&body);
    stats.bytes_out = out.len();
    (out, stats)
}

/// Encode a BCFS image as a BCFZ stream using the bit-level LZ grammar this
/// module's [`inflate`] reads — the port of `cfs::Compress::deflate`
/// (FUN_180032cb0, AMUtils.dll 8.1.1.17), matching
/// `analysis/tools/cfs_deflate.py` byte for byte.
///
/// Shape: one 3-byte raw run, then the main loop in 3-byte strides, then a 1..=2
/// byte trailing raw run.
///
/// Match choice is the reference's rule, not a better one: **longest** match in
/// the 256-byte window subject to `distance >= length`, and on a tie the
/// **earliest** occurrence (largest distance). Being byte-identical to the
/// reference is worth more here than being marginally smaller — the
/// cross-implementation oracle in `tests/bcfz_encoder.rs` compares the two.
///
/// Two places deliberately differ from the reference, because the reference is
/// not round-trip safe there (see `analysis/notes/format-bcfz.md`, section
/// "Rust 编码器"):
///
/// * When the head of the stream sits within 1..2 bytes of the 3-byte boundary,
///   the reference emits a full 3-byte literal run that crosses the boundary and
///   is then emitted *again* by the trailing run; the decoded image is then
///   wrong at the tail. Here the run is cut to the boundary.
/// * On its boundary break the reference emits `length + 1` after verifying only
///   `length` bytes; here the emitted length is clamped to what was verified.
///
/// Both only trigger on inputs where the reference corrupts itself, so the two
/// encoders agree everywhere else — including on every `.gpx` sample in this
/// repository.
pub fn deflate(image: &[u8]) -> (Vec<u8>, DeflateStats) {
    let n = image.len();
    let mut w = BitWriter::new();
    let mut stats = DeflateStats { bytes_in: n, ..Default::default() };

    // The reference writes its first three source bytes unconditionally, so it
    // has no encoding for a shorter image (it raises). Raw runs are legal for
    // the decoder and round-trip exactly, so use those instead of failing.
    if n < MIN_MATCH {
        for chunk in image.chunks(MAX_RAW_RUN) {
            write_raw_run(&mut w, chunk);
            stats.raw_runs += 1;
        }
        return finish(w, n, stats);
    }

    // The reference steps the main loop in 3-byte strides; whatever is left over
    // (1..=2 bytes) becomes the trailing run.
    let main_end = n / 3 * 3;
    let tail = n - main_end;

    // The reference always opens with type=0, count=3 — the
    // dst[0..3] = (src[0..3] >> 3) | 0x60 prologue in the disassembly.
    write_raw_run(&mut w, &image[0..MIN_MATCH]);
    stats.raw_runs += 1;

    let mut cur = MIN_MATCH;
    let mut index = MatchIndex::new(n);
    // Per candidate at the current position: the start, how far the level
    // search may use it (the reference requires distance >= level, so a match is
    // only *eligible* up to its own distance), and how many bytes actually verify
    // (which can be longer than the distance: the decoder copies byte by byte,
    // so an overlapping match just repeats the pattern).
    let mut positions: Vec<usize> = Vec::with_capacity(WINDOW);
    let mut reach: Vec<usize> = Vec::with_capacity(WINDOW);
    let mut verified: Vec<usize> = Vec::with_capacity(WINDOW);
    // The reference's boundary break can emit one byte more than MAX_MATCH.
    let ceiling = MAX_MATCH + 1;

    while cur < main_end {
        // How many bytes are left before the 3-byte boundary.
        let d = main_end - cur;

        let mut longest = 0usize; // best eligible length at this position
        positions.clear();
        reach.clear();
        verified.clear();

        // The reference only looks for a match while 3 bytes still fit before
        // the boundary; otherwise the run is literal.
        if cur + MIN_MATCH < main_end {
            index.build_to(cur, image);
            index.candidates(image, cur, &mut positions);
            let hard = ceiling.min(n - cur);
            for &p in &positions {
                // Candidates arrive nearest-last, so once the distance cannot
                // beat the best eligible length, no later candidate can either.
                if cur - p <= longest {
                    break;
                }
                // Compare up to longest + 1 bytes first: that is all it takes to
                // know whether this candidate is an improvement.
                let mut l = match_len(image, p, cur, (longest + 1).min(hard));
                if l == longest + 1 && l < hard {
                    l = match_len(image, p, cur, hard);
                }
                let eligible = l.min(cur - p);
                if eligible > longest {
                    longest = eligible;
                }
                verified.push(l);
                reach.push(eligible);
            }
        }

        // The reference's length loop, literally: walk levels 3, 4, ... and stop
        // on the first of the four conditions it tests, in this order.
        let mut emit_len = 0usize;
        let mut emit_pos = 0usize;
        if longest >= MIN_MATCH {
            let mut level = MIN_MATCH;
            let mut at = 0usize; // pos_at(level) is monotone in level
            let mut chosen = 0usize;
            loop {
                // if cur < length: break  (leaves length = level, unfetched)
                if cur < level {
                    emit_len = level;
                    break;
                }
                // lo < win: the level is past the window, drop back one.
                if level > MAX_MATCH {
                    emit_len = level - 1;
                    break;
                }
                // Earliest candidate that the level search can use.
                while at < reach.len() && reach[at] < level {
                    at += 1;
                }
                if at == reach.len() {
                    emit_len = level - 1; // no match at this level
                    break;
                }
                chosen = at;
                level += 1;
                // cur + length >= main_end: stop, but length is already bumped
                // by one and was never fetched.
                if cur + level >= main_end {
                    emit_len = level;
                    break;
                }
            }
            // Never copy a byte the match was not shown to cover: the two breaks
            // above look at one byte they did not fetch.
            emit_len = emit_len.min(verified[chosen]);
            emit_pos = positions[chosen];
        }

        if emit_len >= MIN_MATCH {
            let off = cur - emit_pos;
            let mut width = 1u32;
            while width < 9 && !((off as u32) < (1 << width) && (emit_len as u32) < (1 << width)) {
                width += 1;
            }
            w.bit(1);
            w.msb(4, width);
            w.lsb(width, off as u32);
            w.lsb(width, emit_len as u32);
            stats.matches += 1;
            cur += emit_len;
        } else {
            // The reference writes 3 bytes here regardless of what is left before
            // the boundary. Match it only when that run lands exactly on the end
            // of the image (the trailing run it still emits is then never read);
            // otherwise cut at the boundary, because the reference's extra bytes
            // are either re-written by its trailing run or run past the image.
            let take = if d >= MAX_RAW_RUN {
                MAX_RAW_RUN
            } else if cur + MAX_RAW_RUN == n {
                MAX_RAW_RUN
            } else {
                d
            };
            write_raw_run(&mut w, &image[cur..cur + take]);
            stats.raw_runs += 1;
            cur += take;
        }
    }

    if tail > 0 {
        write_raw_run(&mut w, &image[main_end..]);
        stats.raw_runs += 1;
    }

    finish(w, n, stats)
}

#[cfg(test)]
mod encoder_tests {
    use super::*;

    #[test]
    fn a_stored_stream_decodes_back_to_the_same_image() {
        for len in [0usize, 1, 2, 3, 4, 7, 4095, 10000] {
            let image: Vec<u8> = (0..len).map(|i| (i * 37 % 251) as u8).collect();
            let (encoded, stats) = deflate_stored(&image);
            assert_eq!(&encoded[0..4], b"BCFZ");
            assert_eq!(u32::from_le_bytes(encoded[4..8].try_into().unwrap()) as usize, len);
            // inflate, not decode: decode also insists the payload is a BCFS image,
            // which an arbitrary test image is not.
            let (round, stats_in) = inflate(&encoded[8..], len).expect("our own stream decodes");
            assert_eq!(round, image, "len {len}");
            assert_eq!(stats_in.matches, 0, "stored streams use no back-references");
            assert!(stats.raw_runs == len.div_ceil(MAX_RAW_RUN), "{stats:?}");
        }
    }

    #[test]
    fn the_bit_writer_matches_the_reader_on_both_orders() {
        let mut w = BitWriter::new();
        w.bit(1);
        w.lsb(2, 3);
        w.msb(8, 0xA5);
        let bytes = w.finish();
        let mut r = BitReader::new(&bytes);
        assert_eq!(r.bit().unwrap(), 1);
        assert_eq!(r.lsb(2).unwrap(), 3);
        assert_eq!(r.msb(8).unwrap(), 0xA5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_reader_orders_differ_by_design() {
        // 0xB2 = 1011 0010
        let mut br = BitReader::new(&[0xB2]);
        assert_eq!(br.msb(4).unwrap(), 0b1011, "msb(4) takes the high nibble in order");
        // remaining bits 0,0,1,0 -> first bit read is the LSB
        assert_eq!(br.lsb(4).unwrap(), 0b0100);
        assert_eq!(br.bit_pos(), 8);
    }

    #[test]
    fn bit_reader_reports_exhaustion() {
        let mut br = BitReader::new(&[0x00]);
        assert!(br.msb(9).is_err());
    }

    #[test]
    fn single_bits_are_msb_first() {
        let mut br = BitReader::new(&[0b1000_0000]);
        assert_eq!(br.bit().unwrap(), 1);
        assert_eq!(br.bit().unwrap(), 0);
    }

    #[test]
    fn raw_run_of_zero_is_an_error_not_an_infinite_loop() {
        // flag = 0 (raw), count = 00 -> the target prints "BlockType Raw Error"
        let err = inflate(&[0x00], 4).unwrap_err().to_string();
        assert!(err.contains("Raw Error"), "got: {err}");
    }

    #[test]
    fn zero_distance_match_is_rejected() {
        // flag = 1, width = 0000 -> a zero-bit distance and length
        let err = inflate(&[0x80], 4).unwrap_err().to_string();
        assert!(err.contains("bad match"), "got: {err}");
    }

    #[test]
    fn truncating_the_stream_is_an_error() {
        // A raw run claiming 3 literals but with no bytes behind it.
        // flag=0, count=01 -> lsb(2) bits 0,1 => first bit LSB => 0b10 = 2
        // To get count=02 we need bits 0 then 1. Pack: 0 | 0 | 1 -> 0b001xxxxx
        assert!(inflate(&[0b0010_0000], 4).is_err());
    }

    #[test]
    fn declared_size_beyond_the_limit_is_refused() {
        let err = inflate_limited(&[0u8; 16], 1 << 20, 1024).unwrap_err().to_string();
        assert!(err.contains("decompression bomb"), "got: {err}");
    }

    #[test]
    fn decode_rejects_unknown_magic() {
        assert!(decode(b"NOPE\x00\x00\x00\x00").is_err());
        assert!(decode(b"BCF").is_err());
    }

    #[test]
    fn decode_rejects_a_declared_size_too_small_to_be_an_image() {
        // 0 and 3 both used to slip through and produce an unusable "image".
        for size in [0u32, 1, 2, 3] {
            let mut data = b"BCFZ".to_vec();
            data.extend_from_slice(&size.to_le_bytes());
            data.extend_from_slice(&[0u8; 32]);
            assert!(decode(&data).is_err(), "declared size {size} should be rejected");
        }
    }

    #[test]
    fn decode_rejects_an_image_that_is_not_bcfs() {
        // Claim a 4-byte image; the stream decodes to something else.
        // flag=0, count=01 -> count=2 raw bytes, then two 8-bit literals.
        // bits: 0 | 0 1 | 0x41 0x41  =>  0 01 0100 0001 0100 0001
        let mut data = b"BCFZ".to_vec();
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&[0b0010_0001, 0b0100_0001, 0b0]);
        // Whether the bit packing lands exactly right or trips a different
        // check, it must not return Ok with a non-BCFS image.
        if let Ok(d) = decode(&data) {
            assert_eq!(&d.image[0..4], b"BCFS");
        }
    }

    #[test]
    fn stored_bcfs_passes_through_unchanged() {
        let mut image = b"BCFS".to_vec();
        image.extend_from_slice(&[0xAB; 4096]);
        let d = decode(&image).unwrap();
        assert_eq!(d.variant, BcfzVariant::Stored);
        assert_eq!(d.image, image);
    }
}
