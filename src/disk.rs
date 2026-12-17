//! Logical disk usage with bounded file rankings.
use crate::walk::{self, Options};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

/// Rankings sorted by decreasing size then ascending name.
#[derive(Debug, Default)]
pub struct Report {
    /// Total logical bytes.
    pub bytes: u64,
    /// Number of matching files.
    pub count: u64,
    /// Largest files.
    pub files: Vec<(u64, PathBuf)>,
    /// Largest directory subtrees including the root.
    pub dirs: Vec<(u64, PathBuf)>,
    /// Extension totals, folded to ASCII lowercase.
    pub exts: Vec<(u64, String)>,
}
fn rank<T: Ord>(map: BTreeMap<T, u64>, limit: usize) -> Vec<(u64, T)> {
    let mut best = BTreeSet::new();
    for (key, n) in map {
        best.insert((Reverse(n), key));
        if best.len() > limit {
            best.pop_last();
        }
    }
    best.into_iter().map(|(n, k)| (n.0, k)).collect()
}
/// Measure filtered files without reading their contents.
pub fn analyze(
    root: impl AsRef<Path>,
    options: &Options,
    top: usize,
    dirs: usize,
    exts: usize,
) -> io::Result<Report> {
    let root = root.as_ref();
    let mut report = Report::default();
    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    // Sorted depth-first traversal finishes each subtree before its next sibling.
    let mut active: Vec<(PathBuf, u64)> = Vec::new();
    let mut finish = |active: &mut Vec<(PathBuf, u64)>| {
        let (path, size) = active.pop().unwrap();
        if let Some(parent) = active.last_mut() {
            parent.1 += size
        }
        directories.insert((Reverse(size), path));
        if directories.len() > dirs {
            directories.pop_last();
        }
    };
    let mut extensions = BTreeMap::new();
    walk::visit(root, options, |f| {
        report.bytes += f.size;
        report.count += 1;
        if dirs > 0 && f.path != root {
            while active
                .last()
                .is_some_and(|(dir, _)| !f.path.starts_with(dir))
            {
                finish(&mut active)
            }
            if active.is_empty() {
                active.push((root.to_owned(), 0))
            }
            let mut parent = &active.last().unwrap().0;
            let relative = f.path.parent().unwrap().strip_prefix(parent).unwrap();
            for part in relative {
                let next = parent.join(part);
                active.push((next, 0));
                parent = &active.last().unwrap().0;
            }
            active.last_mut().unwrap().1 += f.size;
        }
        if exts > 0 {
            let ext = f
                .path
                .extension()
                .map(|x| x.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            *extensions.entry(ext).or_default() += f.size;
        }
        files.insert((Reverse(f.size), f.path));
        if files.len() > top {
            files.pop_last();
        }
    })?;
    report.files = files.into_iter().map(|(n, p)| (n.0, p)).collect();
    while !active.is_empty() {
        finish(&mut active)
    }
    report.dirs = directories.into_iter().map(|(n, p)| (n.0, p)).collect();
    report.exts = rank(extensions, exts);
    Ok(report)
}
