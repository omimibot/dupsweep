use dupsweep::{
    dedup::{self, Keep, Mode},
    disk,
    format::{self, Format},
    sha256,
    walk::Options,
};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Tree(PathBuf);
impl Tree {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "dupsweep-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn put(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, data).unwrap();
        p
    }
    fn run(&self, args: &[&str], code: i32) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_dupsweep"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
    fn scan(&self, k: Keep) -> Vec<dedup::Group> {
        dedup::scan(&self.0, &Options::default(), k, true).unwrap()
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn stages() {
    let t = Tree::new();
    let mut data = vec![1; 140000];
    let a = t.put("a", &data);
    let b = t.put("b", &data);
    data[70000] = 2;
    let c = t.put("c", &data);
    data[139999] = 3;
    let d = t.put("d", &data);
    t.put("short", "1");
    assert_eq!(sha256::partial(&a).unwrap(), sha256::partial(&c).unwrap());
    assert_ne!(sha256::partial(&a).unwrap(), sha256::partial(&d).unwrap());
    assert_ne!(sha256::full(&a).unwrap(), sha256::full(&c).unwrap());
    assert!(!dedup::equal(&a, &c).unwrap());
    assert!(dedup::equal(&a, &b).unwrap());
    for verify in [true, false] {
        let groups = dedup::scan(&t.0, &Options::default(), Keep::First, verify).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].waste(), 140000);
        assert_eq!(groups[0].files()[1].path, b);
    }
}
#[test]
fn policies() {
    let t = Tree::new();
    let a = t.put("a-long-name", "x");
    let b = t.put("b", "x");
    let c = t.put("c/sub", "x");
    for (p, n) in [(&a, 300), (&b, 200), (&c, 100)] {
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(n))
            .unwrap();
    }
    for (k, p) in [
        (Keep::First, &a),
        (Keep::Oldest, &c),
        (Keep::Newest, &a),
        (Keep::ShortestPath, &b),
        (Keep::LongestPath, &a),
        (Keep::PreferDir(t.0.join("c")), &c),
    ] {
        assert_eq!(&t.scan(k)[0].files()[0].path, p)
    }
}
#[test]
fn filters_and_rankings() {
    let t = Tree::new();
    t.put("a.TXT", "123");
    t.put("sub/b.txt", "12345");
    t.put("sub/inner/c", "123456");
    t.put("d.rs", "12");
    t.put(".hidden", "x");
    t.put("empty", "");
    let r = disk::analyze(&t.0, &Options::default(), 2, 2, 1).unwrap();
    assert_eq!((r.count, r.bytes), (4, 16));
    assert_eq!(r.files.len(), 2);
    assert_eq!(r.files[0].0, 6);
    assert_eq!(r.dirs, [(16, t.0.clone()), (11, t.0.join("sub"))]);
    assert_eq!(r.exts, [(8, "txt".into())]);
    for fmt in [Format::Json, Format::Csv, Format::Text] {
        assert!(format::disk(&r, fmt).contains("txt"))
    }
    assert!(t
        .run(
            &[
                "disk",
                "--ext",
                "txt",
                "--min-size",
                "4",
                "--max-size",
                "5",
                "--json"
            ],
            0
        )
        .contains("\"count\":1"));
    assert!(t
        .run(
            &[
                "disk",
                "--include-empty",
                "--include-hidden",
                "--max-depth",
                "1",
                "--exclude",
                "d.rs"
            ],
            0
        )
        .starts_with("3 files"));
}
#[test]
fn clean_modes() {
    for mode in ["hardlink", "delete"] {
        let t = Tree::new();
        let a = t.put("a", "abc");
        let b = t.put("b", "abc");
        t.run(&["clean", "--mode", mode], 0);
        assert!(b.exists());
        fs::write(&a, "def").unwrap();
        assert_eq!(fs::read(&b).unwrap(), b"abc");
        fs::write(&a, "abc").unwrap();
        assert!(t
            .run(&["clean", "--mode", mode, "--apply", "--json"], 0)
            .contains("\"reclaimed_bytes\":3"));
        assert_eq!(fs::read(&a).unwrap(), b"abc");
        if mode == "delete" {
            assert!(!b.exists())
        } else {
            fs::write(a, "linked").unwrap();
            assert_eq!(fs::read(b).unwrap(), b"linked");
        }
    }
}
#[test]
fn stale_and_conflicting() {
    let t = Tree::new();
    let a = t.put("a", "abc");
    let b = t.put("b", "abc");
    t.run(
        &["clean", "--mode", "delete", "--apply", "--output", "a"],
        2,
    );
    assert!(b.exists());
    assert_eq!(fs::read(a).unwrap(), b"abc");
    let groups = t.scan(Keep::First);
    fs::write(&b, "xyz").unwrap();
    assert!(dedup::apply(&groups, Mode::Delete).is_err());
    assert!(b.exists());
}
#[cfg(unix)]
#[test]
fn links() {
    let t = Tree::new();
    let a = t.put("a", "abc");
    fs::hard_link(&a, t.0.join("b")).unwrap();
    std::os::unix::fs::symlink(&a, t.0.join("link")).unwrap();
    std::os::unix::fs::symlink(&t.0, t.0.join("cycle")).unwrap();
    assert!(t.scan(Keep::First).is_empty());
    assert!(t.run(&["disk"], 0).starts_with("1 files"));
    t.put("c", "abc");
    t.run(&["clean", "--apply", "--output", "link"], 2);
    assert_eq!(fs::read(a).unwrap(), b"abc");
    assert_eq!(t.scan(Keep::First).len(), 1);
}
#[test]
fn reports_and_status() {
    let t = Tree::new();
    t.put("a,b", "abc");
    t.put("copy", "abc");
    assert!(t.run(&["--version"], 0).contains("0.2.0"));
    assert!(t.run(&["--help"], 0).contains("Usage"));
    for args in [
        ["scan", "--apply"],
        ["disk", "missing"],
        ["clean", "--mode"],
        ["bad", "arg"],
    ] {
        t.run(&args, 2);
    }
    assert!(t.run(&["scan"], 0).contains("3 B potential"));
    assert!(t.run(&["scan", "--format", "csv"], 0).contains("\"./a,b\"") || cfg!(windows));
    t.run(
        &["scan", "--verify-bytes", "--json", "--output", "report"],
        0,
    );
    let report = fs::read_to_string(t.0.join("report")).unwrap();
    assert!(report.starts_with("{\"schema_version\":\"1.0\",\"waste_bytes\":3"));
    assert_eq!(format::human(1 << 40), "1.00 TiB");
}

#[test]
fn output_replaces_regular_file() {
    let t = Tree::new();
    let p = t.put("report", "old contents");
    format::output(&p, "new").unwrap();
    assert_eq!(fs::read(p).unwrap(), b"new");
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
}
#[cfg(unix)]
#[test]
fn symlink_root_with_slash() {
    let t = Tree::new();
    t.put("real/a", "x");
    t.put("real/b", "x");
    std::os::unix::fs::symlink("real", t.0.join("alias")).unwrap();
    assert!(t.run(&["scan", "alias/"], 0).starts_with("0 groups"));
}

#[test]
fn sizes_and_patterns() {
    let t = Tree::new();
    for (name, n) in [
        ("a.rs", 1000),
        ("deep/b.rs", 1024),
        ("deep/c.rs", 1025),
        ("a/b/c.txt", 1001),
        ("a/b/d.txt", 999),
        ("ignore/e.rs", 1010),
        ("a/b/f.rs", 1020),
        ("a/b/g.tmp", 1024),
    ] {
        t.put(name, vec![1; n]);
    }
    let out = t.run(
        &[
            "disk",
            "--include",
            "*.rs",
            "--include",
            "a/**/?.txt",
            "--exclude",
            "**/f.?s",
            "--exclude",
            "gnor",
            "--min-size",
            "1kB",
            "--max-size",
            "1Ki",
        ],
        0,
    );
    assert!(out.starts_with("3 files"), "{out}");
    for file in ["a.rs", "b.rs", "c.txt"] {
        assert!(out.contains(file))
    }
    t.run(&["disk", "--min-size", "16777216TiB"], 2);
    t.run(&["disk", "--max-size", "3XB"], 2);
    t.run(&["disk", "--min-size", "1KiB", "--max-size", "1KB"], 2);
}

const MOVE: &[&str] = &[
    "clean",
    "data",
    "--mode",
    "move",
    "--quarantine",
    "q",
    "--apply",
];
#[test]
fn quarantine_round_trip() {
    let t = Tree::new();
    let a = t.put("data/a", "abc");
    let b = t.put("data/sub/b", "abc");
    let c = t.put("data/sub/c", "abc");
    assert!(t.run(&MOVE[..6], 0).contains("Dry run"));
    assert!(b.exists() && !t.0.join("q").exists());
    t.run(MOVE, 0);
    let stored = t.0.join("q/files/sub/b");
    assert!(a.exists() && !b.exists() && !c.exists());
    assert_eq!(fs::read(&stored).unwrap(), b"abc");
    let manifest = fs::read_to_string(t.0.join("q/manifest.json")).unwrap();
    for field in [
        r#""schema_version":"1.0""#,
        "original_path",
        "keeper_path",
        "quarantined_path",
        r#""size":3"#,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    ] {
        assert_eq!(
            manifest.matches(field).count(),
            if field.contains("schema_version") {
                1
            } else {
                2
            }
        )
    }
    assert!(t
        .run(&["restore", "q", "--format", "json"], 0)
        .contains(r#""dry_run":true"#));
    assert!(!b.exists());
    fs::write(&c, "other").unwrap();
    t.run(&["restore", "q", "--apply"], 2);
    assert!(!b.exists());
    assert_eq!(fs::read(&c).unwrap(), b"other");
    fs::write(&stored, "xyz").unwrap();
    t.run(&["restore", "q", "--force", "--apply"], 2);
    assert!(!b.exists());
    fs::write(&stored, "abc").unwrap();
    t.run(&["restore", "q", "--force", "--apply"], 0);
    assert!(!stored.exists());
    for p in [a, b, c] {
        assert_eq!(fs::read(p).unwrap(), b"abc")
    }
    t.run(&["restore", "q", "--apply"], 0);
}

#[test]
fn quarantine_boundaries() {
    let t = Tree::new();
    t.put("data/a", "1");
    let b = t.put("data/b", "1");
    t.run(&["clean", "data", "--mode", "move", "--apply"], 2);
    t.run(&["clean", "data", "--quarantine", "q", "--apply"], 2);
    t.run(
        &[
            "clean",
            "data",
            "--mode",
            "move",
            "--quarantine",
            "data/sub/q",
            "--apply",
        ],
        2,
    );
    t.put("q/manifest.json", "previous");
    t.run(MOVE, 2);
    assert!(b.exists());
    assert_eq!(fs::read(t.0.join("q/manifest.json")).unwrap(), b"previous");
}
#[cfg(unix)]
#[test]
fn quarantine_links_and_escaping() {
    use std::os::unix::fs::symlink;
    let t = Tree::new();
    t.put("data/a", "abc");
    let b = t.put("data/sub/b\"\n\\", "abc");
    let q = t.0.join("q");
    fs::create_dir(t.0.join("outside")).unwrap();
    symlink("outside", &q).unwrap();
    t.run(MOVE, 2);
    t.run(
        &[
            "clean",
            "data",
            "--mode",
            "move",
            "--quarantine",
            "q/",
            "--apply",
        ],
        2,
    );
    t.run(
        &[
            "clean",
            "data",
            "--mode",
            "move",
            "--quarantine",
            "q/deeper",
            "--apply",
        ],
        2,
    );
    assert!(b.exists());
    fs::remove_file(q).unwrap();
    t.run(MOVE, 0);
    fs::remove_dir(t.0.join("data/sub")).unwrap();
    symlink("../outside", t.0.join("data/sub")).unwrap();
    t.run(&["restore", "q", "--force", "--apply"], 2);
    fs::remove_file(t.0.join("data/sub")).unwrap();
    t.run(&["restore", "q", "--apply"], 0);
    assert_eq!(fs::read(b).unwrap(), b"abc");
}
#[cfg(target_os = "linux")]
#[test]
fn quarantine_across_devices() {
    use std::os::unix::fs::MetadataExt;
    let t = Tree::new();
    let shm = std::path::Path::new("/dev/shm");
    if !shm.is_dir() || shm.metadata().unwrap().dev() == t.0.metadata().unwrap().dev() {
        return;
    }
    let q = shm.join(t.0.file_name().unwrap());
    match fs::create_dir(&q) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return,
        result => result.unwrap(),
    }
    let q = Tree(q);
    let dir = q.0.to_str().unwrap();
    t.put("data/a", "abc");
    let b = t.put("data/b", "abc");
    t.run(
        &[
            "clean",
            "data",
            "--mode",
            "move",
            "--quarantine",
            dir,
            "--apply",
        ],
        0,
    );
    assert!(!b.exists());
    assert_eq!(fs::read(q.0.join("files/b")).unwrap(), b"abc");
    t.run(&["restore", dir, "--apply"], 0);
    assert_eq!(fs::read(b).unwrap(), b"abc");
    assert!(!q.0.join("files/b").exists());
}

#[test]
fn empty_postorder() {
    let t = Tree::new();
    let f = t.put("one/parent/child/zero", "");
    let keep = t.put("two/keep.tmp", "");
    let data = t.put("two/data", "x");
    let out = t.run(&["empty", "one", "two", "--exclude", "*.tmp", "--json"], 0);
    assert!(f.exists());
    assert_eq!(out.matches("\"kind\"").count(), 3);
    assert!(out.find("zero").unwrap() < out.rfind("child").unwrap());
    assert!(out.rfind("child").unwrap() < out.rfind("parent").unwrap());
    t.run(&["empty", "one", "two", "--exclude", "*.tmp", "--apply"], 0);
    assert!(keep.exists() && data.exists() && t.0.join("one").exists());
    assert!(!t.0.join("one/parent").exists());
}
#[test]
fn empty_selection() {
    let t = Tree::new();
    let f = t.put("nested/zero", "");
    let d = t.0.join("vacant");
    fs::create_dir(&d).unwrap();
    t.run(&["empty", "--dirs-only", "--files-only"], 2);
    t.run(&["empty", "--dirs-only", "--apply"], 0);
    assert!(!d.exists() && f.exists());
    t.run(&["empty", "--files-only", "--apply"], 0);
    assert!(!f.exists() && f.parent().unwrap().exists());
    t.run(&["empty", ".", "nested", "--apply"], 0);
    assert!(f.parent().unwrap().exists());
}
#[cfg(unix)]
#[test]
fn empty_skips_links() {
    let t = Tree::new();
    let target = t.put("outside/zero", "");
    fs::create_dir(t.0.join("inside")).unwrap();
    std::os::unix::fs::symlink("../outside", t.0.join("inside/link")).unwrap();
    t.run(&["empty", "inside", "inside/link/", "--apply"], 0);
    assert!(target.exists() && t.0.join("inside/link").is_symlink());
}

#[test]
fn restore_rejects_invalid_manifest_before_moving() {
    let t = Tree::new();
    t.put("data/a", "abc");
    let b = t.put("data/b", "abc");
    let c = t.put("data/c", "abc");
    t.run(MOVE, 0);
    let manifest = t.0.join("q/manifest.json");
    let data = fs::read_to_string(&manifest).unwrap();
    for bad in [
        data.replace("1.0", "2.0"),
        data.replace("files", "../files"),
        format!("{data}garbage"),
    ] {
        fs::write(&manifest, bad).unwrap();
        t.run(&["restore", "q", "--apply", "--force"], 2);
        assert!(!b.exists() && !c.exists());
    }
    fs::write(&manifest, data).unwrap();
    fs::rename(t.0.join("q/files/b"), &b).unwrap();
    t.run(&["restore", "q", "--apply"], 0);
    assert!(b.exists() && c.exists());
}
