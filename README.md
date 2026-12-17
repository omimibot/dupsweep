# dupsweep

[![CI](https://github.com/omimibot/dupsweep/actions/workflows/ci.yml/badge.svg)](https://github.com/omimibot/dupsweep/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/dupsweep.svg)](https://crates.io/crates/dupsweep)
[![docs.rs](https://docs.rs/dupsweep/badge.svg)](https://docs.rs/dupsweep)

Find duplicate files, clean up copies, or see what's filling a drive. One tiny binary runs on Linux, Windows, and macOS. The CLI and library use only the Rust standard library, with zero Cargo dependencies and unsafe code forbidden. A stripped Linux ARM64 release build weighs about 453 KiB. Size varies by target and compiler.

## Install

Download a Linux (`x86_64`/`aarch64`) or Windows (`x86_64`) archive from [GitHub Releases](https://github.com/omimibot/dupsweep/releases), or install via Cargo with Rust 1.75 or newer:

```sh
cargo install dupsweep
```

## Find duplicates

```sh
dupsweep scan ~/Pictures --ext jpg,jpeg,png --min-size 1MiB
dupsweep scan backups --include 'photos/**/*.jpg' --include '*.png' --exclude '*/cache/**'
dupsweep scan backups --verify-bytes --keep oldest --format json --output groups.json
dupsweep scan 'C:\Users\Public\Downloads' --format csv
```

Paths default to the current directory. The walker skips symlinks, Windows reparse points, special files, hidden entries and empty files. On Unix, it counts each device and inode pair once. On Windows, existing hard links may appear as separate copies.

Only files sharing a size need content reads. dupsweep compares SHA-256 samples of the first and last 4 KiB, then streams matching candidates through full SHA-256 in 64 KiB chunks. Add `--verify-bytes` for a final byte comparison.

* `--min-size` and `--max-size` set inclusive limits. Use whole numbers of bytes or add a case-insensitive suffix. `B` means bytes. `K`, `M`, `G` and `T` use powers of 1000, and `Ki`, `Mi`, `Gi` and `Ti` use powers of 1024. A trailing `B` is optional. For example, `1MB` is 1,000,000 bytes and `1MiB` is 1,048,576.
* `--max-depth 1` visits files directly inside the root.
* `--include-hidden` and `--include-empty` opt in separately.
* `--ext` accepts comma-separated, case-insensitive extensions.
* Repeat `--include` to accept files matching any listed pattern. Repeat `--exclude` to skip files or entire directories. Exclusions take precedence. A plain exclusion such as `target` still matches any relative path containing that substring.

Quote globs so the shell leaves them intact. Patterns are case-sensitive. Use `/` for paths relative to the scan root on every platform. A pattern without a slash matches the basename at any depth. Within one path component, `*` matches any number of characters and `?` matches one. Use `**` to cross directory boundaries. For example, `photos/**/*.jpg` includes both `photos/a.jpg` and `photos/trip/a.jpg`.

## Clean up

**Preview first.** Review the keepers and back up important files before applying changes.

```sh
dupsweep clean photos --mode hardlink --keep prefer-dir originals
dupsweep clean photos --mode hardlink --keep prefer-dir originals --apply
dupsweep clean downloads --mode delete --keep shortest-path
```

The default keeper is `first` in sorted depth-first traversal. Choose `oldest` or `newest` by modification time, `shortest-path` or `longest-path` by encoded length, or `prefer-dir DIR` to favor a subtree. Use a path relative to the scan root for DIR. Ties use path order.

Only `clean --apply` changes duplicates. Before each change dupsweep rechecks metadata, hashes the keeper again and compares both files byte for byte. Run it on a trusted tree while other writers are stopped. Paths can change between checks and filesystem calls. An error stops the run and earlier changes remain in place.

* **hardlink** is the default. A temporary hard link beside the duplicate is renamed over it atomically. Cross-device links are skipped with a warning. Linked names share contents, permissions and timestamps. Editing one in place changes every link.
* **delete** permanently removes redundant names. These modes do not preserve separate metadata such as extended attributes or alternate streams. Equality covers the main data stream only.
* **move** keeps a recoverable copy of each duplicate in quarantine. The report counts zero bytes reclaimed because the copies still occupy space.

### Quarantine and restore

```sh
dupsweep clean photos --mode move --quarantine saved
dupsweep clean photos --mode move --quarantine saved --apply
dupsweep restore saved --format json
dupsweep restore saved --apply
```

Choose a new or empty directory outside the scan root. Quarantine requires UTF-8 paths and refuses symlinks and reparse points. Each copy keeps its relative path under `saved/files/`. Before the first move, dupsweep atomically writes `saved/manifest.json` (schema `1.0`) with the absolute scan root, original and keeper paths, relative quarantine paths, byte counts and SHA-256 digests. Across filesystems it copies to a temporary file, verifies the contents and installs the copy before removing the source. Filesystem-specific metadata may be lost.

Restore only from a trusted quarantine. Keep the generated manifest intact. Restore checks the digests and destination conflicts even in preview mode. Use `--apply --force` to replace existing regular files. Missing parent directories are recreated. If a run stops partway through, rerun restore. It skips entries already at their original paths when the quarantined copy is absent and the original digest matches. The manifest remains after restore.

## Remove empty files and directories

```sh
dupsweep empty downloads scratch --exclude '*.keep'
dupsweep empty downloads scratch --exclude '*.keep' --apply
dupsweep empty logs --dirs-only --json
```

With no paths, `empty` scans the current directory. The preview lists zero-byte files and directories in removal order, including parents that would become empty. Use `--files-only` to leave directories in place or `--dirs-only` to keep all files. Scan roots are always preserved. Excluded entries, links and hidden entries keep their parents from being removed. Use `--include-hidden` to visit hidden entries. Removal is permanent and requires `--apply`.

## Inspect disk usage

```sh
dupsweep disk
dupsweep disk projects --top 20 --dirs 15 --exts 15
dupsweep disk projects --exclude target --json
```

The three limits above are the defaults. Set one to zero to hide its results. Directory totals include descendants and the root participates in the ranking. The analyzer reads metadata only, keeps bounded rankings for files and directories, and tracks totals per extension. All sizes, savings and reclaimed bytes are logical estimates. Sparse files, compression, snapshots and additional links can affect actual free space.

## Reports and scripting

All commands support text and JSON. For `scan`, `clean` and `disk`, use `--format text`, `--format json` (also `--json`) or `--format csv`. JSON schema `1.0` puts the keeper first in each group's files array. Applied JSON and text reports include cleanup totals. Duplicate CSV reports list the original groups and roles. Paths use lossy UTF-8 when necessary.

For `scan`, `clean` and `disk`, `--output FILE` replaces a regular report file by sibling rename and refuses symlinks. Keep reports outside the scanned tree to avoid scanning old reports. Exit status is 0 on success and 2 for usage or I/O errors.

For the library, start with [dedup::scan](https://docs.rs/dupsweep/latest/dupsweep/dedup/fn.scan.html) and [disk::analyze](https://docs.rs/dupsweep/latest/dupsweep/disk/fn.analyze.html).

Licensed under MIT.
