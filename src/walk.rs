//! Sorted traversal without following symbolic links.
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Filters shared by disk usage and duplicate scans.
#[derive(Default, Debug)]
pub struct Options {
    /// Minimum bytes, inclusive.
    pub min_size: u64,
    /// Maximum bytes, inclusive.
    pub max_size: Option<u64>,
    /// Count zero-length files.
    pub include_empty: bool,
    /// Visit hidden entries.
    pub include_hidden: bool,
    /// Case-insensitive extensions without leading dots. Empty accepts all.
    pub extensions: Vec<String>,
    /// Skip entries whose relative path contains any of these strings.
    pub exclude: Vec<String>,
    /// Maximum entry depth. The root is at depth zero.
    pub max_depth: Option<usize>,
}
/// Metadata captured during traversal.
#[derive(Debug, Clone)]
pub struct Entry {
    /// File name including the root.
    pub path: PathBuf,
    /// Logical size in bytes.
    pub size: u64,
    /// Modification timestamp.
    pub modified: SystemTime,
    #[cfg(unix)]
    id: (u64, u64),
}
pub(crate) fn linked(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    m.file_type().is_symlink()
}
fn hidden(path: &Path, _m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if _m.file_attributes() & 2 != 0 {
            return true;
        }
    }
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}
pub(crate) fn check_parents(path: &Path) -> io::Result<()> {
    for p in path
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        if linked(&fs::symlink_metadata(p)?) {
            return Err(io::Error::other(format!(
                "linked directory {}",
                p.display()
            )));
        }
    }
    Ok(())
}
impl Entry {
    pub(crate) fn validate(&self) -> io::Result<Metadata> {
        check_parents(&self.path)?;
        let m = fs::symlink_metadata(&self.path)?;
        #[cfg(unix)]
        let same = self.id == (m.dev(), m.ino());
        #[cfg(not(unix))]
        let same = true;
        if !same
            || linked(&m)
            || !m.is_file()
            || m.len() != self.size
            || m.modified()? != self.modified
        {
            return Err(io::Error::other(format!(
                "file changed: {}",
                self.path.display()
            )));
        }
        Ok(m)
    }
}
/// Visit each matching regular file once per Unix inode, in sorted depth-first order.
pub fn visit(root: &Path, o: &Options, mut emit: impl FnMut(Entry)) -> io::Result<()> {
    #[cfg(unix)]
    let mut seen = std::collections::HashSet::new();
    // A trailing slash would make lstat follow a directory symlink.
    let mut stack = vec![(root.components().collect::<PathBuf>(), 0)];
    while let Some((path, depth)) = stack.pop() {
        let m = fs::symlink_metadata(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        if linked(&m)
            || depth > 0
                && (!o.include_hidden && hidden(&path, &m)
                    || o.exclude.iter().any(|s| {
                        path.strip_prefix(root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .contains(s)
                    }))
        {
            continue;
        }
        if m.is_dir() {
            if o.max_depth.is_some_and(|d| depth >= d) {
                continue;
            }
            let start = stack.len();
            for item in fs::read_dir(path)? {
                stack.push((item?.path(), depth + 1))
            }
            stack[start..].sort_unstable_by(|a, b| b.cmp(a));
            continue;
        }
        let size = m.len();
        if !m.is_file()
            || size < o.min_size
            || size == 0 && !o.include_empty
            || o.max_size.is_some_and(|n| size > n)
        {
            continue;
        }
        if !o.extensions.is_empty()
            && !path
                .extension()
                .is_some_and(|x| o.extensions.iter().any(|e| x.eq_ignore_ascii_case(e)))
        {
            continue;
        }
        #[cfg(unix)]
        if m.nlink() > 1 && !seen.insert((m.dev(), m.ino())) {
            continue;
        }
        emit(Entry {
            path,
            size,
            modified: m.modified()?,
            #[cfg(unix)]
            id: (m.dev(), m.ino()),
        });
    }
    Ok(())
}
