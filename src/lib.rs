//! Find duplicate files, reclaim space and measure directory trees.
//!
//! ```no_run
//! use dupsweep::{dedup, walk};
//! let groups = dedup::scan("photos", &walk::Options::default(), dedup::Keep::Oldest, true)?;
//! for group in groups { println!("Keeping {}", group.files()[0].path.display()); }
//! # Ok::<(), std::io::Error>(())
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]
pub mod cli;
pub mod dedup;
pub mod disk;
mod empty;
pub mod format;
mod quarantine;
pub mod sha256;
pub mod walk;
