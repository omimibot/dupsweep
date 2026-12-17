//! Preview removals in postorder so dry runs account for nested empties.
use crate::{
    format::{self, Format},
    walk::{self, Options},
};
use std::{collections::HashSet, fs, io, path::PathBuf};

pub(crate) fn run(
    paths: Vec<PathBuf>,
    o: &Options,
    files: bool,
    dirs: bool,
    apply: bool,
    fmt: Format,
) -> io::Result<String> {
    let mut roots = Vec::new();
    for path in paths {
        let path: PathBuf = path.components().collect();
        walk::check_parents(&path)?;
        if !walk::linked(&fs::symlink_metadata(&path)?) {
            roots.push(path.canonicalize()?);
        }
    }
    let mut plan = Vec::new();
    let mut removed = HashSet::new();
    for root in &roots {
        let mut stack = vec![(root.clone(), None::<Vec<PathBuf>>)];
        while let Some((path, children)) = stack.pop() {
            if removed.contains(&path) {
                continue;
            }
            let dir = if let Some(children) = children {
                if !dirs
                    || roots.contains(&path)
                    || !children.into_iter().all(|p: PathBuf| removed.contains(&p))
                {
                    continue;
                }
                true
            } else {
                let m = fs::symlink_metadata(&path)?;
                if walk::linked(&m) || o.skip(root, &path, &m) && path != *root {
                    continue;
                }
                if m.is_dir() {
                    let mut children = fs::read_dir(&path)?
                        .map(|e| e.map(|e| e.path()))
                        .collect::<io::Result<Vec<_>>>()?;
                    children.sort_unstable();
                    stack.push((path, Some(children.clone())));
                    stack.extend(children.into_iter().rev().map(|p| (p, None)));
                    continue;
                }
                if !files || !m.is_file() || m.len() != 0 || roots.contains(&path) {
                    continue;
                }
                false
            };
            removed.insert(path.clone());
            plan.push((path, dir));
        }
    }
    let mut report = format::actions(fmt, apply);
    for (path, dir) in plan {
        if apply {
            walk::check_parents(&path)?;
            let m = fs::symlink_metadata(&path)?;
            if walk::linked(&m)
                || if dir {
                    !m.is_dir()
                } else {
                    !m.is_file() || m.len() != 0
                }
            {
                return Err(io::Error::other(format!(
                    "entry changed: {}",
                    path.display()
                )));
            }
            if dir {
                fs::remove_dir(&path)?
            } else {
                fs::remove_file(&path)?
            }
        }
        format::action(
            &mut report,
            fmt,
            if dir { "directory" } else { "file" },
            &path,
        );
    }
    Ok(format::finish_actions(report, fmt))
}
