//! Duplicate detection and explicit cleanup.
use crate::{
    sha256,
    walk::{self, Entry, Options},
};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Which member to retain. Ties use path order.
#[derive(Debug)]
pub enum Keep {
    /// Earliest modification time.
    Oldest,
    /// Latest modification time.
    Newest,
    /// Fewest encoded path bytes.
    ShortestPath,
    /// Most encoded path bytes.
    LongestPath,
    /// First traversal match.
    First,
    /// Prefer files beneath this directory.
    PreferDir(PathBuf),
}
impl Keep {
    fn compare(&self, a: &Entry, b: &Entry) -> Ordering {
        let len = |f: &Entry| f.path.as_os_str().len();
        match self {
            Self::Oldest => a.modified.cmp(&b.modified),
            Self::Newest => b.modified.cmp(&a.modified),
            Self::ShortestPath => len(a).cmp(&len(b)),
            Self::LongestPath => len(b).cmp(&len(a)),
            Self::First => return Ordering::Equal,
            Self::PreferDir(dir) => b.path.starts_with(dir).cmp(&a.path.starts_with(dir)),
        }
        .then_with(|| a.path.cmp(&b.path))
    }
}
/// A group with a common size and full digest.
#[derive(Debug)]
pub struct Group {
    files: Vec<Entry>,
    pub(crate) digest: [u8; 32],
}
impl Group {
    pub(crate) fn validate_pair(&self, f: &Entry) -> io::Result<fs::Metadata> {
        let keep = &self.files[0];
        keep.validate()?;
        f.validate()?;
        if sha256::full(&keep.path)? != self.digest || !equal(&keep.path, &f.path)? {
            return Err(io::Error::other("contents changed since scan"));
        }
        keep.validate()?;
        f.validate()
    }

    /// Retained file first, then redundant copies.
    pub fn files(&self) -> &[Entry] {
        &self.files
    }
    /// Logical bytes occupied by redundant copies.
    pub fn waste(&self) -> u64 {
        self.files[0].size * (self.files.len() - 1) as u64
    }
}
/// Compare regular files in bounded memory.
pub fn equal(a: &Path, b: &Path) -> io::Result<bool> {
    let mut a = File::open(a)?;
    let mut b = File::open(b)?;
    let mut remaining = a.metadata()?.len();
    if remaining != b.metadata()?.len() {
        return Ok(false);
    }
    let mut x = [0; 65536];
    let mut y = [0; 65536];
    while remaining > 0 {
        let n = remaining.min(65536) as usize;
        a.read_exact(&mut x[..n])?;
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(a.read(&mut x)? == 0 && b.read(&mut y)? == 0)
}
fn bucket(
    files: Vec<Entry>,
    hash: fn(&Path) -> io::Result<[u8; 32]>,
) -> io::Result<BTreeMap<[u8; 32], Vec<Entry>>> {
    let mut map = BTreeMap::new();
    for f in files {
        map.entry(hash(&f.path)?).or_insert_with(Vec::new).push(f)
    }
    map.retain(|_, v| v.len() > 1);
    Ok(map)
}
/// Group by size, sample, then full hash. Optionally partition digest matches by bytes.
pub fn scan(
    root: impl AsRef<Path>,
    options: &Options,
    keep: Keep,
    verify: bool,
) -> io::Result<Vec<Group>> {
    let keep = match keep {
        Keep::PreferDir(p) if p.is_relative() && !p.starts_with(root.as_ref()) => {
            Keep::PreferDir(root.as_ref().join(p))
        }
        other => other,
    };
    let mut sizes = BTreeMap::new();
    walk::visit(root.as_ref(), options, |f| {
        sizes.entry(f.size).or_insert_with(Vec::new).push(f)
    })?;
    let mut groups = Vec::new();
    for files in sizes.into_values().rev().filter(|v| v.len() > 1) {
        for sample in bucket(files, sha256::partial)?.into_values() {
            for (digest, mut files) in bucket(sample, sha256::full)? {
                files.sort_by(|a, b| keep.compare(a, b));
                let mut partitions: Vec<Vec<Entry>> = Vec::new();
                'file: for f in files {
                    for part in &mut partitions {
                        if !verify || equal(&part[0].path, &f.path)? {
                            part.push(f);
                            continue 'file;
                        }
                    }
                    partitions.push(vec![f])
                }
                groups.extend(
                    partitions
                        .into_iter()
                        .filter(|p| p.len() > 1)
                        .map(|files| Group { files, digest }),
                );
            }
        }
    }
    Ok(groups)
}
/// Cleanup method.
#[derive(Clone, Copy, Debug)]
pub enum Mode {
    /// Unlink the redundant path.
    Delete,
    /// Replace the redundant path atomically with a hard link.
    Hardlink,
}
/// Counts for completed operations.
#[derive(Default, Debug)]
pub struct Stats {
    /// Paths changed.
    pub changed: u64,
    /// Logical bytes removed, excluding known remaining Unix links.
    pub reclaimed: u64,
    /// Cross-device replacements skipped.
    pub skipped: u64,
}
/// Apply to a trusted, quiescent tree. Rechecks each pair before mutation.
/// Earlier changes remain committed if a later operation fails.
pub fn apply(groups: &[Group], mode: Mode) -> io::Result<Stats> {
    let mut stats = Stats::default();
    for g in groups {
        let keep = &g.files[0];
        for f in &g.files[1..] {
            let _meta = g.validate_pair(f)?;
            match mode {
                Mode::Delete => fs::remove_file(&f.path)?,
                Mode::Hardlink => {
                    let temp = crate::format::temporary(&f.path);
                    if let Err(e) = fs::hard_link(&keep.path, &temp) {
                        #[cfg(unix)]
                        let cross = e.raw_os_error() == Some(18);
                        #[cfg(windows)]
                        let cross = e.raw_os_error() == Some(17);
                        #[cfg(not(any(unix, windows)))]
                        let cross = false;
                        if cross {
                            eprintln!("warning: skipping cross-device link {}", f.path.display());
                            stats.skipped += 1;
                            continue;
                        }
                        return Err(e);
                    }
                    let result = fs::rename(&temp, &f.path);
                    if result.is_err() {
                        let _ = fs::remove_file(&temp);
                    }
                    result?;
                }
            }
            stats.changed += 1;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if _meta.nlink() > 1 {
                    continue;
                }
            }
            stats.reclaimed += f.size;
        }
    }
    Ok(stats)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn cross_device_does_not_replace_duplicate() -> io::Result<()> {
    use std::{io::Write, os::unix::fs::MetadataExt};
    let tmp = std::env::temp_dir().canonicalize()?;
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() || tmp.metadata()?.dev() == shm.metadata()?.dev() {
        return Ok(());
    }
    let mut files = Vec::new();
    for dir in [shm, tmp.as_path()] {
        let path = crate::format::temporary(&dir.join("file"));
        let mut handle = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Err(e) if dir == shm && e.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
            result => result?,
        };
        handle.write_all(b"data")?;
        drop(handle);
        walk::visit(&path, &Options::default(), |e| files.push(e))?;
    }
    let group = Group {
        digest: sha256::full(&files[0].path)?,
        files,
    };
    let stats = apply(std::slice::from_ref(&group), Mode::Hardlink)?;
    assert_eq!((stats.changed, stats.skipped, stats.reclaimed), (0, 1, 0));
    for entry in group.files() {
        entry.validate()?;
        assert_eq!(fs::read(&entry.path)?, b"data");
        fs::remove_file(&entry.path)?;
    }
    Ok(())
}
