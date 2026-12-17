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
const HELP: &str = "dupsweep 0.2.0
Usage: dupsweep scan|clean|disk [PATH] [OPTIONS]
PATH defaults to the current directory. Scan and clean preview duplicates.
  --min-size SIZE  --max-size SIZE (e.g. 10MB, 2GiB)  --max-depth N
  --include-empty   --include-hidden
  --ext EXT[,EXT]   --include GLOB  --exclude GLOB|SUBSTRING  (repeatable)
  --format text|json|csv  --json  --output FILE
scan / clean:
  --verify-bytes
  --keep oldest|newest|shortest-path|longest-path|first|prefer-dir DIR
clean:
  --mode delete|hardlink|move (default hardlink)  --apply (default dry-run)
  --quarantine DIR (required for move)
dupsweep restore QUARANTINE_DIR [--apply] [--force] [--format text|json]
dupsweep empty [PATH...] [--files-only|--dirs-only] [--exclude PATTERN] [--apply] [--format text|json]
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
enum Cleanup {
    Direct(Mode),
    Move,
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
        Some("restore" | "empty") => return maintenance(cmd == "restore", args),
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
    let mut mode = Cleanup::Direct(Mode::Hardlink);
    let mut quarantine = None;
    let (mut apply, mut verify) = (false, false);
    let (mut top, mut dirs, mut exts) = (20, 15, 15);
    let mut positional = false;
    while let Some(arg) = args.next() {
        let mut next = || args.next().ok_or_else(|| invalid("missing option value"));
        let flag = arg.to_string_lossy();
        match if positional { "" } else { &flag } {
            "--" => positional = true,
            "--help" | "-h" => return writeln!(io::stdout(), "{HELP}"),
            "--min-size" => o.min_size = size(&next()?.to_string_lossy())?,
            "--max-size" => o.max_size = Some(size(&next()?.to_string_lossy())?),
            "--max-depth" => o.max_depth = Some(number(next()?)?),
            "--include-empty" => o.include_empty = true,
            "--include-hidden" => o.include_hidden = true,
            "--include" => o.include.push(next()?.to_string_lossy().into_owned()),
            "--quarantine" if clean => quarantine = Some(PathBuf::from(next()?)),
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
                    Some("delete") => Cleanup::Direct(Mode::Delete),
                    Some("hardlink") => Cleanup::Direct(Mode::Hardlink),
                    Some("move") => Cleanup::Move,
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
    if matches!(mode, Cleanup::Move) != quarantine.is_some() {
        return Err(invalid(
            "--mode move and --quarantine DIR must be used together",
        ));
    }
    let root = path.unwrap_or_else(|| ".".into());
    if let Some(file) = &output {
        format::check_output(file)?;
    }
    let report = if disk {
        format::disk(&disk::analyze(root, &o, top, dirs, exts)?, fmt)
    } else {
        let groups = dedup::scan(&root, &o, keep, verify)?;
        if let Some(file) = output.as_ref().filter(|p| p.exists()) {
            let dest = file.canonicalize()?;
            for f in groups.iter().flat_map(|g| g.files()) {
                if f.path.canonicalize()? == dest {
                    return Err(invalid("output conflicts with a duplicate group"));
                }
            }
        }
        let stats = match (mode, quarantine) {
            (Cleanup::Move, Some(q)) => {
                crate::quarantine::store(&root, &q, &groups, apply, output.as_deref())?
            }
            (Cleanup::Direct(method), _) if apply => Some(dedup::apply(&groups, method)?),
            _ => None,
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

fn size(s: &str) -> io::Result<u64> {
    let (digits, suffix) = s.split_at(s.bytes().take_while(u8::is_ascii_digit).count());
    if digits.is_empty() {
        return Err(invalid(&format!(
            "expected an unsigned byte size, got {s:?}"
        )));
    }
    let factor = match suffix.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" => 1000,
        "ki" | "kib" => 1 << 10,
        "m" | "mb" => 1_000_000,
        "mi" | "mib" => 1 << 20,
        "g" | "gb" => 1_000_000_000,
        "gi" | "gib" => 1 << 30,
        "t" | "tb" => 1_000_000_000_000,
        "ti" | "tib" => 1 << 40,
        _ => {
            return Err(invalid(&format!(
                "invalid size suffix {suffix:?} (try KB or KiB)"
            )))
        }
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .ok_or_else(|| invalid(&format!("byte size overflow: {s}")))
}
#[test]
fn byte_sizes() {
    for (i, unit) in ["K", "M", "G", "T"].iter().enumerate() {
        for suffix in ["", "b", "I", "iB"] {
            let base: u64 = if !suffix.is_empty() && suffix != "b" {
                1024
            } else {
                1000
            };
            assert_eq!(
                size(&format!("2{unit}{suffix}")).unwrap(),
                2 * base.pow(i as u32 + 1)
            );
        }
    }
    assert_eq!(size("1048576").unwrap(), 1 << 20);
    assert_eq!(size("18446744073709551615B").unwrap(), u64::MAX);
    for bad in [
        "",
        "KiB",
        "1.5M",
        "-1",
        "3BB",
        "18446744073709551616",
        "16777216TiB",
    ] {
        assert!(size(bad).is_err())
    }
}

fn maintenance(restore: bool, mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let mut paths = Vec::new();
    let (mut apply, mut force, mut files, mut dirs, mut positional) =
        (false, false, true, true, false);
    let mut o = Options::default();
    let mut fmt = Format::Text;
    while let Some(arg) = args.next() {
        let flag = arg.to_string_lossy();
        let mut next = || args.next().ok_or_else(|| invalid("missing option value"));
        match if positional { "" } else { &flag } {
            "--" => positional = true,
            "--help" | "-h" => return writeln!(io::stdout(), "{HELP}"),
            "--apply" => apply = true,
            "--force" if restore => force = true,
            "--files-only" if !restore && files => dirs = false,
            "--dirs-only" if !restore && dirs => files = false,
            "--exclude" if !restore => o.exclude.push(next()?.to_string_lossy().into_owned()),
            "--include-hidden" if !restore => o.include_hidden = true,
            "--json" => fmt = Format::Json,
            "--format" => {
                fmt = match next()?.to_str() {
                    Some("text") => Format::Text,
                    Some("json") => Format::Json,
                    _ => return Err(invalid("expected text or json")),
                }
            }
            s if s.starts_with('-') => return Err(invalid(&format!("unexpected option {flag}"))),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let report = if restore {
        if paths.len() != 1 {
            return Err(invalid("restore requires one quarantine directory"));
        }
        crate::quarantine::restore(&paths[0], apply, force, fmt)?
    } else {
        if paths.is_empty() {
            paths.push(".".into())
        }
        crate::empty::run(paths, &o, files, dirs, apply, fmt)?
    };
    io::stdout().write_all(report.as_bytes())
}
