//! Deterministic reports and atomic file output.
use crate::{
    dedup::{Group, Stats},
    disk::Report,
    walk,
};
use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
/// Report encoding.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Human-readable text.
    Text,
    /// JSON schema 1.0.
    Json,
    /// Quoted comma-separated rows.
    Csv,
}
/// Format bytes using binary units.
pub fn human(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if n < 1024.0 || unit == "TiB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{n:.2} {unit}")
            };
        }
        n /= 1024.0;
    }
    unreachable!()
}
pub(crate) fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}
fn csv(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
/// Render a scan or cleanup. Supply statistics only for applied runs.
pub fn duplicates(groups: &[Group], fmt: Format, stats: Option<&Stats>) -> String {
    let waste: u64 = groups.iter().map(Group::waste).sum();
    let mut out = match fmt {
        Format::Text => format!(
            "{} groups, {} potential savings\n",
            groups.len(),
            human(waste)
        ),
        Format::Csv => "group,role,bytes,path\n".into(),
        Format::Json => {
            format!("{{\"schema_version\":\"1.0\",\"waste_bytes\":{waste},\"groups\":[")
        }
    };
    for (i, g) in groups.iter().enumerate() {
        if fmt == Format::Json {
            if i > 0 {
                out.push(',')
            }
            write!(out, "{{\"size\":{},\"files\":[", g.files()[0].size).unwrap();
        }
        for (j, f) in g.files().iter().enumerate() {
            let role = if j == 0 { "keep" } else { "duplicate" };
            let p = f.path.to_string_lossy();
            match fmt {
                Format::Text => writeln!(out, "  {role}  {}  {p}", human(f.size)).unwrap(),
                Format::Csv => writeln!(out, "{},{role},{},{}", i + 1, f.size, csv(&p)).unwrap(),
                Format::Json => {
                    if j > 0 {
                        out.push(',')
                    }
                    out.push_str(&json(&p))
                }
            }
        }
        if fmt == Format::Json {
            out.push_str("]}")
        }
    }
    if fmt == Format::Json {
        out.push(']')
    }
    if let Some(s) = stats {
        match fmt {
            Format::Text => writeln!(
                out,
                "Changed {}, reclaimed {}, skipped {}",
                s.changed,
                human(s.reclaimed),
                s.skipped
            )
            .unwrap(),
            Format::Json => write!(
                out,
                ",\"changed\":{},\"reclaimed_bytes\":{},\"skipped\":{}",
                s.changed, s.reclaimed, s.skipped
            )
            .unwrap(),
            Format::Csv => {}
        }
    }
    if fmt == Format::Json {
        out.push_str("}\n")
    }
    out
}
/// Render disk usage with logical byte counts.
pub fn disk(r: &Report, fmt: Format) -> String {
    let mut out = match fmt {
        Format::Text => format!("{} files, {} total\n", r.count, human(r.bytes)),
        Format::Csv => "kind,bytes,name\n".into(),
        Format::Json => format!(
            "{{\"schema_version\":\"1.0\",\"bytes\":{},\"count\":{}",
            r.bytes, r.count
        ),
    };
    fn section<T>(
        out: &mut String,
        fmt: Format,
        key: &str,
        rows: &[(u64, T)],
        name: impl Fn(&T) -> String,
    ) {
        match fmt {
            Format::Json => write!(out, ",\"{key}\":[").unwrap(),
            Format::Text => writeln!(out, "{key}").unwrap(),
            Format::Csv => {}
        }
        for (i, (n, item)) in rows.iter().enumerate() {
            let s = name(item);
            match fmt {
                Format::Text => writeln!(
                    out,
                    "  {}  {}",
                    human(*n),
                    if s.is_empty() { "(none)" } else { &s }
                )
                .unwrap(),
                Format::Csv => writeln!(out, "{key},{n},{}", csv(&s)).unwrap(),
                Format::Json => {
                    if i > 0 {
                        out.push(',')
                    }
                    write!(out, "{{\"bytes\":{n},\"name\":{}}}", json(&s)).unwrap()
                }
            }
        }
        if fmt == Format::Json {
            out.push(']')
        }
    }
    section(&mut out, fmt, "files", &r.files, |p| {
        p.display().to_string()
    });
    section(&mut out, fmt, "dirs", &r.dirs, |p| p.display().to_string());
    section(&mut out, fmt, "exts", &r.exts, Clone::clone);
    if fmt == Format::Json {
        out.push_str("}\n")
    }
    out
}
pub(crate) fn temporary(path: &Path) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    path.with_file_name(format!(
        ".dupsweep-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}
/// Write a sibling temporary file and atomically replace a regular destination.
/// Symlinks and reparse points are refused.
pub fn output(path: &Path, data: &str) -> io::Result<()> {
    check_output(path)?;
    let tmp = temporary(path);
    let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    let result = (|| {
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(crate) fn check_output(path: &Path) -> io::Result<()> {
    walk::check_parents(path)?;
    match fs::symlink_metadata(path) {
        Ok(m) if walk::linked(&m) || !m.is_file() => {
            return Err(io::Error::other("refusing non-regular output"))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    Ok(())
}

pub(crate) fn actions(fmt: Format, apply: bool) -> String {
    if fmt == Format::Json {
        format!(
            "{{\"schema_version\":\"1.0\",\"dry_run\":{},\"entries\":[",
            !apply
        )
    } else if apply {
        "Applied changes\n".into()
    } else {
        "Dry run. Use --apply to change files.\n".into()
    }
}
pub(crate) fn action(out: &mut String, fmt: Format, kind: &str, path: &Path) {
    if fmt == Format::Json {
        if !out.ends_with('[') {
            out.push(',')
        }
        write!(
            out,
            "{{\"kind\":\"{kind}\",\"path\":{}}}",
            json(&path.to_string_lossy())
        )
        .unwrap()
    } else {
        writeln!(out, "{kind}  {}", path.display()).unwrap()
    }
}
pub(crate) fn finish_actions(mut out: String, fmt: Format) -> String {
    if fmt == Format::Json {
        out.push_str("]}\n")
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escape_report_fields() {
        assert_eq!(json("a\"\\\n\t"), r#""a\"\\\u000a\u0009""#);
        assert_eq!(csv("a,\"b"), r#""a,""b""#);
    }
}
