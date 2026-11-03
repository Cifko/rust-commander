//! Built-in file viewer (F36, T130-T134): a read-only Text/Hex viewer that
//! opens in its own OS window instead of running the file's association.
//!
//! `source.rs` (T130) holds [`FileSource`], a chunked/paged, LRU-cached
//! reader used so that a multi-GB file never has to be read into memory at
//! once (F36.9, Q173, Q175). Later tasks (T131-T134) add the `Viewer`
//! model, the key mapping and the egui window on top of it.

pub mod source;

pub use source::{FileSource, ReadSeek, MAX_CACHED_PAGES, PAGE_SIZE};
