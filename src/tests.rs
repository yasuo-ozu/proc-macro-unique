//! Unit tests of the pieces that do not need a `Span`.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

/// A new, empty folder under the system's temporary folder, removed when
/// dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "proc-macro-unique-test-{}-{name}-{number}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    /// Writes an empty file at `relative`, making its folders.
    fn file(&self, relative: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();
        path
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A crate in the folder `root`, with no other known folders.
fn krate(root: &Path) -> CrateInfo {
    CrateInfo {
        manifest_dir: Some(root.to_path_buf()),
        out_dir: None,
        cargo_home: None,
        current_dir: None,
        name: "demo".into(),
        package: "demo".into(),
        version: "0.1.0".into(),
        bin: None,
        target_tmpdir_set: false,
        doctest: None,
    }
}

/// `krate(root)` in a standalone doctest taken from `source` at `line`.
fn in_doctest(root: &Path, source: &Path, line: &str) -> CrateInfo {
    CrateInfo {
        doctest: Some((source.to_path_buf(), line.into())),
        ..krate(root)
    }
}

/// A site in the file `local` on disk.
fn site(local: &Path, line: u32, column: u32) -> Site {
    Site {
        local_file: Some(local.to_path_buf()),
        file: local.display().to_string(),
        line,
        column,
    }
}

/// A site in code that is not in a file on disk.
fn made_up(file: &str, line: u32, column: u32) -> Site {
    Site {
        local_file: None,
        file: file.into(),
        line,
        column,
    }
}

/// A site with no place, as rust-analyzer's default protocol gives.
fn nowhere() -> Site {
    made_up("", 1, 1)
}

fn of_site(site: &Site, krate: &CrateInfo, files: Option<&FileList>) -> FileId {
    FileId::of_site(site, krate, files).unwrap()
}

fn id(file: FileKey, line: u32, column: u32, krate: u64) -> SiteId {
    SiteId {
        file,
        line,
        column,
        krate,
    }
}

// ---------------------------------------------------------------- FileList

#[test]
fn scan_sorts_by_bytes_and_skips() {
    let dir = TempDir::new("scan");
    for file in [
        "Cargo.toml",
        "build.rs",
        "src/lib.rs",
        "src/b.rs",
        "src/a.rs",
        "src/a/mod.rs",
        "src/Z.rs",
        "src/target/y.rs",
        "nested/deeper/c.rs",
        "tests/t.rs",
        "notes.txt",
        "src/lib.rs.bak",
        // Skipped: `target` right below the root, folders starting with `.`,
        // and folders with a `Cargo.toml`.
        "target/debug/x.rs",
        ".git/hooks/h.rs",
        "src/.hidden/h.rs",
        "sub/Cargo.toml",
        "sub/src/lib.rs",
    ] {
        dir.file(file);
    }
    let list = FileList::scan(&dir.0, None).unwrap();
    // By bytes, '.' < '/' < 'Z' < 'a': not the order of `Path`.
    let expected = [
        "build.rs",
        "nested/deeper/c.rs",
        "src/Z.rs",
        "src/a.rs",
        "src/a/mod.rs",
        "src/b.rs",
        "src/lib.rs",
        "src/target/y.rs",
        "tests/t.rs",
    ];
    assert_eq!(list.paths, expected);
    for (position, file) in expected.iter().enumerate() {
        assert_eq!(
            list.position(&dir.path(file)),
            Some(position as u32),
            "{file}"
        );
    }
    for file in [
        "notes.txt",
        "target/debug/x.rs",
        ".git/hooks/h.rs",
        "sub/src/lib.rs",
        "src/missing.rs",
    ] {
        assert_eq!(list.position(&dir.path(file)), None, "{file}");
    }
}

#[test]
fn scan_skips_build_folders_only() {
    let dir = TempDir::new("build-folders");
    for file in [
        "src/lib.rs",
        // A source folder named `target`, as in the `cc` crate: walked.
        "src/target/linux.rs",
        "target/debug/x.rs",
        // A folder with a `CACHEDIR.TAG`, at any depth: skipped.
        "cache/CACHEDIR.TAG",
        "cache/y.rs",
        "src/built/CACHEDIR.TAG",
        "src/built/z.rs",
        // The folder that holds `OUT_DIR`, with no `CACHEDIR.TAG`.
        "out-build/debug/build/foo-1/out/gen.rs",
    ] {
        dir.file(file);
    }
    let out_dir = dir.path("out-build/debug/build/foo-1/out");
    let list = FileList::scan(&dir.0, Some(&out_dir)).unwrap();
    assert_eq!(list.paths, ["src/lib.rs", "src/target/linux.rs"]);
    // Without `OUT_DIR`, or with one outside the root, that folder is walked.
    let with_build = [
        "out-build/debug/build/foo-1/out/gen.rs",
        "src/lib.rs",
        "src/target/linux.rs",
    ];
    assert_eq!(FileList::scan(&dir.0, None).unwrap().paths, with_build);
    let elsewhere = TempDir::new("build-folders-out");
    let outside = elsewhere.path("out");
    assert_eq!(
        FileList::scan(&dir.0, Some(&outside)).unwrap().paths,
        with_build
    );
}

#[test]
fn scan_fails_only_on_the_root() {
    let dir = TempDir::new("missing");
    assert!(FileList::scan(&dir.path("no-such-folder"), None).is_err());
    let empty = FileList::scan(&dir.0, None).unwrap();
    assert!(empty.paths.is_empty());
}

#[test]
fn from_paths_sorts_and_drops_repeats() {
    let dir = TempDir::new("from-paths");
    dir.file("a.rs");
    dir.file("b.rs");
    let list = FileList::from_paths(
        dir.0.clone(),
        vec![
            "b.rs".into(),
            "a.rs".into(),
            "b.rs".into(),
            "gone.rs".into(),
        ],
    );
    assert_eq!(list.paths, ["a.rs", "b.rs", "gone.rs"]);
    assert_eq!(list.position(&dir.path("a.rs")), Some(0));
    assert_eq!(list.position(&dir.path("b.rs")), Some(1));
    assert_eq!(list.position(&dir.path("gone.rs")), None);
}

#[test]
fn scan_of_this_crate() {
    let list = FileList::scan(Path::new(env!("CARGO_MANIFEST_DIR")), None).unwrap();
    for file in ["src/lib.rs", "src/tests.rs", "tests/sites/main.rs"] {
        assert!(list.paths.iter().any(|path| path == file), "{file}");
    }
    // `tests/probe` has a `Cargo.toml`: it is another crate.
    assert!(
        list.paths
            .iter()
            .all(|path| !path.starts_with("tests/probe/") && !path.starts_with("target/"))
    );
}

#[cfg(unix)]
#[test]
fn symbolic_links() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("links");
    dir.file("src/real.rs");
    symlink("real.rs", dir.path("src/link.rs")).unwrap();
    symlink("nowhere.rs", dir.path("src/dangling.rs")).unwrap();
    symlink("src", dir.path("linked")).unwrap();
    let other = TempDir::new("links-alias");
    symlink(&dir.0, other.path("alias")).unwrap();

    let list = FileList::scan(&dir.0, None).unwrap();
    // A link to a file is listed; a dangling link and a link to a folder are
    // not.
    assert_eq!(list.paths, ["src/link.rs", "src/real.rs"]);
    // The link and its file are one file: both get the lower position.
    assert_eq!(list.position(&dir.path("src/link.rs")), Some(0));
    assert_eq!(list.position(&dir.path("src/real.rs")), Some(0));
    // Links are followed on the side of the file asked for too.
    assert_eq!(list.position(&other.path("alias/src/real.rs")), Some(0));
    assert_eq!(list.position(&dir.path("linked/real.rs")), Some(0));
    assert_eq!(list.position(&dir.path("src/dangling.rs")), None);
}

// ---------------------------------------------------------------- FileId

#[test]
fn exact_and_hashed_keys() {
    let dir = TempDir::new("keys");
    let lib = dir.file("src/lib.rs");
    let module = dir.file("src/m.rs");
    let elsewhere = TempDir::new("keys-elsewhere");
    let outside = elsewhere.file("gen.rs");
    let info = krate(&dir.0);
    let list = FileList::scan(&dir.0, None).unwrap();

    let file = of_site(&site(&module, 1, 1), &info, Some(&list));
    assert_eq!(file.key(), FileKey::Exact(1));
    assert!(file.is_exact());
    assert_eq!(file.krate(), info.hash(Some(&list)));
    let file = of_site(&site(&lib, 1, 1), &info, Some(&list));
    assert_eq!(file.key(), FileKey::Exact(0));

    // No list, a file that is not listed, or no file on disk: hashed.
    let no_list = of_site(&site(&module, 1, 1), &info, None);
    let not_listed = of_site(&site(&outside, 1, 1), &info, Some(&list));
    let no_file = of_site(&made_up("<command line>", 1, 1), &info, Some(&list));
    for file in [&no_list, &not_listed, &no_file] {
        assert!(matches!(file.key(), FileKey::Hashed(_)), "{file:?}");
        assert!(!file.is_exact());
    }
    let other_name = of_site(&made_up("<other>", 1, 1), &info, None);
    assert_ne!(no_file.key(), other_name.key());
}

/// A crate on a machine whose folders are all below `at`, none on disk.
fn machine(at: &str) -> CrateInfo {
    let at = Path::new(at);
    CrateInfo {
        manifest_dir: Some(at.join("ws/foo")),
        out_dir: Some(at.join("ws/target/debug/build/foo-1/out")),
        cargo_home: Some(at.join("home/.cargo")),
        current_dir: Some(at.join("ws")),
        ..krate(Path::new("/unused"))
    }
}

/// The hashed key of a file on disk at `file`. Its display name is made up,
/// to show that it is not used.
fn local_key(file: &str, info: &CrateInfo) -> FileKey {
    let site = Site {
        local_file: Some(file.into()),
        file: "remapped".into(),
        line: 1,
        column: 1,
    };
    of_site(&site, info, None).key()
}

#[test]
fn hashed_keys_are_relative_to_known_folders() {
    let one = machine("/m1");
    let two = machine("/m2/deeper");
    // A file below each known folder: the same key on both machines.
    for rest in [
        "ws/target/debug/build/foo-1/out/gen.rs",
        "ws/foo/src/gen.rs",
        "home/.cargo/registry/src/index-1/serde-1.0.0/src/lib.rs",
        "home/.cargo/git/checkouts/dep-1a2b/abc1234/src/lib.rs",
        "ws/bar/src/lib.rs",
    ] {
        assert_eq!(
            local_key(&format!("/m1/{rest}"), &one),
            local_key(&format!("/m2/deeper/{rest}"), &two),
            "{rest}"
        );
    }
    // The registry's index is dropped, the crate and version kept.
    let serde = |at: &str, index: &str, version: &str| {
        format!("{at}/home/.cargo/registry/src/{index}/serde-{version}/src/lib.rs")
    };
    assert_eq!(
        local_key(&serde("/m1", "index-1", "1.0.0"), &one),
        local_key(&serde("/m2/deeper", "index-2", "1.0.0"), &two)
    );
    assert_ne!(
        local_key(&serde("/m1", "index-1", "1.0.0"), &one),
        local_key(&serde("/m1", "index-1", "1.0.1"), &one)
    );
    // A git checkout's repository and commit are kept.
    let git = |repo: &str| format!("/m1/home/.cargo/git/checkouts/{repo}/abc1234/src/lib.rs");
    assert_ne!(
        local_key(&git("dep-1a2b"), &one),
        local_key(&git("other-3c4d"), &one)
    );
    // The same rest below each folder: a tag tells them apart.
    let keys = [
        "/m1/ws/target/debug/build/foo-1/out/src/gen.rs",
        "/m1/ws/foo/src/gen.rs",
        "/m1/home/.cargo/registry/src/index-1/src/gen.rs",
        "/m1/home/.cargo/git/checkouts/src/gen.rs",
        "/m1/ws/src/gen.rs",
        "/src/gen.rs",
    ]
    .map(|file| local_key(file, &one));
    for (i, a) in keys.iter().enumerate() {
        for b in &keys[i + 1..] {
            assert_ne!(a, b);
        }
    }
    // A path under none of them is hashed whole, so it depends on the
    // machine.
    assert_ne!(
        local_key("/opt/a/gen.rs", &one),
        local_key("/opt/b/gen.rs", &one)
    );
    // A folder is taken off only as whole parts of the path.
    assert_ne!(
        local_key("/m1/ws/foo2/src/gen.rs", &one),
        local_key("/m1/ws/foo/src/gen.rs", &one)
    );
    // With no cargo home, its folders are not known.
    let no_home = CrateInfo {
        cargo_home: None,
        ..one.clone()
    };
    let registry = serde("/m1", "index-1", "1.0.0");
    assert_ne!(local_key(&registry, &no_home), local_key(&registry, &one));
}

#[test]
fn out_dir_is_tried_before_the_crate_folder() {
    // A crate whose build folder is inside the crate folder.
    let at = |root: &str, out: &str| CrateInfo {
        out_dir: Some(out.into()),
        ..krate(Path::new(root))
    };
    let one = at("/p", "/p/target/debug/build/x-1/out");
    let two = at("/q", "/elsewhere/out");
    assert_eq!(
        local_key("/p/target/debug/build/x-1/out/gen.rs", &one),
        local_key("/elsewhere/out/gen.rs", &two)
    );
}

#[test]
fn the_local_file_is_hashed_not_the_display_name() {
    let one = machine("/m1");
    let at = |file: &str| Site {
        local_file: Some("/m1/ws/foo/src/gen.rs".into()),
        file: file.into(),
        line: 1,
        column: 1,
    };
    // Remapping changes the display name only.
    assert_eq!(
        of_site(&at("/m1/ws/foo/src/gen.rs"), &one, None).key(),
        of_site(&at("/remapped/src/gen.rs"), &one, None).key()
    );
    // With no file on disk, the display name is hashed as it is.
    let display = |file: &str, info: &CrateInfo| of_site(&made_up(file, 1, 1), info, None).key();
    assert_eq!(
        display("/remapped/src/gen.rs", &one),
        display("/remapped/src/gen.rs", &machine("/m2"))
    );
    assert_ne!(
        display("/m1/ws/foo/src/gen.rs", &one),
        local_key("/m1/ws/foo/src/gen.rs", &one)
    );
}

#[test]
fn relative_paths_are_read_from_the_current_folder() {
    // A workspace: rustc runs in its root, and spans name `foo/src/m.rs`.
    let ws = TempDir::new("workspace");
    ws.file("foo/src/lib.rs");
    ws.file("foo/src/m.rs");
    let foo = CrateInfo {
        current_dir: Some(ws.0.clone()),
        ..krate(&ws.path("foo"))
    };
    let relative = site(Path::new("foo/src/m.rs"), 1, 1);
    let cache = Cache::new();
    let file = file_id_at(&relative, &foo, Some(&cache)).unwrap();
    assert_eq!(file.key(), FileKey::Exact(1));
    assert_eq!(file_id_at(&relative, &foo, None), Some(file.clone()));
    // The file keeps the path as the span gave it, for `site_at`.
    assert!(file.site_at(&relative).is_some());
    // A relative path that is not listed is hashed as its absolute form.
    let gen_rs = "foo/gen/out.rs";
    assert_eq!(
        local_key(gen_rs, &foo),
        local_key(&ws.path(gen_rs).display().to_string(), &foo)
    );
}

#[test]
fn a_cache_keeps_paths_read_from_two_folders_apart() {
    // rust-analyzer serves many crates in one process and sets the current
    // folder for each expansion.
    let root = TempDir::new("cwd");
    root.file("src/m.rs");
    let elsewhere = TempDir::new("cwd-elsewhere");
    elsewhere.file("src/m.rs");
    let from = |dir: &TempDir| CrateInfo {
        current_dir: Some(dir.0.clone()),
        ..krate(&root.0)
    };
    let relative = site(Path::new("src/m.rs"), 1, 1);
    let cache = Cache::new();
    let there = file_id_at(&relative, &from(&elsewhere), Some(&cache)).unwrap();
    assert!(!there.is_exact());
    let here = file_id_at(&relative, &from(&root), Some(&cache)).unwrap();
    assert_eq!(here.key(), FileKey::Exact(0));
}

#[test]
fn site_at_refuses_another_file() {
    let dir = TempDir::new("site-at");
    let a = dir.file("a.rs");
    let b = dir.file("b.rs");
    let info = krate(&dir.0);
    let list = FileList::scan(&dir.0, None).unwrap();

    let file = of_site(&site(&a, 1, 1), &info, Some(&list));
    assert_eq!(
        file.site_at(&site(&a, 3, 4)),
        Some(id(FileKey::Exact(0), 3, 4, info.hash(Some(&list))))
    );
    assert_eq!(file.site_at(&site(&b, 3, 4)), None);
    // The same name, but not a file on disk: another file.
    assert_eq!(file.site_at(&made_up(&a.display().to_string(), 3, 4)), None);

    let made = of_site(&made_up("<x>", 1, 1), &info, None);
    assert!(made.site_at(&made_up("<x>", 2, 2)).is_some());
    assert_eq!(made.site_at(&made_up("<y>", 2, 2)), None);
    assert_eq!(made.site_at(&site(Path::new("<x>"), 2, 2)), None);
}

#[test]
fn site_or_lookup_finds_the_other_file() {
    let dir = TempDir::new("lookup");
    let a = dir.file("a.rs");
    let b = dir.file("b.rs");
    let info = krate(&dir.0);
    let cache = Cache::new();

    let file = file_id_at(&site(&a, 1, 1), &info, Some(&cache)).unwrap();
    let in_a = site(&a, 5, 6);
    let in_b = site(&b, 5, 6);
    assert_eq!(
        file.site_or_lookup_at(&in_a, &info, Some(&cache)),
        file.site_at(&in_a)
    );
    let from_b = file.site_or_lookup_at(&in_b, &info, Some(&cache)).unwrap();
    assert_eq!(from_b, id(FileKey::Exact(1), 5, 6, file.krate()));
    assert_eq!(file.site_or_lookup_at(&in_b, &info, None), Some(from_b));
}

// ---------------------------------------------------------------- no place

#[test]
fn no_place_gives_none_everywhere() {
    let dir = TempDir::new("no-place");
    let a = dir.file("a.rs");
    let info = krate(&dir.0);
    let list = FileList::scan(&dir.0, None).unwrap();
    let cache = Cache::new();

    assert_eq!(FileId::of_site(&nowhere(), &info, Some(&list)), None);
    assert_eq!(FileId::of_site(&nowhere(), &info, None), None);
    assert_eq!(file_id_at(&nowhere(), &info, Some(&cache)), None);
    assert_eq!(file_id_at(&nowhere(), &info, None), None);
    let no_folder = CrateInfo {
        manifest_dir: None,
        ..info.clone()
    };
    assert_eq!(file_id_at(&nowhere(), &no_folder, None), None);

    // A file found for a real place never holds a site with no place.
    for file in [
        file_id_at(&site(&a, 1, 1), &info, Some(&cache)).unwrap(),
        file_id_at(&made_up("<x>", 1, 1), &info, Some(&cache)).unwrap(),
    ] {
        assert_eq!(file.site_at(&nowhere()), None);
        assert_eq!(
            file.site_or_lookup_at(&nowhere(), &info, Some(&cache)),
            None
        );
        assert_eq!(file.site_or_lookup_at(&nowhere(), &info, None), None);
    }

    // A name alone, or a file on disk alone, is a place.
    assert!(FileId::of_site(&made_up("<x>", 1, 1), &info, None).is_some());
    let file_only = Site {
        file: String::new(),
        ..site(&a, 1, 1)
    };
    assert!(of_site(&file_only, &info, Some(&list)).is_exact());
}

// ---------------------------------------------------------------- Cache

#[test]
fn cache_lists_a_folder_once() {
    let dir = TempDir::new("once");
    let b = dir.file("src/b.rs");
    let info = krate(&dir.0);
    let cache = Cache::new();
    let old_b = file_id_at(&site(&b, 1, 1), &info, Some(&cache)).unwrap();
    assert_eq!(old_b.key(), FileKey::Exact(0));

    // A new file that sorts first would move `b.rs` in a new list.
    let a = dir.file("src/a.rs");
    let new_a = file_id_at(&site(&a, 1, 1), &info, None).unwrap();
    let new_b = file_id_at(&site(&b, 1, 1), &info, None).unwrap();
    assert_eq!(new_a.key(), FileKey::Exact(0));
    assert_eq!(new_b.key(), FileKey::Exact(1));
    // The cache keeps its first list: `b.rs` keeps its position, and the new
    // file is not in it, so it gets a hashed key.
    assert_eq!(
        file_id_at(&site(&b, 1, 1), &info, Some(&cache)).unwrap(),
        old_b
    );
    let cached_a = file_id_at(&site(&a, 1, 1), &info, Some(&cache)).unwrap();
    assert!(matches!(cached_a.key(), FileKey::Hashed(_)));
    // The old list and the new one give different crate parts, so the old
    // `b.rs` and the new `a.rs`, both at position 0, never share a number.
    assert_eq!(cached_a.krate(), old_b.krate());
    assert_ne!(old_b.krate(), new_a.krate());
    assert_ne!(
        old_b.site_at(&site(&b, 1, 1)).unwrap().to_u128(),
        new_a.site_at(&site(&a, 1, 1)).unwrap().to_u128()
    );
}

#[test]
fn cache_and_no_cache_agree() {
    let dir = TempDir::new("agree");
    let files = [dir.file("src/lib.rs"), dir.file("src/x/y.rs")];
    let outside = TempDir::new("agree-outside");
    let other = outside.file("z.rs");
    let info = krate(&dir.0);
    let cache = Cache::new();
    for path in files.iter().chain([&other]) {
        let at = site(path, 7, 9);
        let cached = file_id_at(&at, &info, Some(&cache));
        assert_eq!(cached, file_id_at(&at, &info, None));
        // Asked again, from the cache's table of paths.
        assert_eq!(cached, file_id_at(&at, &info, Some(&cache)));
    }
    let no_file = made_up("<command line>", 1, 1);
    assert_eq!(
        file_id_at(&no_file, &info, Some(&cache)),
        file_id_at(&no_file, &info, None)
    );
}

#[test]
fn cache_lists_a_folder_once_per_out_dir() {
    let dir = TempDir::new("out-dirs");
    dir.file("src/lib.rs");
    let gen_rs = dir.file("build-a/out/gen.rs");
    let with_out = |out: &str| CrateInfo {
        out_dir: Some(dir.path(out)),
        ..krate(&dir.0)
    };
    let cache = Cache::new();
    // With `build-a` as the build folder, `gen.rs` is not listed; with
    // another, it is.
    let skipped = file_id_at(&site(&gen_rs, 1, 1), &with_out("build-a/out"), Some(&cache));
    let listed = file_id_at(&site(&gen_rs, 1, 1), &with_out("build-b/out"), Some(&cache));
    assert!(!skipped.unwrap().is_exact());
    assert_eq!(listed.unwrap().key(), FileKey::Exact(0));
}

#[test]
fn cache_of_a_folder_that_cannot_be_listed() {
    let dir = TempDir::new("unlisted");
    let a = dir.file("a.rs");
    let info = krate(&dir.path("no-such-folder"));
    let cache = Cache::new();
    let cached = file_id_at(&site(&a, 1, 1), &info, Some(&cache)).unwrap();
    assert!(!cached.is_exact());
    assert_eq!(cached.krate(), info.hash(None));
    assert_eq!(file_id_at(&site(&a, 1, 1), &info, None), Some(cached));
}

#[test]
fn cache_is_send_sync_and_static() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Cache>();
    static CACHE: Cache = Cache::new();
    let dir = TempDir::new("static");
    let a = dir.file("a.rs");
    let file = file_id_at(&site(&a, 1, 1), &krate(&dir.0), Some(&CACHE)).unwrap();
    assert!(file.is_exact());
    let _ = Cache::default();
}

// ---------------------------------------------------------------- crate part

#[test]
fn fnv_test_vectors() {
    let fnv = |bytes: &[u8]| {
        let mut hash = Fnv::new();
        hash.bytes(bytes);
        hash.0
    };
    assert_eq!(fnv(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv(b"foobar"), 0x8594_4171_f739_67e8);
}

#[test]
fn crate_part_fields() {
    let base = krate(Path::new("/a"));
    // Not the folders.
    let moved = CrateInfo {
        manifest_dir: Some("/b".into()),
        out_dir: Some("/b/out".into()),
        cargo_home: Some("/home/b/.cargo".into()),
        current_dir: Some("/b".into()),
        ..base.clone()
    };
    assert_eq!(base.hash(None), moved.hash(None));
    // Each name, the version, the binary, whether it is a test or bench, and
    // the doctest.
    let doctest = |source: &str, line: &str| CrateInfo {
        doctest: Some((source.into(), line.into())),
        ..base.clone()
    };
    let changed = [
        CrateInfo {
            name: "other".into(),
            ..base.clone()
        },
        CrateInfo {
            package: "other".into(),
            ..base.clone()
        },
        CrateInfo {
            version: "0.1.1".into(),
            ..base.clone()
        },
        CrateInfo {
            bin: Some(String::new()),
            ..base.clone()
        },
        CrateInfo {
            bin: Some("main".into()),
            ..base.clone()
        },
        CrateInfo {
            target_tmpdir_set: true,
            ..base.clone()
        },
        doctest("/a/src/lib.rs", "10"),
        doctest("/a/src/lib.rs", "20"),
        doctest("/a/src/m.rs", "10"),
        doctest("/a/src/lib.rs", ""),
    ];
    let mut hashes: Vec<u64> = changed.iter().map(|info| info.hash(None)).collect();
    hashes.push(base.hash(None));
    let count = hashes.len();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), count, "two crate parts are equal");
    // A separator between fields: ("ab", "c") is not ("a", "bc").
    let split = |name: &str, package: &str| CrateInfo {
        name: name.into(),
        package: package.into(),
        ..base.clone()
    };
    assert_ne!(split("ab", "c").hash(None), split("a", "bc").hash(None));
}

#[test]
fn crate_part_holds_no_absolute_doctest_path() {
    let at = |root: &str, source: &str| CrateInfo {
        current_dir: Some(root.into()),
        doctest: Some((source.into(), "3".into())),
        ..krate(Path::new(root))
    };
    assert_eq!(
        at("/home/a/demo", "/home/a/demo/src/lib.rs").hash(None),
        at("/srv/b/demo", "/srv/b/demo/src/lib.rs").hash(None)
    );
    // A relative path is read from the current folder first.
    assert_eq!(
        at("/home/a/demo", "src/lib.rs").hash(None),
        at("/srv/b/demo", "/srv/b/demo/src/lib.rs").hash(None)
    );
}

#[test]
fn crate_part_follows_the_file_list() {
    let dir = TempDir::new("list-hash");
    let a = dir.file("src/a.rs");
    let info = krate(&dir.0);
    let first = FileList::scan(&dir.0, None).unwrap();
    dir.file("src/b.rs");
    let more = FileList::scan(&dir.0, None).unwrap();
    fs::remove_file(dir.path("src/b.rs")).unwrap();
    let again = FileList::scan(&dir.0, None).unwrap();
    assert_ne!(info.hash(Some(&first)), info.hash(Some(&more)));
    assert_eq!(info.hash(Some(&first)), info.hash(Some(&again)));
    // No list counts as a list with no files.
    let empty = FileList::from_paths(dir.0.clone(), Vec::new());
    assert_eq!(info.hash(None), info.hash(Some(&empty)));
    assert_ne!(info.hash(None), info.hash(Some(&first)));
    // Not the folder: the same paths under another folder, the same part.
    let elsewhere = TempDir::new("list-hash-elsewhere");
    elsewhere.file("src/a.rs");
    let copy = FileList::scan(&elsewhere.0, None).unwrap();
    assert_eq!(info.hash(Some(&first)), info.hash(Some(&copy)));
    // A file takes its crate part from the list its key was looked up in.
    let file = of_site(&site(&a, 1, 1), &info, Some(&more));
    assert_eq!(file.krate(), info.hash(Some(&more)));
}

#[test]
fn crates_built_with_old_and_new_lists_do_not_clash() {
    // Package `foo`: its library is built while `examples/a.rs` is there;
    // the test `tests/foo.rs`, which has the same name, after it is gone.
    let dir = TempDir::new("old-new");
    dir.file("examples/a.rs");
    let lib = dir.file("src/lib.rs");
    let test = dir.file("tests/foo.rs");
    let library = krate(&dir.0);
    let in_lib = site(&lib, 5, 1);
    let lib_id = file_id_at(&in_lib, &library, None)
        .unwrap()
        .site_at(&in_lib)
        .unwrap();
    fs::remove_file(dir.path("examples/a.rs")).unwrap();
    let in_test = site(&test, 5, 1);
    let test_id = file_id_at(&in_test, &library, None)
        .unwrap()
        .site_at(&in_test)
        .unwrap();
    // Both files have position 1, in their own lists.
    assert_eq!(lib_id.file(), FileKey::Exact(1));
    assert_eq!(test_id.file(), FileKey::Exact(1));
    assert_ne!(lib_id.to_u128(), test_id.to_u128());
    // With the same list, `CARGO_TARGET_TMPDIR` still tells the test apart.
    let as_test = CrateInfo {
        target_tmpdir_set: true,
        ..library.clone()
    };
    let lib_now = file_id_at(&in_lib, &library, None).unwrap();
    let test_now = file_id_at(&in_lib, &as_test, None).unwrap();
    assert_eq!(lib_now.key(), test_now.key());
    assert_ne!(lib_now.krate(), test_now.krate());
}

#[test]
fn crate_info_from_env() {
    // Cargo sets these when it runs a test too.
    let info = CrateInfo::from_env();
    assert_eq!(
        info.manifest_dir.as_deref(),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")))
    );
    assert_eq!(info.package, env!("CARGO_PKG_NAME"));
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.current_dir, std::env::current_dir().ok());
}

// ---------------------------------------------------------------- doctests

#[test]
fn doctest_text_never_gets_an_exact_key() {
    let dir = TempDir::new("doctest");
    let lib = dir.file("src/lib.rs");
    let module = dir.file("src/m.rs");
    let list = FileList::scan(&dir.0, None).unwrap();
    let plain = krate(&dir.0);
    let doctest = in_doctest(&dir.0, &lib, "12");
    let at = site(&lib, 5, 1);

    // Outside a doctest, `src/lib.rs` has its exact key.
    let lib_file = of_site(&at, &plain, Some(&list));
    assert_eq!(lib_file.key(), FileKey::Exact(0));
    // In a doctest taken from `src/lib.rs`, a span that names that file gets
    // a hashed key, of the doctest's file and line.
    let text = of_site(&at, &doctest, Some(&list));
    assert!(!text.is_exact());
    assert_ne!(text.key(), of_site(&at, &plain, None).key());
    let other_line = in_doctest(&dir.0, &lib, "40");
    assert_ne!(text.key(), of_site(&at, &other_line, Some(&list)).key());
    // The same with a cache or without one.
    let cache = Cache::new();
    assert_eq!(file_id_at(&at, &doctest, Some(&cache)), Some(text.clone()));
    assert_eq!(file_id_at(&at, &doctest, None), Some(text.clone()));
    // The other files keep their exact keys.
    let in_module = of_site(&site(&module, 5, 1), &doctest, Some(&list));
    assert_eq!(in_module.key(), FileKey::Exact(1));
    // The doctest's crate part is not the library's.
    assert_ne!(text.krate(), lib_file.krate());
    assert_eq!(text.krate(), in_module.krate());
}

#[cfg(unix)]
#[test]
fn doctest_file_compared_with_links_followed() {
    let dir = TempDir::new("doctest-links");
    let lib = dir.file("src/lib.rs");
    let other = TempDir::new("doctest-links-alias");
    std::os::unix::fs::symlink(&dir.0, other.path("alias")).unwrap();
    let list = FileList::scan(&dir.0, None).unwrap();
    let doctest = in_doctest(&dir.0, &other.path("alias/src/lib.rs"), "3");
    assert!(!of_site(&site(&lib, 1, 1), &doctest, Some(&list)).is_exact());
}

#[test]
fn doctest_file_relative_to_the_current_folder() {
    let dir = TempDir::new("doctest-relative");
    let lib = dir.file("src/lib.rs");
    let list = FileList::scan(&dir.0, None).unwrap();
    let doctest = CrateInfo {
        current_dir: Some(dir.0.clone()),
        ..in_doctest(&dir.0, Path::new("src/lib.rs"), "3")
    };
    assert!(!of_site(&site(&lib, 1, 1), &doctest, Some(&list)).is_exact());
    // Read from another folder, it names another file.
    let elsewhere = TempDir::new("doctest-relative-elsewhere");
    let from_elsewhere = CrateInfo {
        current_dir: Some(elsewhere.0.clone()),
        ..doctest.clone()
    };
    assert!(of_site(&site(&lib, 1, 1), &from_elsewhere, Some(&list)).is_exact());
}

#[test]
fn same_file_path_rules() {
    let dir = TempDir::new("same-path");
    let a = dir.file("a.rs");
    assert!(same_file_path(&a, &a));
    assert!(same_file_path(&a, &dir.path("./a.rs")));
    assert!(!same_file_path(&a, &dir.path("b.rs")));
    // Paths of no file are the same only if they are equal.
    assert!(same_file_path(
        Path::new("/no/such.rs"),
        Path::new("/no/such.rs")
    ));
    assert!(!same_file_path(
        Path::new("/no/such.rs"),
        Path::new("/no/other.rs")
    ));
}

// ---------------------------------------------------------------- packing

#[test]
fn packing_layout() {
    let krate = 0x1234_5678_9abc_def0;
    assert_eq!(
        id(FileKey::Exact(3), 5, 7, krate).to_u128(),
        (3 << 96) | (5 << 72) | (7 << 52) | 0x4_5678_9abc_def0
    );
    // A hashed key: tag 1 and the low 30 bits of the hash.
    assert_eq!(
        id(FileKey::Hashed(u64::MAX), 0, 0, 0).to_u128(),
        (1 << 126) | (((1 << 30) - 1) << 96)
    );
    assert_eq!(
        id(FileKey::Hashed(0xFFFF_FFFF_C000_0005), 0, 0, 0).to_u128(),
        (1 << 126) | (5 << 96)
    );
    // The largest parts that fit fill every bit.
    let full = id(
        FileKey::Exact((1 << 30) - 1),
        (1 << 24) - 1,
        (1 << 20) - 1,
        u64::MAX,
    );
    assert_eq!(full.to_u128(), u128::MAX >> 2);
    let full_hashed = SiteId {
        file: FileKey::Hashed(u64::MAX),
        ..full
    };
    assert_eq!(full_hashed.to_u128(), (u128::MAX >> 2) | (1 << 126));
    // An exact key never packs to a hashed one.
    assert_ne!(
        id(FileKey::Exact(5), 1, 1, 0).to_u128(),
        id(FileKey::Hashed(5), 1, 1, 0).to_u128()
    );
}

#[test]
#[should_panic(expected = "line 16777216 does not fit in 24 bits")]
fn packing_panics_on_a_long_file() {
    id(FileKey::Exact(0), 1 << 24, 1, 0).to_u128();
}

#[test]
#[should_panic(expected = "column 1048576 does not fit in 20 bits")]
fn packing_panics_on_a_long_line() {
    id(FileKey::Exact(0), 1, 1 << 20, 0).to_u128();
}

#[test]
#[should_panic(expected = "file position 1073741824 does not fit in 30 bits")]
fn packing_panics_on_many_files() {
    id(FileKey::Exact(1 << 30), 1, 1, 0).to_u128();
}

// ---------------------------------------------------------------- digits

/// The digits of `text` (written by `format!`) as numbers.
fn digits_of(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| c.to_digit(16).unwrap() as u8)
        .collect()
}

#[test]
fn digits_in_bases_2_8_10_16() {
    let site = id(FileKey::Exact(9), 123, 45, 0xdead_beef);
    let n = site.to_u128();
    assert_eq!(site.to_digits(2), digits_of(&format!("{n:b}")));
    assert_eq!(site.to_digits(8), digits_of(&format!("{n:o}")));
    assert_eq!(site.to_digits(10), digits_of(&format!("{n}")));
    assert_eq!(site.to_digits(16), digits_of(&format!("{n:x}")));
    // Base 256: the bytes, with no leading zeros.
    let bytes = n.to_be_bytes();
    let first = bytes.iter().position(|&byte| byte != 0).unwrap();
    assert_eq!(site.to_digits(256), &bytes[first..]);
    // A small number: no leading zeros.
    assert_eq!(id(FileKey::Exact(0), 0, 0, 5).to_digits(2), [1, 0, 1]);
}

#[test]
fn digits_of_zero() {
    let zero = id(FileKey::Exact(0), 0, 0, 0);
    assert_eq!(zero.to_u128(), 0);
    for radix in [2, 10, 256] {
        assert_eq!(zero.to_digits(radix), [0]);
    }
}

#[test]
#[should_panic(expected = "radix 1 is not between 2 and 256")]
fn digits_panic_on_radix_1() {
    id(FileKey::Exact(0), 1, 1, 0).to_digits(1);
}

#[test]
#[should_panic(expected = "radix 257 is not between 2 and 256")]
fn digits_panic_on_radix_257() {
    id(FileKey::Exact(0), 1, 1, 0).to_digits(257);
}
