//! Command-line parser and dispatch.
use crate::{
    dedup::{self, Keep, Mode},
    disk,
    format::{self, Format},
    walk::Options,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
};
const HELP: &str = "dupsweep 0.1.0
Usage: dupsweep scan|clean|disk [PATH] [OPTIONS]
PATH defaults to the current directory. Scan and clean preview duplicates.
  --min-size BYTES  --max-size BYTES  --max-depth N
  --include-empty   --include-hidden
  --ext EXT[,EXT]   --exclude SUBSTRING  (repeatable)
  --format text|json|csv  --json  --output FILE
scan / clean:
  --verify-bytes
  --keep oldest|newest|shortest-path|longest-path|first|prefer-dir DIR
clean:
  --mode delete|hardlink (default hardlink)  --apply (default dry-run)
disk:
  --top N (20)  --dirs N (15)  --exts N (15)
  --version  --help";
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn number<T: std::str::FromStr>(s: OsString) -> io::Result<T> {
    s.to_string_lossy()
        .parse()
        .map_err(|_| invalid("expected an unsigned number"))
}
/// Run arguments excluding the executable name. Errors map to exit status 2.
pub fn run(args: impl IntoIterator<Item = OsString>) -> io::Result<()> {
    let mut args = args.into_iter();
    let cmd = args.next().ok_or_else(|| invalid(HELP))?;
    match cmd.to_str() {
        Some("--version" | "-V") => {
            return writeln!(io::stdout(), "dupsweep {}", env!("CARGO_PKG_VERSION"))
        }
        Some("--help" | "-h") => return writeln!(io::stdout(), "{HELP}"),
        Some("scan" | "clean" | "disk") => {}
        _ => return Err(invalid(HELP)),
    }
    let disk = cmd == "disk";
    let clean = cmd == "clean";
    let mut o = Options::default();
    let mut path = None;
    let mut output = None;
    let mut fmt = Format::Text;
    let mut keep = Keep::First;
    let mut mode = Mode::Hardlink;
    let (mut apply, mut verify) = (false, false);
    let (mut top, mut dirs, mut exts) = (20, 15, 15);
    let mut positional = false;
    while let Some(arg) = args.next() {
        let mut next = || args.next().ok_or_else(|| invalid("missing option value"));
        let flag = arg.to_string_lossy();
        match if positional { "" } else { &flag } {
            "--" => positional = true,
            "--help" | "-h" => return writeln!(io::stdout(), "{HELP}"),
            "--min-size" => o.min_size = number(next()?)?,
            "--max-size" => o.max_size = Some(number(next()?)?),
            "--max-depth" => o.max_depth = Some(number(next()?)?),
            "--include-empty" => o.include_empty = true,
            "--include-hidden" => o.include_hidden = true,
            "--exclude" => o.exclude.push(next()?.to_string_lossy().into_owned()),
            "--ext" => o.extensions.extend(
                next()?
                    .to_string_lossy()
                    .split(',')
                    .map(|s| s.trim_start_matches('.').to_owned()),
            ),
            "--output" => output = Some(PathBuf::from(next()?)),
            "--format" => {
                fmt = match next()?.to_str() {
                    Some("json") => Format::Json,
                    Some("csv") => Format::Csv,
                    Some("text") => Format::Text,
                    _ => return Err(invalid("unknown format")),
                }
            }
            "--json" => fmt = Format::Json,
            "--top" if disk => top = number(next()?)?,
            "--dirs" if disk => dirs = number(next()?)?,
            "--exts" if disk => exts = number(next()?)?,
            "--apply" if clean => apply = true,
            "--mode" if clean => {
                mode = match next()?.to_str() {
                    Some("delete") => Mode::Delete,
                    Some("hardlink") => Mode::Hardlink,
                    _ => return Err(invalid("unknown mode")),
                }
            }
            "--verify-bytes" if !disk => verify = true,
            "--keep" if !disk => {
                keep = match next()?.to_str() {
                    Some("oldest") => Keep::Oldest,
                    Some("newest") => Keep::Newest,
                    Some("first") => Keep::First,
                    Some("shortest-path") => Keep::ShortestPath,
                    Some("longest-path") => Keep::LongestPath,
                    Some("prefer-dir") => Keep::PreferDir(next()?.into()),
                    _ => return Err(invalid("unknown keep policy")),
                }
            }
            s if s.starts_with('-') || path.is_some() => {
                return Err(invalid(&format!("unexpected argument {flag}")))
            }
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    if o.max_size.is_some_and(|n| n < o.min_size) {
        return Err(invalid("maximum below minimum"));
    }
    let root = path.unwrap_or_else(|| ".".into());
    if let Some(file) = &output {
        format::check_output(file)?;
    }
    let report = if disk {
        format::disk(&disk::analyze(root, &o, top, dirs, exts)?, fmt)
    } else {
        let groups = dedup::scan(root, &o, keep, verify)?;
        if let Some(file) = output.as_ref().filter(|p| p.exists()) {
            let dest = file.canonicalize()?;
            for f in groups.iter().flat_map(|g| g.files()) {
                if f.path.canonicalize()? == dest {
                    return Err(invalid("output conflicts with a duplicate group"));
                }
            }
        }
        let stats = if apply {
            Some(dedup::apply(&groups, mode)?)
        } else {
            None
        };
        let mut report = format::duplicates(&groups, fmt, stats.as_ref());
        if clean && !apply && fmt == Format::Text {
            report.insert_str(0, "Dry run. Use --apply to change files.\n");
        }
        report
    };
    if let Some(file) = output {
        format::output(&file, &report)
    } else {
        io::stdout().write_all(report.as_bytes())
    }
}
