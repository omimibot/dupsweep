//! A write-ahead manifest keeps partial moves recoverable.
use crate::{
    dedup::{Group, Stats},
    format::{self, json, Format},
    sha256, walk,
};
use std::{
    fmt::Write,
    fs, io,
    path::{Component, Path, PathBuf},
};

fn invalid() -> io::Error {
    io::Error::other("invalid quarantine manifest")
}
fn name(p: &Path) -> io::Result<&str> {
    p.to_str()
        .ok_or_else(|| io::Error::other("quarantine requires UTF-8 paths"))
}
fn digest(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        write!(s, "{b:02x}").unwrap()
    }
    s
}
fn metadata(p: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(p) {
        Ok(m) if walk::linked(&m) => Err(io::Error::other(format!(
            "refusing linked path {}",
            p.display()
        ))),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
// Resolve the existing prefix without following links, even for a missing destination.
fn directory(p: &Path) -> io::Result<PathBuf> {
    if p.as_os_str().is_empty() {
        return Err(io::Error::other("empty directory path"));
    }
    let absolute: PathBuf = std::env::current_dir()?.join(p).components().collect();
    let mut existing = absolute.as_path();
    for ancestor in absolute.ancestors() {
        match metadata(ancestor)? {
            Some(m) if !m.is_dir() => return Err(io::Error::other("expected a directory")),
            None => existing = ancestor.parent().ok_or_else(invalid)?,
            _ => (),
        }
    }
    let tail = absolute.strip_prefix(existing).map_err(|_| invalid())?;
    if tail.components().any(|c| c == Component::ParentDir) {
        return Err(io::Error::other("ambiguous missing directory"));
    }
    let base = existing.canonicalize()?;
    Ok(if tail.as_os_str().is_empty() {
        base
    } else {
        base.join(tail)
    })
}
struct Record {
    original: PathBuf,
    stored: PathBuf,
    keeper: PathBuf,
    size: u64,
    hash: String,
}
impl Record {
    fn verify(&self, path: &Path) -> io::Result<()> {
        if !metadata(path)?.is_some_and(|m| m.is_file() && m.len() == self.size)
            || digest(&sha256::full(path)?) != self.hash
        {
            return Err(io::Error::other(format!(
                "SHA-256 verification failed: {}",
                path.display()
            )));
        }
        Ok(())
    }
    fn transfer(&self, from: &Path, to: &Path, force: bool) -> io::Result<()> {
        fs::create_dir_all(to.parent().ok_or_else(invalid)?)?;
        walk::check_parents(to)?;
        walk::check_parents(from)?;
        if let Some(m) = metadata(to)? {
            if !force || !m.is_file() {
                return Err(io::Error::other(format!(
                    "refusing to overwrite {}",
                    to.display()
                )));
            }
        }
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 }) => (),
            Err(e) => return Err(e),
        }
        let tmp = format::temporary(to);
        let mut out = fs::File::options()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let result = (|| {
            let mut input = fs::File::open(from)?;
            out.set_permissions(input.metadata()?.permissions())?;
            io::copy(&mut input, &mut out)?;
            out.sync_all()?;
            drop(out);
            self.verify(&tmp)?;
            self.verify(from)?;
            fs::rename(&tmp, to)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        fs::remove_file(from)
    }
}

pub(crate) fn store(
    root: &Path,
    q: &Path,
    groups: &[Group],
    apply: bool,
    output: Option<&Path>,
) -> io::Result<Option<Stats>> {
    let q = directory(q)?;
    let base = root.canonicalize()?;
    if q.starts_with(&base) {
        return Err(io::Error::other("quarantine must be outside the scan root"));
    }
    if q.exists() && fs::read_dir(&q)?.next().is_some() {
        return Err(io::Error::other("quarantine directory must be empty"));
    }
    if let Some(out) = output {
        if directory(
            out.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?
        .starts_with(&q)
        {
            return Err(io::Error::other("report conflicts with quarantine"));
        }
    }
    let mut manifest = format!(
        r#"{{"schema_version":"1.0","root":{},"entries":["#,
        json(name(&base)?)
    );
    let mut plan = Vec::new();
    for g in groups {
        let keeper = g.files()[0].path.canonicalize()?;
        for f in &g.files()[1..] {
            let original = f.path.canonicalize()?;
            let rel = original.strip_prefix(&base).map_err(|_| invalid())?;
            let stored = Path::new("files").join(rel);
            let hash = digest(&g.digest);
            if !plan.is_empty() {
                manifest.push(',')
            }
            write!(
                manifest,
                r#"{{"original_path":{},"quarantined_path":{},"keeper_path":{},"size":{},"sha256":"{hash}"}}"#,
                json(name(&original)?), json(name(&stored)?), json(name(&keeper)?), f.size
            ).unwrap();
            plan.push((
                g,
                f,
                Record {
                    original,
                    stored,
                    keeper: keeper.clone(),
                    size: f.size,
                    hash,
                },
            ));
        }
    }
    if !apply {
        return Ok(None);
    }
    manifest.push_str("]}\n");
    fs::create_dir_all(&q)?;
    format::output(&q.join("manifest.json"), &manifest)?;
    let mut stats = Stats::default();
    for (g, f, r) in plan {
        g.validate_pair(f)?;
        let dest = q.join(&r.stored);
        r.transfer(&r.original, &dest, false)?;
        stats.changed += 1;
    }
    Ok(Some(stats))
}

// Read only the schema and escaping emitted by this version. Reject unknown fields.
struct Reader<'a>(&'a str);
impl Reader<'_> {
    fn take(&mut self, prefix: &str) -> io::Result<()> {
        self.0 = self
            .0
            .trim_start()
            .strip_prefix(prefix)
            .ok_or_else(invalid)?;
        Ok(())
    }
    fn string(&mut self) -> io::Result<String> {
        self.take("\"")?;
        let mut chars = self.0.chars();
        let mut s = String::new();
        loop {
            match chars.next().ok_or_else(invalid)? {
                '"' => {
                    self.0 = chars.as_str();
                    return Ok(s);
                }
                '\\' => match chars.next().ok_or_else(invalid)? {
                    c @ ('"' | '\\') => s.push(c),
                    'u' => {
                        let mut n = 0;
                        for _ in 0..4 {
                            n = n * 16
                                + chars
                                    .next()
                                    .and_then(|c| c.to_digit(16))
                                    .ok_or_else(invalid)?;
                        }
                        s.push(char::from_u32(n).ok_or_else(invalid)?);
                    }
                    _ => return Err(invalid()),
                },
                c if c < ' ' => return Err(invalid()),
                c => s.push(c),
            }
        }
    }
    fn record(&mut self) -> io::Result<Record> {
        self.take(r#"{"original_path":"#)?;
        let original = self.string()?.into();
        self.take(r#","quarantined_path":"#)?;
        let stored = self.string()?.into();
        self.take(r#","keeper_path":"#)?;
        let keeper = self.string()?.into();
        self.take(r#","size":"#)?;
        let (n, rest) = self.0.split_once(',').ok_or_else(invalid)?;
        let size = n.trim().parse().map_err(|_| invalid())?;
        self.0 = rest;
        self.take(r#""sha256":"#)?;
        let hash = self.string()?;
        self.take("}")?;
        Ok(Record {
            original,
            stored,
            keeper,
            size,
            hash,
        })
    }
}

pub(crate) fn restore(q: &Path, apply: bool, force: bool, fmt: Format) -> io::Result<String> {
    let q = directory(q)?;
    let manifest = q.join("manifest.json");
    if !metadata(&manifest)?.is_some_and(|m| m.is_file()) {
        return Err(io::Error::other("expected regular manifest.json"));
    }
    let data = fs::read_to_string(manifest)?;
    let mut reader = Reader(&data);
    reader.take(r#"{"schema_version":"1.0","root":"#)?;
    let root = PathBuf::from(reader.string()?);
    if !root.is_absolute()
        || root.components().any(|c| c == Component::ParentDir)
        || q.starts_with(&root)
    {
        return Err(invalid());
    }
    reader.take(r#","entries":["#)?;
    let mut plan = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while !reader.0.trim_start().starts_with(']') {
        if !seen.is_empty() {
            reader.take(",")?
        }
        let r = reader.record()?;
        let rel = r.original.strip_prefix(&root).map_err(|_| invalid())?;
        if rel.as_os_str().is_empty()
            || rel.components().any(|c| !matches!(c, Component::Normal(_)))
            || r.stored != Path::new("files").join(rel)
            || !r.keeper.starts_with(&root)
            || r.keeper == r.original
            || !seen.insert(r.original.clone())
        {
            return Err(invalid());
        }
        let src = q.join(&r.stored);
        directory(src.parent().ok_or_else(invalid)?)?;
        directory(r.original.parent().ok_or_else(invalid)?)?;
        if metadata(&src)?.is_none() {
            // Already restored, or a move stopped before reaching this record.
            r.verify(&r.original)?;
            continue;
        }
        r.verify(&src)?;
        if let Some(m) = metadata(&r.original)? {
            if !force || !m.is_file() {
                return Err(io::Error::other(format!(
                    "refusing to overwrite {}",
                    r.original.display()
                )));
            }
        }
        plan.push((r, src));
    }
    reader.take("]}")?;
    if !reader.0.trim().is_empty() {
        return Err(invalid());
    }
    let mut report = format::actions(fmt, apply);
    for (r, src) in plan {
        if apply {
            r.verify(&src)?;
            r.transfer(&src, &r.original, force)?
        }
        format::action(&mut report, fmt, "restore", &r.original);
    }
    Ok(format::finish_actions(report, fmt))
}
