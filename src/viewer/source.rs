//! Chunked, cached file reader for the built-in viewer (F36.9, T130).
//!
//! [`FileSource`] never reads more than one [`PAGE_SIZE`] page at a time and
//! keeps at most [`MAX_CACHED_PAGES`] of them around (an LRU cache, Q173), so
//! opening an arbitrarily large file costs nothing until its content is
//! actually scrolled into view. There is no memory mapping (Q175): `std`'s
//! default Windows share mode already lets other programs read, write or
//! delete the file while it is open, and a mapping would give that up (and
//! fault on a truncate reached through another path). A page that comes back
//! shorter than the reader's recorded length means the file shrank since it
//! was opened; that is treated as the new end of file, with no error
//! (F36.9), and growth is never picked up, since there is no reload in this
//! pass.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// A page's worth of a single read. No single read of the underlying reader
/// ever asks for more than this many bytes (F36.9).
pub const PAGE_SIZE: usize = 64 * 1024;

/// How many pages [`FileSource`] keeps cached at once (1 MiB at the default
/// [`PAGE_SIZE`], Q173).
pub const MAX_CACHED_PAGES: usize = 16;

/// Anything [`FileSource`] can read pages from: a real file, or in tests a
/// `Cursor<Vec<u8>>` or [`SyntheticSource`].
pub trait ReadSeek: Read + Seek {}

impl<T: Read + Seek> ReadSeek for T {}

/// One cached page: its index (byte offset `index * PAGE_SIZE`), its bytes
/// (shorter than [`PAGE_SIZE`] only for the file's last page, or after a
/// shrink is detected) and the tick it was last read at, for LRU eviction.
struct CachedPage {
    index: u64,
    data: Vec<u8>,
    last_used: u64,
}

/// A paged, cached, read-only view of a file (or anything else that is
/// [`Read`] + [`Seek`]). See the module doc comment for the paging and
/// no-mmap rationale.
pub struct FileSource {
    reader: Box<dyn ReadSeek>,
    len: u64,
    cache: Vec<CachedPage>,
    /// Bumped on every page access, so the smallest `last_used` among the
    /// cached pages is always the least recently used one.
    tick: u64,
}

impl FileSource {
    /// Opens `path` for reading. `std::fs::File::open`'s default Windows
    /// share mode already allows other programs read, write and delete
    /// access (Q175), so no `OpenOptionsExt` sharing flags are needed.
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self::new(Box::new(file), len))
    }

    /// The test seam: builds a [`FileSource`] over any [`ReadSeek`] with a
    /// caller-supplied length (which `read` treats as authoritative until a
    /// short page proves the file has shrunk).
    pub fn new(reader: Box<dyn ReadSeek>, len: u64) -> Self {
        Self {
            reader,
            len,
            cache: Vec::with_capacity(MAX_CACHED_PAGES),
            tick: 0,
        }
    }

    /// The file's length as last known: the length read at [`FileSource::open`]
    /// time, reduced if a later read has since proven the file shorter
    /// (F36.9). Never increased: growth is not picked up in this pass.
    ///
    /// This is a byte count, not a collection length, so there is
    /// deliberately no `is_empty`.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Returns the bytes `[start, min(start + max, len))`, assembled from
    /// one or more cached pages. Returns an empty `Vec` once `start >= len`.
    /// An I/O error from the underlying reader is returned as is, and
    /// nothing is cached for the page that failed.
    pub fn read(&mut self, start: u64, max: usize) -> io::Result<Vec<u8>> {
        if start >= self.len {
            return Ok(Vec::new());
        }
        let mut end = start.saturating_add(max as u64).min(self.len);
        let mut out = Vec::with_capacity((end - start) as usize);
        let mut pos = start;
        while pos < end {
            let page_index = pos / PAGE_SIZE as u64;
            let slot = self.ensure_page(page_index)?;
            // Loading the page may have discovered the file is shorter than
            // previously thought; re-clip the end of the requested range.
            end = end.min(self.len);
            if pos >= end {
                break;
            }
            let page_start = page_index * PAGE_SIZE as u64;
            let offset_in_page = (pos - page_start) as usize;
            let page = &self.cache[slot].data;
            if offset_in_page >= page.len() {
                // The page is shorter than this offset needs; there is
                // nothing more to read (the shrink above already caught up
                // `end`, so this is just the loop's own exit).
                break;
            }
            let available = page.len() - offset_in_page;
            let take = available.min((end - pos) as usize);
            out.extend_from_slice(&page[offset_in_page..offset_in_page + take]);
            pos += take as u64;
        }
        Ok(out)
    }

    /// Makes sure `page_index` is cached, loading it from the underlying
    /// reader if it is not, and returns its slot in `self.cache`. Evicts the
    /// least recently used page first if the cache is already full.
    fn ensure_page(&mut self, page_index: u64) -> io::Result<usize> {
        if let Some(slot) = self.cache.iter().position(|p| p.index == page_index) {
            self.tick += 1;
            self.cache[slot].last_used = self.tick;
            return Ok(slot);
        }

        let page_start = page_index * PAGE_SIZE as u64;
        self.reader.seek(SeekFrom::Start(page_start))?;
        let mut buf = vec![0u8; PAGE_SIZE];
        let mut filled = 0usize;
        while filled < PAGE_SIZE {
            let n = self.reader.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);

        // How long this page was expected to be, given what `len` currently
        // says. A short read for a page that was expected to be full (or
        // partially full but longer than what came back) means the file
        // shrank since it was opened, or since the last time this was
        // noticed.
        let expected = if page_start >= self.len {
            0
        } else {
            ((self.len - page_start) as usize).min(PAGE_SIZE)
        };
        if filled < expected {
            // A short page proves the file is no longer as long as `len`
            // said, but `page_start + filled` is only a lower bound on
            // where it now ends (in particular it under-shoots badly when
            // `filled == 0`, which would otherwise take many page-sized
            // steps to converge on the real end). Ask the reader for its
            // actual current end instead.
            let real_end = self.reader.seek(SeekFrom::End(0))?;
            self.len = self.len.min(real_end);
        }

        if self.cache.len() >= MAX_CACHED_PAGES {
            if let Some(evict) = self
                .cache
                .iter()
                .enumerate()
                .min_by_key(|(_, p)| p.last_used)
                .map(|(i, _)| i)
            {
                self.cache.remove(evict);
            }
        }

        self.tick += 1;
        self.cache.push(CachedPage {
            index: page_index,
            data: buf,
            last_used: self.tick,
        });
        Ok(self.cache.len() - 1)
    }
}

/// Shared, clonable handle onto a [`SyntheticSource`]'s counters. Cloning
/// this (not the source itself) is how a test keeps a readable handle on
/// the counters after the source has been boxed as a `Box<dyn ReadSeek>`
/// and moved inside a [`FileSource`], which otherwise has no way to hand
/// the fields on a concrete reader type back out.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct SyntheticStats {
    pub(crate) bytes_read: std::rc::Rc<std::cell::Cell<u64>>,
    pub(crate) max_single_read: std::rc::Rc<std::cell::Cell<usize>>,
}

/// Test helper shared by T130, T132 and T133: a `Read + Seek` of any `len`
/// that computes every byte from its position instead of allocating the
/// whole file, so tests can exercise multi-GiB sources cheaply. Byte `pos`
/// is `b'\n'` when `pos % 64 == 63`, otherwise `b'a' + (pos % 26) as u8`,
/// which gives 64-byte lines. It counts the bytes it has handed out and
/// records the largest single `read` buffer it was ever asked to fill,
/// through a [`SyntheticStats`] handle obtained from [`SyntheticSource::stats`]
/// before the source is boxed, so tests can assert on how much was
/// actually read even through a `FileSource`.
#[cfg(test)]
pub(crate) struct SyntheticSource {
    len: u64,
    pos: u64,
    stats: SyntheticStats,
}

#[cfg(test)]
impl SyntheticSource {
    pub(crate) fn new(len: u64) -> Self {
        Self {
            len,
            pos: 0,
            stats: SyntheticStats::default(),
        }
    }

    /// A clone of this source's stats handle, kept by the test after the
    /// source itself is moved into a `Box<dyn ReadSeek>` (and from there
    /// into a `FileSource`).
    pub(crate) fn stats(&self) -> SyntheticStats {
        self.stats.clone()
    }

    fn byte_at(pos: u64) -> u8 {
        if pos % 64 == 63 {
            b'\n'
        } else {
            b'a' + (pos % 26) as u8
        }
    }
}

#[cfg(test)]
impl Read for SyntheticSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stats
            .max_single_read
            .set(self.stats.max_single_read.get().max(buf.len()));
        let remaining = self.len.saturating_sub(self.pos);
        let n = (buf.len() as u64).min(remaining) as usize;
        for (i, slot) in buf[..n].iter_mut().enumerate() {
            *slot = Self::byte_at(self.pos + i as u64);
        }
        self.pos += n as u64;
        self.stats
            .bytes_read
            .set(self.stats.bytes_read.get() + n as u64);
        Ok(n)
    }
}

#[cfg(test)]
impl Seek for SyntheticSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new_pos = match pos {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(p) => self.len as i64 + p,
            SeekFrom::Current(p) => self.pos as i64 + p,
        };
        if new_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek to a negative position",
            ));
        }
        self.pos = new_pos as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{Cursor, Write};
    use std::rc::Rc;

    fn source_of(bytes: &[u8]) -> FileSource {
        let len = bytes.len() as u64;
        FileSource::new(Box::new(Cursor::new(bytes.to_vec())), len)
    }

    #[test]
    fn read_inside_one_page() {
        let bytes: Vec<u8> = (0..PAGE_SIZE as u32).map(|i| (i % 256) as u8).collect();
        let mut source = source_of(&bytes);
        let got = source.read(10, 20).expect("read");
        assert_eq!(got, bytes[10..30]);
    }

    #[test]
    fn read_across_a_page_boundary() {
        let bytes: Vec<u8> = (0..(PAGE_SIZE * 2) as u32)
            .map(|i| (i % 256) as u8)
            .collect();
        let mut source = source_of(&bytes);
        let start = PAGE_SIZE as u64 - 10;
        let got = source.read(start, 20).expect("read");
        assert_eq!(got, bytes[start as usize..start as usize + 20]);
    }

    #[test]
    fn read_at_and_after_eof() {
        let bytes = b"hello world".to_vec();
        let mut source = source_of(&bytes);
        assert_eq!(
            source.read(bytes.len() as u64, 10).expect("read"),
            Vec::<u8>::new()
        );
        assert_eq!(
            source.read(bytes.len() as u64 + 5, 10).expect("read"),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn max_past_the_end_is_clamped() {
        let bytes = b"hello world".to_vec();
        let mut source = source_of(&bytes);
        let got = source.read(6, 1000).expect("read");
        assert_eq!(got, b"world");
    }

    /// A `ReadSeek` wrapper that records how many times `read` was called
    /// and the largest buffer any single call was asked to fill, through
    /// shared cells so the counts can be inspected after the reader has
    /// been boxed and moved into a [`FileSource`].
    struct ProbeReader<R> {
        inner: R,
        calls: Rc<Cell<u32>>,
        max_single_read: Rc<Cell<usize>>,
    }

    impl<R: Read> Read for ProbeReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.calls.set(self.calls.get() + 1);
            self.max_single_read
                .set(self.max_single_read.get().max(buf.len()));
            self.inner.read(buf)
        }
    }

    impl<R: Seek> Seek for ProbeReader<R> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn repeated_identical_read_makes_no_new_reader_call() {
        let bytes: Vec<u8> = (0..PAGE_SIZE as u32).map(|i| (i % 256) as u8).collect();
        let len = bytes.len() as u64;
        let calls = Rc::new(Cell::new(0u32));
        let reader = ProbeReader {
            inner: Cursor::new(bytes),
            calls: calls.clone(),
            max_single_read: Rc::new(Cell::new(0)),
        };
        let mut source = FileSource::new(Box::new(reader), len);

        let first = source.read(0, 100).expect("read");
        let calls_after_first = calls.get();
        assert!(calls_after_first > 0);

        let second = source.read(0, 100).expect("read");
        assert_eq!(first, second);
        assert_eq!(
            calls.get(),
            calls_after_first,
            "a repeated identical read must not call the underlying reader again"
        );
    }

    #[test]
    fn twenty_distinct_pages_keep_only_sixteen_cached() {
        let len = PAGE_SIZE as u64 * 20;
        let synth = SyntheticSource::new(len);
        let stats = synth.stats();
        let reader = ProbeReader {
            inner: synth,
            calls: Rc::new(Cell::new(0)),
            max_single_read: Rc::new(Cell::new(0)),
        };
        let calls = reader.calls.clone();
        let mut source = FileSource::new(Box::new(reader), len);
        for page in 0..20u64 {
            let _ = source.read(page * PAGE_SIZE as u64, 1).expect("read");
        }
        assert_eq!(source.cache.len(), MAX_CACHED_PAGES);
        let mut cached_indices: Vec<u64> = source.cache.iter().map(|p| p.index).collect();
        cached_indices.sort_unstable();
        assert_eq!(
            cached_indices,
            (4..=19u64).collect::<Vec<_>>(),
            "the cache must hold exactly the 16 most recently touched pages"
        );
        assert!(
            !cached_indices.contains(&0),
            "page 0 was evicted long ago and must not still be cached"
        );

        // Page 0 was evicted long ago; re-reading it must reload rather than
        // panic or silently return stale data, and that reload must really
        // go back to the underlying reader rather than be a cache hit.
        let calls_before = calls.get();
        let bytes_before = stats.bytes_read.get();
        let got = source.read(0, 1).expect("read");
        assert_eq!(got, vec![b'a']);
        assert!(
            calls.get() > calls_before,
            "re-reading an evicted page must call the underlying reader again"
        );
        assert!(
            stats.bytes_read.get() > bytes_before,
            "re-reading an evicted page must read bytes from the underlying reader again"
        );
    }

    /// Proves eviction is driven by recency of use, not by insertion order:
    /// touching an old page again must save it from eviction, and the
    /// least recently used *other* page must be the one that goes instead.
    #[test]
    fn recently_touched_page_survives_eviction_in_its_place() {
        let len = PAGE_SIZE as u64 * 21;
        let mut source = FileSource::new(Box::new(SyntheticSource::new(len)), len);
        for page in 0..20u64 {
            let _ = source.read(page * PAGE_SIZE as u64, 1).expect("read");
        }
        // Cache now holds pages 4..=19, 4 being the least recently used.
        // Touch it again so it becomes the most recently used instead.
        let _ = source.read(4 * PAGE_SIZE as u64, 1).expect("read");
        // Loading a new page must now evict page 5 (now the least recently
        // used), not page 4.
        let _ = source.read(20 * PAGE_SIZE as u64, 1).expect("read");
        let cached_indices: Vec<u64> = source.cache.iter().map(|p| p.index).collect();
        assert!(
            cached_indices.contains(&4),
            "page 4 was just touched and must still be cached"
        );
        assert!(
            !cached_indices.contains(&5),
            "page 5 is now the least recently used and must be the one evicted"
        );
    }

    #[test]
    fn no_underlying_read_exceeds_page_size() {
        let len = PAGE_SIZE as u64 * 4;
        let max_single_read = Rc::new(Cell::new(0usize));
        let reader = ProbeReader {
            inner: SyntheticSource::new(len),
            calls: Rc::new(Cell::new(0)),
            max_single_read: max_single_read.clone(),
        };
        let mut source = FileSource::new(Box::new(reader), len);
        // A read spanning several pages must still never ask the underlying
        // reader for more than one page at a time.
        let got = source.read(0, PAGE_SIZE * 3).expect("read");
        assert_eq!(got.len(), PAGE_SIZE * 3);
        assert_eq!(
            max_single_read.get(),
            PAGE_SIZE,
            "each page load reads exactly one page's worth from the underlying reader"
        );
    }

    #[test]
    fn shrink_detection_sets_len_and_clips_read() {
        let real_len = 70_000u64;
        let claimed_len = 200_000u64;
        let bytes: Vec<u8> = (0..real_len).map(|i| (i % 256) as u8).collect();
        let mut source = FileSource::new(Box::new(Cursor::new(bytes)), claimed_len);
        let got = source.read(65_536, 10_000).expect("read");
        assert_eq!(got.len(), 4_464);
        assert_eq!(source.len(), real_len);
    }

    /// Covers the review's non-blocking finding: a page read of exactly 0
    /// bytes, requested well past the real end of the file (not just one
    /// page past it), must converge `len` to the real end in a single step
    /// by seeking to `SeekFrom::End(0)`, rather than assuming
    /// `page_start + filled` (which, for `filled == 0`, would wrongly claim
    /// the file ends exactly at `page_start`).
    #[test]
    fn far_past_real_end_zero_byte_page_converges_len_in_one_step() {
        let real_len = 70_000u64;
        let claimed_len = 200_000u64;
        let bytes: Vec<u8> = (0..real_len).map(|i| (i % 256) as u8).collect();
        let mut source = FileSource::new(Box::new(Cursor::new(bytes)), claimed_len);

        // Well past the real end (70_000): page_start for this request is
        // 131_072, which is itself far beyond 70_000, so the underlying
        // reader returns a 0-byte page.
        let got = source.read(140_000, 10).expect("read");
        assert_eq!(got, Vec::<u8>::new());
        assert_eq!(
            source.len(),
            real_len,
            "len must converge to the real end in this one call, not just shrink by one page"
        );

        // A follow-up read must see the converged length immediately, not
        // need further calls to keep catching up.
        let got2 = source.read(65_536, 10_000).expect("read");
        assert_eq!(got2.len(), 4_464);
    }

    #[test]
    fn eight_gib_synthetic_source_reads_at_most_three_pages() {
        let len = 8u64 * 1024 * 1024 * 1024;
        let synth = SyntheticSource::new(len);
        let stats = synth.stats();
        let mut source = FileSource::new(Box::new(synth), len);

        let a = source.read(0, 1024).expect("read");
        assert_eq!(a.len(), 1024);

        let b = source.read(4u64 * 1024 * 1024 * 1024, 1024).expect("read");
        assert_eq!(b.len(), 1024);

        let c = source.read(len - 1024, 1024).expect("read");
        assert_eq!(c.len(), 1024);

        assert_eq!(source.cache.len(), 3);
        // Checked through the shared stats handle, which reflects what the
        // underlying reader was actually asked for, not just what ended up
        // cached.
        assert_eq!(
            stats.bytes_read.get(),
            3 * PAGE_SIZE as u64,
            "exactly 3 whole pages must have been read from the underlying reader"
        );
        assert!(stats.max_single_read.get() <= PAGE_SIZE);
    }

    #[test]
    fn open_reads_a_real_file() {
        let mut file = tempfile::NamedTempFile::new().expect("tempfile");
        file.write_all(b"hello from disk").expect("write");
        let mut source = FileSource::open(file.path()).expect("open");
        assert_eq!(source.len(), 15);
        assert_eq!(source.read(0, 5).expect("read"), b"hello");
    }

    #[test]
    fn open_on_missing_path_errors() {
        let missing = std::env::temp_dir().join("commander-viewer-test-does-not-exist.bin");
        assert!(FileSource::open(&missing).is_err());
    }

    #[test]
    fn synthetic_source_computes_bytes_and_tracks_stats() {
        let mut synth = SyntheticSource::new(130);
        let stats = synth.stats();
        let mut buf = [0u8; 70];
        let n = synth.read(&mut buf).expect("read");
        assert_eq!(n, 70);
        assert_eq!(buf[0], b'a');
        assert_eq!(buf[63], b'\n');
        assert_eq!(stats.bytes_read.get(), 70);
        assert_eq!(stats.max_single_read.get(), 70);

        let mut small = [0u8; 10];
        let n2 = synth.read(&mut small).expect("read");
        assert_eq!(n2, 10);
        assert_eq!(stats.bytes_read.get(), 80);
        assert_eq!(
            stats.max_single_read.get(),
            70,
            "unchanged by a smaller read"
        );
    }
}
