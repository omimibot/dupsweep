# Changelog

## v0.2.0

* Accept decimal and binary units for size limits and report overflow.
* Add repeatable include and exclude globs. Plain exclusions still match substrings.
* Add reversible cleanup with `clean --mode move --quarantine DIR` and `restore DIR`. A versioned manifest records paths, sizes and SHA-256 digests.
* Add `empty` to preview and remove zero-byte files and empty directories across multiple roots.
* Keep Rust 1.75 support and zero Cargo dependencies.

## v0.1.0

* Added filtered duplicate scanning with sampled and full SHA-256, optional byte verification and six keeper policies.
* Added dry-run previews, atomic hardlink replacement and explicit deletion.
* Added disk usage rankings and text, JSON 1.0 and CSV reports.
* Released the standard-library-only Rust API and CLI for Linux, Windows and macOS.
