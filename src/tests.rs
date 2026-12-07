//! Unit tests of the pieces that do not need a `Span`.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

/// A new, empty folder under the system's temporary folder, removed when
/// dropped. Its path has its symbolic links followed, as the current folder
/// has.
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
        TempDir(fs::canonicalize(&path).unwrap())
    }

    /// Writes an empty file at `relative`, making its folders.
    fn file(&self, relative: &str) -> PathBuf {
        self.file_with(relative, "")
    }

    /// Writes `text` to a file at `relative`, making its folders.
    fn file_with(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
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

// ---------------------------------------------------------------- fixtures

/// `text` as a JSON string.
fn json(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// One package of a fixture's `cargo metadata`: its name, its folder, and
/// its source (`None` for a local package). Only the fields `cargo_metadata`
/// needs.
fn package_json(name: &str, folder: &Path, source: Option<&str>) -> String {
    format!(
        "{{\"name\":{},\"version\":\"0.1.0\",\"id\":{},\"source\":{},\"dependencies\":[],\
         \"targets\":[],\"features\":{{}},\"manifest_path\":{}}}",
        json(name),
        json(&format!("{name}@0.1.0")),
        source.map_or_else(|| "null".to_owned(), json),
        json(&folder.join("Cargo.toml").display().to_string()),
    )
}

/// The output of `cargo metadata --format-version 1`, on one line, with
/// `packages` (from [`package_json`]), the workspace root, the target folder
/// and, if given, the build folder.
fn metadata_json(packages: &[String], root: &Path, target: &Path, build: Option<&Path>) -> String {
    let build = build.map_or_else(String::new, |build| {
        format!(
            ",\"build_directory\":{}",
            json(&build.display().to_string())
        )
    });
    format!(
        "{{\"packages\":[{}],\"workspace_members\":[],\"resolve\":null,\"workspace_root\":{},\
         \"target_directory\":{}{build},\"version\":1}}",
        packages.join(","),
        json(&root.display().to_string()),
        json(&target.display().to_string()),
    )
}

/// A workspace on disk: the folder, its metadata and its local packages.
struct Workspace {
    dir: TempDir,
    json: String,
    packages: LocalPackages,
}

/// The source of a package from crates.io, in a fixture.
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// A workspace with `files` (relative paths, written empty) and the local
/// packages at the folders `locals` ("" for the root), numbered in that
/// order, with a registry package listed before them and between them, and
/// a build folder `target` with a `CACHEDIR.TAG`.
fn workspace(name: &str, locals: &[&str], files: &[&str]) -> Workspace {
    let dir = TempDir::new(name);
    for file in files {
        dir.file(file);
    }
    dir.file("target/CACHEDIR.TAG");
    let mut packages = vec![package_json(
        "serde",
        &dir.path("../serde"),
        Some(CRATES_IO),
    )];
    for (i, folder) in locals.iter().enumerate() {
        dir.file(format!("{folder}/Cargo.toml").trim_start_matches('/'));
        packages.push(package_json(&format!("p{i}"), &dir.path(folder), None));
        packages.push(package_json("rand", &dir.path("../rand"), Some(CRATES_IO)));
    }
    let target = dir.path("target");
    let json = metadata_json(&packages, &dir.0, &target, None);
    let packages =
        LocalPackages::from_json(&json, &dir.0, &target).expect("the fixture's packages");
    Workspace {
        dir,
        json,
        packages,
    }
}

/// A crate of the workspace at `root`, compiled by cargo there: the root
/// file is relative, and rustc's `--out-dir` is in `root/target`. `CARGO` is
/// [`stand_in_cargo`], so that [`fake_cargo`] can stand in for
/// `cargo metadata`.
fn member(root: &Path) -> CrateInfo {
    CrateInfo {
        cargo: Some(stand_in_cargo(root)),
        rustc_out_dir: Some(root.join("target/debug/deps")),
        root_file: Some("src/lib.rs".into()),
        cargo_home: None,
        current_dir: Some(root.to_path_buf()),
        doctest: None,
    }
}

/// A crate compiled outside any cargo build, in the folder `dir`.
fn no_cargo(dir: &Path) -> CrateInfo {
    CrateInfo {
        cargo: None,
        rustc_out_dir: None,
        root_file: None,
        ..member(dir)
    }
}

/// What a [`member`] of the workspace at `root` runs as `cargo`: `/bin/sh`
/// on Unix, which then reads the script `metadata` in `root` (the first
/// argument); on Windows, the batch file `cargo.bat` in `root`.
fn stand_in_cargo(root: &Path) -> PathBuf {
    if cfg!(windows) {
        root.join("cargo.bat")
    } else {
        let _ = root;
        "/bin/sh".into()
    }
}

/// Makes the `cargo metadata ...` that [`LocalPackages::load`] runs for a
/// [`member`] of the workspace at `root` print `json` and add a line to the
/// file `runs`. On Unix, `sh` reads the script `metadata` in the current
/// folder, which is `root`: the script is read, never executed, so writing it
/// cannot race with another test that starts a process. On Windows, `cargo.bat`
/// prints the file `metadata.json`.
fn fake_cargo(root: &Path, json: &str, runs: &Path) {
    if cfg!(windows) {
        let json_file = root.join("metadata.json");
        fs::write(&json_file, json).unwrap();
        let script = format!(
            "@echo off\r\necho run>>\"{}\"\r\ntype \"{}\"\r\n",
            runs.display(),
            json_file.display()
        );
        fs::write(root.join("cargo.bat"), script).unwrap();
    } else {
        let script = format!(
            "echo run >> '{}'\nprintf '%s\\n' '{}'\n",
            runs.display(),
            json.replace('\'', "'\\''")
        );
        fs::write(root.join("metadata"), script).unwrap();
    }
}

/// Makes the `cargo metadata ...` of a [`member`] of the workspace at `root`
/// fail, as `--frozen` does with no `Cargo.lock`.
fn failing_cargo(root: &Path) {
    if cfg!(windows) {
        let script = "@echo off\r\necho error: no lock file 1>&2\r\nexit /b 101\r\n";
        fs::write(root.join("cargo.bat"), script).unwrap();
    } else {
        let script = "echo 'error: no lock file' >&2\nexit 101\n";
        fs::write(root.join("metadata"), script).unwrap();
    }
}

/// `path`, an absolute path written the Unix way, made absolute on this
/// platform too: on Windows, on the drive `C:`.
fn abs(path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{path}"))
    } else {
        PathBuf::from(path)
    }
}

/// How many times the fake cargo ran.
fn runs(file: &Path) -> usize {
    fs::read_to_string(file).map_or(0, |text| text.lines().count())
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

/// The [`SiteUnique`] of `site` in `krate`, with no cache.
fn id_of(site: &Site, krate: &CrateInfo) -> SiteUnique {
    SiteUnique::of_site(site, krate, None).unwrap()
}

/// The file key of `site` in `krate`, with `packages` as the local packages.
fn key_of(site: &Site, krate: &CrateInfo, packages: Option<&LocalPackages>) -> FileKey {
    file_unique_with(&id_of(site, krate).path, krate, packages).key
}

/// The key of the file at `file`, without packages, in `krate`.
fn hashed_key(file: impl AsRef<Path>, krate: &CrateInfo) -> FileKey {
    let site = Site {
        local_file: Some(file.as_ref().to_path_buf()),
        // Made up, to show that it is not used.
        file: "remapped".into(),
        line: 1,
        column: 1,
    };
    key_of(&site, krate, None)
}

fn local(package: u32, file: u32) -> FileKey {
    FileKey::Local { package, file }
}

fn position(line: u32, column: u32) -> Place {
    Place::Position { line, column }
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
        // The folder that holds the build folder, with no `CACHEDIR.TAG`.
        "out-build/debug/build/foo-1/out/gen.rs",
    ] {
        dir.file(file);
    }
    let build_dir = dir.path("out-build/debug");
    let list = FileList::scan(&dir.0, Some(&build_dir)).unwrap();
    assert_eq!(list.paths, ["src/lib.rs", "src/target/linux.rs"]);
    // Without a build folder, or with one outside the root, that folder is
    // walked.
    let with_build = [
        "out-build/debug/build/foo-1/out/gen.rs",
        "src/lib.rs",
        "src/target/linux.rs",
    ];
    assert_eq!(FileList::scan(&dir.0, None).unwrap().paths, with_build);
    let elsewhere = TempDir::new("build-folders-out");
    let outside = elsewhere.path("target");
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
    // `tests/probe` and `tests/pkg-a` have a `Cargo.toml`: other packages.
    assert!(
        list.paths
            .iter()
            .all(|path| !path.starts_with("tests/probe/")
                && !path.starts_with("tests/pkg-a/")
                && !path.starts_with("target/"))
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

// ---------------------------------------------------------------- metadata

#[test]
fn local_packages_are_numbered_in_metadata_order() {
    // Listed as: serde (registry), p0 at `b`, rand, p1 at the root, rand,
    // p2 at `a`, rand. Only the local ones get numbers, in that order.
    let ws = workspace(
        "numbering",
        &["b", "", "a"],
        &["a/src/lib.rs", "b/src/lib.rs"],
    );
    let folders: Vec<(PathBuf, u32)> = vec![
        (ws.dir.path("b"), 0),
        (ws.dir.0.clone(), 1),
        (ws.dir.path("a"), 2),
    ];
    assert_eq!(ws.packages.folders, folders);
    assert_eq!(ws.packages.build_dir(), ws.dir.path("target"));
}

#[test]
fn metadata_of_another_build_is_refused() {
    let ws = workspace("other-build", &[""], &[]);
    let root = &ws.dir.0;
    let target = ws.dir.path("target");
    let packages = vec![package_json("p", root, None)];
    let accepts = |json: &str| LocalPackages::from_json(json, root, &target).is_some();
    assert!(accepts(&metadata_json(&packages, root, &target, None)));
    // Another target folder: another build.
    let elsewhere = ws.dir.path("elsewhere");
    assert!(!accepts(&metadata_json(&packages, root, &elsewhere, None)));
    // Another workspace root.
    assert!(!accepts(&metadata_json(
        &packages, &elsewhere, &target, None
    )));
    // A cargo that reports a build folder: that is what must match, even
    // when the target folder does.
    let build = ws.dir.path("build");
    assert!(!accepts(&metadata_json(
        &packages,
        root,
        &target,
        Some(&build)
    )));
    assert!(
        LocalPackages::from_json(
            &metadata_json(&packages, root, &elsewhere, Some(&build)),
            root,
            &build
        )
        .is_some()
    );
    // Not metadata at all.
    assert!(!accepts("{}"));
    assert!(!accepts("error: the lock file needs to be updated"));
}

#[test]
fn package_of_takes_the_longest_folder() {
    let ws = workspace(
        "nested",
        &["", "a", "a/inner"],
        &[
            "src/lib.rs",
            "a/src/lib.rs",
            "a/inner/src/lib.rs",
            "a/inner2/x.rs",
        ],
    );
    let of = |file: &str| ws.packages.package_of(&ws.dir.path(file)).map(|(n, _)| n);
    assert_eq!(of("src/lib.rs"), Some(0));
    assert_eq!(of("a/src/lib.rs"), Some(1));
    assert_eq!(of("a/inner/src/lib.rs"), Some(2));
    // A folder is taken as whole parts of the path: `a/inner2` is in `a`.
    assert_eq!(of("a/inner2/x.rs"), Some(1));
    // A file that is not there, and a file in no package.
    assert_eq!(of("a/src/gone.rs"), None);
    let outside = TempDir::new("nested-outside");
    let file = outside.file("x.rs");
    assert_eq!(ws.packages.package_of(&file), None);
}

#[test]
fn build_dir_is_the_folder_with_the_tag() {
    let dir = TempDir::new("build-dir");
    dir.file("target/CACHEDIR.TAG");
    dir.file("target/debug/build/x/1234/out/lib.rs");
    // The new layout of nightly cargo and the old one.
    assert_eq!(
        build_dir_of(&dir.path("target/debug/build/x/1234/out")),
        Some(dir.path("target"))
    );
    assert_eq!(
        build_dir_of(&dir.path("target/debug/deps")),
        Some(dir.path("target"))
    );
    // The nearest tag wins: a build folder inside the target folder.
    dir.file("target/build/CACHEDIR.TAG");
    assert_eq!(
        build_dir_of(&dir.path("target/build/debug/deps")),
        Some(dir.path("target/build"))
    );
    let untagged = TempDir::new("build-dir-untagged");
    assert_eq!(build_dir_of(&untagged.path("debug/deps")), None);
}

/// rustc's arguments as cargo gives them, after the program's name.
fn cargo_args(root_file: &str) -> Vec<OsString> {
    [
        "--crate-name",
        "foo",
        "--edition=2024",
        root_file,
        "--error-format=json",
        "--crate-type",
        "lib",
        "-C",
        "metadata=0123",
        "--check-cfg",
        "cfg(feature, values(\"x.rs\"))",
        "--cfg",
        "feature=\"y.rs\"",
        "--out-dir",
        "/w/target/debug/deps",
        "-L",
        "dependency=/w/target/debug/deps",
        "--extern",
        "bar=/w/target/debug/deps/libbar.rlib",
    ]
    .iter()
    .map(OsString::from)
    .collect()
}

#[test]
fn rustc_arguments() {
    let out = Some(PathBuf::from("/w/target/debug/deps"));
    assert_eq!(
        read_rustc_args(cargo_args("src/lib.rs")),
        (out.clone(), Some("src/lib.rs".into()))
    );
    assert_eq!(
        read_rustc_args(cargo_args("/reg/foo-1.0.0/src/lib.rs")),
        (out.clone(), Some("/reg/foo-1.0.0/src/lib.rs".into()))
    );
    // Under clippy-driver, rustc's path comes first.
    let mut wrapped = vec![OsString::from("/toolchain/bin/rustc")];
    wrapped.extend(cargo_args("a/src/lib.rs"));
    assert_eq!(
        read_rustc_args(wrapped),
        (out.clone(), Some("a/src/lib.rs".into()))
    );
    // `--out-dir=DIR`; standard input; two candidates.
    let args = |list: &[&str]| read_rustc_args(list.iter().map(OsString::from));
    assert_eq!(
        args(&["--out-dir=/o", "main.rs"]),
        (Some("/o".into()), Some("main.rs".into()))
    );
    assert_eq!(args(&["-", "--crate-type", "bin"]), (None, None));
    assert_eq!(args(&["a.rs", "b.rs"]), (None, None));
    // An option's value that ends in `.rs` is not the root file.
    assert_eq!(args(&["--crate-name", "x.rs", "-o", "y.rs"]), (None, None));
}

#[test]
fn workspace_root_needs_cargo_and_a_relative_root_file() {
    let at = Path::new("/w");
    assert_eq!(member(at).workspace_root(), Some(at));
    let absolute = CrateInfo {
        root_file: Some(abs("/reg/foo-1.0.0/src/lib.rs")),
        ..member(at)
    };
    assert_eq!(absolute.workspace_root(), None);
    let without_cargo = CrateInfo {
        cargo: None,
        ..member(at)
    };
    assert_eq!(without_cargo.workspace_root(), None);
    let stdin = CrateInfo {
        root_file: None,
        ..member(at)
    };
    assert_eq!(stdin.workspace_root(), None);
}

#[test]
fn load_runs_cargo_once_per_cache() {
    let ws = workspace("load", &[""], &["src/lib.rs", "src/m.rs"]);
    let runs_file = ws.dir.path("runs.txt");
    fake_cargo(&ws.dir.0, &ws.json, &runs_file);
    let krate = member(&ws.dir.0);
    assert_eq!(LocalPackages::load(&krate), Some(ws.packages.clone()));
    assert_eq!(runs(&runs_file), 1);
    let cache = Cache::new();
    for file in ["src/lib.rs", "src/m.rs", "src/lib.rs"] {
        let at = site(&ws.dir.path(file), 1, 1);
        let id = SiteUnique::of_site(&at, &krate, Some(&cache)).unwrap();
        assert!(
            file_unique_at(&id.path, &krate, Some(&cache))
                .key
                .is_local()
        );
    }
    assert_eq!(runs(&runs_file), 2);
    // Without a cache, every call runs it.
    let at = site(&ws.dir.path("src/m.rs"), 1, 1);
    assert_eq!(
        file_unique_at(&id_of(&at, &krate).path, &krate, None).key,
        local(0, 1)
    );
    assert_eq!(runs(&runs_file), 3);
}

#[test]
fn load_is_not_tried_outside_the_workspace_root() {
    let ws = workspace("no-load", &[""], &["src/lib.rs"]);
    let runs_file = ws.dir.path("runs.txt");
    fake_cargo(&ws.dir.0, &ws.json, &runs_file);
    let at = site(&ws.dir.path("src/lib.rs"), 1, 1);
    // A crate cargo compiles in its own folder, from an absolute path: a
    // registry package, or a path dependency outside the workspace.
    let absolute = CrateInfo {
        root_file: Some(ws.dir.path("src/lib.rs")),
        ..member(&ws.dir.0)
    };
    // No build folder above `--out-dir`.
    let untagged = TempDir::new("no-load-untagged");
    let no_tag = CrateInfo {
        rustc_out_dir: Some(untagged.path("debug/deps")),
        ..member(&ws.dir.0)
    };
    for krate in [absolute, no_tag, no_cargo(&ws.dir.0)] {
        assert_eq!(LocalPackages::load(&krate), None);
        let key = file_unique_at(&id_of(&at, &krate).path, &krate, Some(&Cache::new())).key;
        assert!(!key.is_local());
    }
    assert_eq!(runs(&runs_file), 0);
}

#[test]
fn load_refuses_failure_and_another_build() {
    let ws = workspace("refuse", &[""], &["src/lib.rs"]);
    let runs_file = ws.dir.path("runs.txt");
    let krate = member(&ws.dir.0);
    // `cargo metadata` fails, as `--frozen` does with no `Cargo.lock`.
    failing_cargo(&ws.dir.0);
    assert_eq!(LocalPackages::load(&krate), None);
    // Metadata of a build in another target folder.
    let other = metadata_json(
        &[package_json("p", &ws.dir.0, None)],
        &ws.dir.0,
        &ws.dir.path("elsewhere"),
        None,
    );
    fake_cargo(&ws.dir.0, &other, &runs_file);
    assert_eq!(LocalPackages::load(&krate), None);
    assert_eq!(runs(&runs_file), 1);
    let at = site(&ws.dir.path("src/lib.rs"), 1, 1);
    let key = file_unique_at(&id_of(&at, &krate).path, &krate, Some(&Cache::new())).key;
    assert!(!key.is_local());
}

// ---------------------------------------------------------------- file keys

#[test]
fn local_and_hashed_keys() {
    let ws = workspace(
        "keys",
        &["", "a"],
        &[
            "src/lib.rs",
            "src/m.rs",
            "a/src/lib.rs",
            "a/tests/t.rs",
            // A folder with a `Cargo.toml` that is not a local package.
            "fixture/Cargo.toml",
            "fixture/src/lib.rs",
            // Output of a build script, in the build folder.
            "target/debug/build/a-1/out/gen.rs",
        ],
    );
    let krate = member(&ws.dir.0);
    let key = |file: &str| key_of(&site(&ws.dir.path(file), 1, 1), &krate, Some(&ws.packages));
    assert_eq!(key("src/lib.rs"), local(0, 0));
    assert_eq!(key("src/m.rs"), local(0, 1));
    assert_eq!(key("a/src/lib.rs"), local(1, 0));
    assert_eq!(key("a/tests/t.rs"), local(1, 1));
    // Hashed: a file in no local package's list, a file in no local
    // package, and code that is not in a file on disk.
    let elsewhere = TempDir::new("keys-elsewhere");
    let outside = elsewhere.file("gen.rs");
    let hashed = [
        key("fixture/src/lib.rs"),
        key("target/debug/build/a-1/out/gen.rs"),
        key_of(&site(&outside, 1, 1), &krate, Some(&ws.packages)),
        key_of(&made_up("<command line>", 1, 1), &krate, Some(&ws.packages)),
    ];
    for key in hashed {
        assert!(matches!(key, FileKey::Hashed(_)), "{key:?}");
    }
    // No packages: every file is hashed.
    assert!(!key_of(&site(&ws.dir.path("src/lib.rs"), 1, 1), &krate, None).is_local());
    assert_ne!(
        key_of(&made_up("<x>", 1, 1), &krate, None),
        key_of(&made_up("<y>", 1, 1), &krate, None)
    );
}

#[test]
fn the_compiling_crate_does_not_matter() {
    // A file of package `a`, seen while compiling `b`: a's number, and the
    // same key as while compiling `a`.
    let ws = workspace(
        "which-crate",
        &["a", "b"],
        &["a/src/lib.rs", "b/src/lib.rs"],
    );
    let in_a = site(&ws.dir.path("a/src/lib.rs"), 1, 1);
    let mut b = member(&ws.dir.0);
    b.root_file = Some("b/src/lib.rs".into());
    let mut a = member(&ws.dir.0);
    a.root_file = Some("a/src/lib.rs".into());
    let from_b = key_of(&in_a, &b, Some(&ws.packages));
    assert_eq!(from_b, local(0, 0));
    assert_eq!(from_b, key_of(&in_a, &a, Some(&ws.packages)));
    assert_eq!(id_of(&in_a, &b), id_of(&in_a, &a));
}

/// A crate under cargo in the workspace root `/m/ws`, on a machine whose
/// cargo home is `/m/home/.cargo`. None of it is on disk.
fn on_machine(at: &str) -> CrateInfo {
    let at = abs(at);
    CrateInfo {
        cargo_home: Some(at.join("home/.cargo")),
        ..member(&at.join("ws"))
    }
}

#[test]
fn hashed_keys_of_known_folders_do_not_depend_on_the_machine() {
    let one = on_machine("/m1");
    let two = on_machine("/m2/deeper");
    for rest in [
        "ws/target/debug/build/foo-1/out/gen.rs",
        "ws/foo/src/gen.rs",
        "home/.cargo/registry/src/index-1/serde-1.0.0/src/lib.rs",
        "home/.cargo/git/checkouts/dep-1a2b/abc1234/src/lib.rs",
    ] {
        assert_eq!(
            hashed_key(abs(&format!("/m1/{rest}")), &one),
            hashed_key(abs(&format!("/m2/deeper/{rest}")), &two),
            "{rest}"
        );
    }
    // A path under none of them is hashed whole.
    assert_ne!(
        hashed_key("/m1/elsewhere/gen.rs", &one),
        hashed_key("/m2/deeper/elsewhere/gen.rs", &two)
    );
}

#[test]
fn hashed_keys_differ_for_different_files_in_one_build() {
    // Crates of one build: two members of the workspace `/b/ws`, a path
    // dependency `/b/dep` compiled in its own folder, a registry package, and
    // a crate whose metadata failed. The same relative paths below several
    // folders must give different keys.
    let member_a = on_machine("/b");
    let member_b = CrateInfo {
        root_file: Some("other/src/lib.rs".into()),
        ..on_machine("/b")
    };
    let dep = CrateInfo {
        root_file: Some(abs("/b/dep/src/lib.rs")),
        current_dir: Some(abs("/b/dep")),
        ..on_machine("/b")
    };
    let registry = CrateInfo {
        root_file: Some(abs(
            "/b/home/.cargo/registry/src/index-1/x-1.0.0/src/lib.rs",
        )),
        current_dir: Some(abs("/b/home/.cargo/registry/src/index-1/x-1.0.0")),
        ..on_machine("/b")
    };
    let files = [
        "/b/ws/src/lib.rs",
        "/b/ws/dep/src/lib.rs",
        "/b/dep/src/lib.rs",
        "/b/src/lib.rs",
        "/b/home/.cargo/registry/src/index-1/x-1.0.0/src/lib.rs",
        "/b/home/.cargo/registry/src/index-2/x-1.0.0/src/lib.rs",
        "/b/home/.cargo/git/checkouts/x-1/abc/src/lib.rs",
        "/b/home/.cargo/git/checkouts/x-1/abd/src/lib.rs",
        "/b/ws/target/debug/build/x-1/out/gen.rs",
        "/b/ws/target/debug/build/y-1/out/gen.rs",
    ];
    let mut keys = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let mut from = Vec::new();
        for krate in [&member_a, &member_b, &dep, &registry] {
            from.push(hashed_key(abs(file), krate));
        }
        // One file: the same key in every crate whose current folder makes no
        // difference to it.
        from.sort();
        from.dedup();
        keys.extend(from.into_iter().map(|key| (key, i)));
    }
    // No key is shared by two files.
    keys.sort();
    for pair in keys.windows(2) {
        assert!(
            pair[0].0 != pair[1].0 || pair[0].1 == pair[1].1,
            "{} and {} share a key",
            files[pair[0].1],
            files[pair[1].1]
        );
    }
}

#[test]
fn the_local_file_is_hashed_not_the_display_name() {
    let one = on_machine("/m1");
    let at = |file: &str| Site {
        local_file: Some("/m1/ws/foo/src/gen.rs".into()),
        file: file.into(),
        line: 1,
        column: 1,
    };
    // Remapping changes the display name only.
    assert_eq!(
        key_of(&at("/m1/ws/foo/src/gen.rs"), &one, None),
        key_of(&at("/remapped/src/gen.rs"), &one, None)
    );
    assert_eq!(
        id_of(&at("/m1/ws/foo/src/gen.rs"), &one),
        id_of(&at("/remapped/src/gen.rs"), &one)
    );
    // With no file on disk, the display name is hashed as it is.
    let display = |file: &str, krate: &CrateInfo| key_of(&made_up(file, 1, 1), krate, None);
    assert_eq!(
        display("/remapped/src/gen.rs", &one),
        display("/remapped/src/gen.rs", &on_machine("/m2"))
    );
    assert_ne!(
        display("/m1/ws/foo/src/gen.rs", &one),
        hashed_key("/m1/ws/foo/src/gen.rs", &one)
    );
}

#[test]
fn relative_paths_are_read_from_the_current_folder() {
    // A workspace: rustc runs in its root, and spans name `foo/src/m.rs`.
    let ws = workspace("relative", &["foo"], &["foo/src/lib.rs", "foo/src/m.rs"]);
    let krate = member(&ws.dir.0);
    let relative = site(Path::new("foo/src/m.rs"), 1, 1);
    let id = id_of(&relative, &krate);
    assert_eq!(
        file_unique_with(&id.path, &krate, Some(&ws.packages)).key,
        local(0, 1)
    );
    // The path is made absolute, so the two spellings give one id.
    assert_eq!(id.path, FilePath::Local(ws.dir.path("foo/src/m.rs")));
    assert_eq!(id, id_of(&site(&ws.dir.path("foo/src/m.rs"), 1, 1), &krate));
    // A relative path that is in no package is hashed as its absolute form.
    let gen_rs = "foo/gen/out.rs";
    assert_eq!(
        hashed_key(gen_rs, &krate),
        hashed_key(ws.dir.path(gen_rs), &krate)
    );
}

#[test]
fn a_cache_keeps_two_builds_apart() {
    // rust-analyzer serves many crates in one process and sets the current
    // folder for each expansion.
    let one = workspace("two-builds-1", &[""], &["src/b.rs"]);
    let two = workspace("two-builds-2", &[""], &["src/a.rs", "src/b.rs"]);
    let runs_file = one.dir.path("runs.txt");
    fake_cargo(&one.dir.0, &one.json, &runs_file);
    fake_cargo(&two.dir.0, &two.json, &runs_file);
    let cache = Cache::new();
    let relative = site(Path::new("src/b.rs"), 1, 1);
    let key = |krate: &CrateInfo| {
        let id = SiteUnique::of_site(&relative, krate, Some(&cache)).unwrap();
        file_unique_at(&id.path, krate, Some(&cache)).key
    };
    assert_eq!(key(&member(&one.dir.0)), local(0, 0));
    assert_eq!(key(&member(&two.dir.0)), local(0, 1));
    assert_eq!(runs(&runs_file), 2);
}

// ---------------------------------------------------------------- site ids

/// The standard library's hash of `value`, to check that `Hash` agrees with
/// `Eq`.
fn std_hash<T: std::hash::Hash>(value: &T) -> u64 {
    use std::hash::{BuildHasher, RandomState};
    // One `RandomState`, so its keys are the same for every value.
    static STATE: std::sync::OnceLock<RandomState> = std::sync::OnceLock::new();
    STATE.get_or_init(RandomState::new).hash_one(value)
}

#[test]
fn site_unique_never_runs_cargo() {
    let ws = workspace("no-cargo", &[""], &["src/lib.rs", "src/m.rs"]);
    let runs_file = ws.dir.path("runs.txt");
    fake_cargo(&ws.dir.0, &ws.json, &runs_file);
    ws.dir.file_with("src/m.rs", THREE_CALLS);
    let krate = member(&ws.dir.0);
    let cache = Cache::new();
    // Site ids, with and without the cache, in two files: no cargo.
    let mut ids = Vec::new();
    for file in ["src/lib.rs", "src/m.rs"] {
        for (line, column) in [(1, 1), (2, 10), (9, 9)] {
            let at = site(&ws.dir.path(file), line, column);
            let id = SiteUnique::of_site(&at, &krate, Some(&cache)).unwrap();
            assert_eq!(SiteUnique::of_site(&at, &krate, None), Some(id.clone()));
            ids.push(id);
        }
    }
    assert_eq!(ids[4].place, Place::Index(1));
    assert_eq!(runs(&runs_file), 0);
    // The first `file_unique` with the cache runs it; the next ones do not.
    assert_eq!(
        file_unique_at(&ids[0].path, &krate, Some(&cache)).key,
        local(0, 0)
    );
    assert_eq!(runs(&runs_file), 1);
    assert_eq!(
        file_unique_at(&ids[3].path, &krate, Some(&cache)).key,
        local(0, 1)
    );
    assert_eq!(
        file_unique_at(&ids[0].path, &krate, Some(&cache)).key,
        local(0, 0)
    );
    assert_eq!(runs(&runs_file), 1);
    // Site ids made after it do not run it either.
    let late = SiteUnique::of_site(&site(&ws.dir.path("src/m.rs"), 1, 1), &krate, Some(&cache));
    assert_eq!(late.as_ref(), Some(&ids[3]));
    assert_eq!(runs(&runs_file), 1);
}

#[test]
fn site_uniques_are_equal_by_path_and_place() {
    let dir = TempDir::new("site-eq");
    let a = dir.file_with("a.rs", THREE_CALLS);
    let b = dir.file_with("b.rs", THREE_CALLS);
    let krate = no_cargo(&dir.0);
    let cache = Cache::new();
    let id = |site: &Site| SiteUnique::of_site(site, &krate, Some(&cache)).unwrap();

    // One path and one place: one id, whatever else the site says.
    let first = id(&site(&a, 2, 10));
    let renamed = id(&Site {
        file: "remapped/a.rs".into(),
        ..site(&a, 2, 10)
    });
    let relative = id(&site(Path::new("a.rs"), 2, 10));
    for same in [&renamed, &relative] {
        assert_eq!(&first, same);
        assert_eq!(first.cmp(same), std::cmp::Ordering::Equal);
        assert_eq!(std_hash(&first), std_hash(same));
    }
    assert_eq!(first.path, FilePath::Local(a.clone()));
    assert_eq!(first.place, Place::Index(1));

    // Another file at the same place, other places in the same file, a line
    // and column at the place of an index, and code not on disk with the
    // file's name: all different.
    let others = [
        id(&site(&b, 2, 10)),
        id(&site(&a, 1, 1)),
        id(&site(&a, 2, 16)),
        id(&site(&a, 2, 11)),
        id(&made_up(&a.display().to_string(), 2, 10)),
    ];
    assert_eq!(others[3].place, position(2, 11));
    let mut all = vec![first.clone()];
    all.extend(others);
    for (i, x) in all.iter().enumerate() {
        for (j, y) in all.iter().enumerate() {
            assert_eq!(x == y, i == j, "{x:?} {y:?}");
        }
    }
    let mut hashes: Vec<u64> = all.iter().map(std_hash).collect();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), all.len());

    // Code not on disk: equal by its display name and place.
    let made = id(&made_up("<x>", 3, 4));
    assert_eq!(made, id(&made_up("<x>", 3, 4)));
    assert_eq!(made.path, FilePath::Display("<x>".into()));
    assert_ne!(made, id(&made_up("<y>", 3, 4)));
    assert_ne!(made, id(&made_up("<x>", 3, 5)));
}

#[cfg(unix)]
#[test]
fn two_paths_to_one_file_give_two_ids() {
    let ws = workspace("two-paths", &[""], &[]);
    let real = ws.dir.file_with("src/real.rs", THREE_CALLS);
    std::os::unix::fs::symlink("real.rs", ws.dir.path("src/link.rs")).unwrap();
    let krate = member(&ws.dir.0);
    let by_real = id_of(&site(&real, 2, 10), &krate);
    let by_link = id_of(&site(&ws.dir.path("src/link.rs"), 2, 10), &krate);
    // Not the same path: two ids, though the place is the same.
    assert_ne!(by_real, by_link);
    assert_eq!(by_real.place, by_link.place);
    // A local key follows the link: one key.
    let key = |id: &SiteUnique| file_unique_with(&id.path, &krate, Some(&ws.packages)).key;
    assert_eq!(key(&by_real), local(0, 0));
    assert_eq!(key(&by_link), key(&by_real));
    // Without packages, each path is hashed as it is.
    assert_ne!(
        file_unique_with(&by_real.path, &krate, None).key,
        file_unique_with(&by_link.path, &krate, None).key
    );
}

#[test]
fn each_site_reads_its_own_file() {
    // A site in `b.rs` gets its index in the calls of `b.rs`, even after a
    // site in `a.rs`, with one cache or with none.
    let dir = TempDir::new("own-file");
    let a = dir.file_with("a.rs", THREE_CALLS);
    let b = dir.file_with("b.rs", "fn g() { x!(); }\n#[y]\nfn h() {}\n");
    let krate = no_cargo(&dir.0);
    let cache = Cache::new();
    for cache in [Some(&cache), None] {
        let at = |file: &Path, line, column| {
            SiteUnique::of_site(&site(file, line, column), &krate, cache)
                .unwrap()
                .place
        };
        assert_eq!(at(&a, 2, 10), Place::Index(1));
        assert_eq!(at(&b, 1, 10), Place::Index(0));
        assert_eq!(at(&b, 2, 1), Place::Index(1));
        assert_eq!(at(&b, 2, 10), position(2, 10));
    }
}

// ---------------------------------------------------------------- no place

#[test]
fn no_place_gives_none_everywhere() {
    let ws = workspace("no-place", &[""], &["a.rs"]);
    let a = ws.dir.path("a.rs");
    let krate = member(&ws.dir.0);
    let cache = Cache::new();

    assert_eq!(SiteUnique::of_site(&nowhere(), &krate, Some(&cache)), None);
    assert_eq!(SiteUnique::of_site(&nowhere(), &krate, None), None);

    // A name alone, or a file on disk alone, is a place.
    assert!(SiteUnique::of_site(&made_up("<x>", 1, 1), &krate, None).is_some());
    let file_only = Site {
        file: String::new(),
        ..site(&a, 1, 1)
    };
    assert!(key_of(&file_only, &krate, Some(&ws.packages)).is_local());
}

// ---------------------------------------------------------------- Cache

#[test]
fn cache_lists_a_package_once() {
    let ws = workspace("once", &[""], &["src/b.rs"]);
    let b = ws.dir.path("src/b.rs");
    fake_cargo(&ws.dir.0, &ws.json, &ws.dir.path("runs.txt"));
    let krate = member(&ws.dir.0);
    let cache = Cache::new();
    let key = |file: &Path, cache: Option<&Cache>| {
        file_unique_at(&id_of(&site(file, 1, 1), &krate).path, &krate, cache).key
    };
    let old_b = key(&b, Some(&cache));
    assert_eq!(old_b, local(0, 0));

    // A new file that sorts first moves `b.rs` in a new list.
    let a = ws.dir.file("src/a.rs");
    let new_a = key(&a, None);
    assert_eq!(new_a, local(0, 0));
    assert_eq!(key(&b, None), local(0, 1));
    // The cache keeps its first list: `b.rs` keeps its position, and the new
    // file is not in it, so it gets a hashed key.
    assert_eq!(key(&b, Some(&cache)), old_b);
    assert!(!key(&a, Some(&cache)).is_local());
    // The old `b.rs` and the new `a.rs` share a key: numbers made from two
    // lists can clash, which is why they hold within one build only.
    assert_eq!(old_b, new_a);
}

#[test]
fn cache_and_no_cache_agree() {
    let ws = workspace("agree", &[""], &["src/lib.rs", "src/x/y.rs"]);
    fake_cargo(&ws.dir.0, &ws.json, &ws.dir.path("runs.txt"));
    ws.dir.file_with("src/lib.rs", THREE_CALLS);
    let outside = TempDir::new("agree-outside");
    let other = outside.file_with("z.rs", THREE_CALLS);
    let krate = member(&ws.dir.0);
    let cache = Cache::new();
    let no_file = made_up("<command line>", 1, 1);
    let mut sites = Vec::new();
    for path in [ws.dir.path("src/lib.rs"), ws.dir.path("src/x/y.rs"), other] {
        sites.push(site(&path, 7, 9));
        sites.push(site(&path, 2, 16));
    }
    sites.push(no_file);
    for at in &sites {
        let cached = SiteUnique::of_site(at, &krate, Some(&cache)).unwrap();
        assert_eq!(
            Some(&cached),
            SiteUnique::of_site(at, &krate, None).as_ref()
        );
        let key = file_unique_at(&cached.path, &krate, Some(&cache)).key;
        assert_eq!(key, file_unique_at(&cached.path, &krate, None).key);
        // Asked again, from the cache's tables.
        assert_eq!(
            Some(&cached),
            SiteUnique::of_site(at, &krate, Some(&cache)).as_ref()
        );
        assert_eq!(key, file_unique_at(&cached.path, &krate, Some(&cache)).key);
    }
}

#[cfg(unix)]
#[test]
fn a_package_that_cannot_be_listed_has_no_files() {
    use std::os::unix::fs::PermissionsExt;
    let ws = workspace("unlisted", &["locked"], &["locked/src/lib.rs"]);
    fake_cargo(&ws.dir.0, &ws.json, &ws.dir.path("runs.txt"));
    let krate = member(&ws.dir.0);
    let folder = ws.dir.path("locked");
    // Its files can be reached, but the folder cannot be read.
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o300)).unwrap();
    let listable = fs::read_dir(&folder).is_ok();
    let id = id_of(&site(&ws.dir.path("locked/src/lib.rs"), 1, 1), &krate);
    let cache = Cache::new();
    let cached = file_unique_at(&id.path, &krate, Some(&cache)).key;
    let again = file_unique_at(&id.path, &krate, Some(&cache)).key;
    let uncached = file_unique_at(&id.path, &krate, None).key;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    // As root, every folder can be read; then there is nothing to check.
    if !listable {
        for key in [cached, again, uncached] {
            assert!(!key.is_local());
        }
    }
}

#[test]
fn cache_is_send_sync_and_static() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Cache>();
    static CACHE: Cache = Cache::new();
    let dir = TempDir::new("static");
    let a = dir.file("a.rs");
    let krate = no_cargo(&dir.0);
    let id = SiteUnique::of_site(&site(&a, 1, 1), &krate, Some(&CACHE)).unwrap();
    assert!(
        !file_unique_at(&id.path, &krate, Some(&CACHE))
            .key
            .is_local()
    );
    let _ = Cache::default();
}

// ---------------------------------------------------------------- hashing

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
fn fields_are_kept_apart() {
    let fields = |parts: &[&[u8]]| {
        let mut hash = Fnv::new();
        for part in parts {
            hash.field(part);
        }
        hash.0
    };
    assert_ne!(fields(&[b"ab", b"c"]), fields(&[b"a", b"bc"]));
    // Bytes that are not UTF-8, as a path on Unix can hold.
    assert_ne!(fields(&[b"a\xff", b"c"]), fields(&[b"a", b"\xffc"]));
    assert_ne!(fields(&[b""]), fields(&[]));
}

#[test]
fn crate_info_from_env() {
    // Cargo sets `CARGO` when it runs a test too.
    let info = CrateInfo::from_env();
    assert_eq!(info.current_dir, std::env::current_dir().ok());
    // A test binary's arguments name no root file.
    assert_eq!(info.workspace_root(), None);
}

// ---------------------------------------------------------------- doctests

/// `krate` in a standalone doctest taken from `source` at `line`.
fn in_doctest(krate: CrateInfo, source: &Path, line: &str) -> CrateInfo {
    CrateInfo {
        doctest: Some((source.to_path_buf(), line.into())),
        ..krate
    }
}

#[test]
fn doctest_text_never_gets_a_local_key() {
    let ws = workspace("doctest", &[""], &["src/lib.rs", "src/m.rs"]);
    let lib = ws.dir.path("src/lib.rs");
    let plain = member(&ws.dir.0);
    let doctest = in_doctest(plain.clone(), &lib, "12");
    let at = site(&lib, 5, 1);

    // Outside a doctest, `src/lib.rs` has its local key.
    assert_eq!(key_of(&at, &plain, Some(&ws.packages)), local(0, 0));
    // In a doctest taken from `src/lib.rs`, a span that names that file gets
    // a hashed key, of the doctest's file and line.
    let text = key_of(&at, &doctest, Some(&ws.packages));
    assert!(!text.is_local());
    assert_ne!(text, key_of(&at, &plain, None));
    let other_line = in_doctest(plain.clone(), &lib, "40");
    assert_ne!(text, key_of(&at, &other_line, Some(&ws.packages)));
    // The site id is the same in both doctests: its path and place.
    assert_eq!(id_of(&at, &doctest), id_of(&at, &other_line));
    // The other files keep their local keys.
    let in_module = key_of(
        &site(&ws.dir.path("src/m.rs"), 5, 1),
        &doctest,
        Some(&ws.packages),
    );
    assert_eq!(in_module, local(0, 1));
}

#[cfg(unix)]
#[test]
fn doctest_file_compared_with_links_followed() {
    let ws = workspace("doctest-links", &[""], &["src/lib.rs"]);
    let other = TempDir::new("doctest-links-alias");
    std::os::unix::fs::symlink(&ws.dir.0, other.path("alias")).unwrap();
    let doctest = in_doctest(member(&ws.dir.0), &other.path("alias/src/lib.rs"), "3");
    let at = site(&ws.dir.path("src/lib.rs"), 1, 1);
    assert!(!key_of(&at, &doctest, Some(&ws.packages)).is_local());
}

#[test]
fn doctest_file_relative_to_the_current_folder() {
    let ws = workspace("doctest-relative", &[""], &["src/lib.rs"]);
    let at = site(&ws.dir.path("src/lib.rs"), 1, 1);
    let doctest = in_doctest(member(&ws.dir.0), Path::new("src/lib.rs"), "3");
    assert!(!key_of(&at, &doctest, Some(&ws.packages)).is_local());
    // Read from another folder, it names another file.
    let elsewhere = TempDir::new("doctest-relative-elsewhere");
    let from_elsewhere = CrateInfo {
        current_dir: Some(elsewhere.0.clone()),
        ..doctest.clone()
    };
    assert!(key_of(&at, &from_elsewhere, Some(&ws.packages)).is_local());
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

// ---------------------------------------------------------------- places

/// A file with three calls: `#[a]` at (1, 1), `b!()` at (2, 10) and `c!()`
/// at (2, 16).
const THREE_CALLS: &str = "#[a]\nfn f() { b!(); c!(); }\n";

#[test]
fn a_call_site_gets_its_index() {
    let ws = workspace("index", &[""], &[]);
    let a = ws.dir.file_with("src/a.rs", THREE_CALLS);
    let krate = member(&ws.dir.0);
    assert_eq!(scan_calls(THREE_CALLS), [(1, 1), (2, 10), (2, 16)]);
    let at = |line, column| id_of(&site(&a, line, column), &krate);
    assert_eq!(at(1, 1).place, Place::Index(0));
    assert_eq!(at(2, 10).place, Place::Index(1));
    assert_eq!(at(2, 16).place, Place::Index(2));
    let key = file_unique_with(&at(2, 16).path, &krate, Some(&ws.packages)).key;
    assert_eq!(key, local(0, 0));
    // Any other place is a line and a column.
    assert_eq!(at(2, 1).place, position(2, 1));
    assert_eq!(at(2, 11).place, position(2, 11));
    // Different places never share a site id.
    let mut all = Vec::new();
    for line in 1..=3 {
        for column in 1..=30 {
            all.push(at(line, column));
        }
    }
    let count = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), count);
}

#[test]
fn a_hashed_file_is_read_too() {
    let outside = TempDir::new("hashed-read-outside");
    let z = outside.file_with("z.rs", THREE_CALLS);
    let krate = no_cargo(&outside.0);
    let id = id_of(&site(&z, 2, 10), &krate);
    assert!(!file_unique_with(&id.path, &krate, None).key.is_local());
    assert_eq!(id.place, Place::Index(1));
}

#[test]
fn no_text_gives_lines_and_columns() {
    let dir = TempDir::new("no-text");
    let krate = no_cargo(&dir.0);
    // Code that is not in a file on disk.
    assert_eq!(id_of(&made_up("<x>", 1, 1), &krate).place, position(1, 1));
    // A file that cannot be read: here, one that is not there.
    let gone = dir.path("gone.rs");
    assert_eq!(id_of(&site(&gone, 1, 1), &krate).place, position(1, 1));
    // A file that is not UTF-8, which rustc would not read either: the call
    // `a!()` at (1, 2) is not found.
    let bad = dir.file_with("bad.rs", "");
    fs::write(&bad, [0xFF, b'a', b'!', b'(', b')']).unwrap();
    assert_eq!(id_of(&site(&bad, 1, 2), &krate).place, position(1, 2));
}

#[test]
fn doctest_text_is_not_read() {
    // The text of a standalone doctest is not the text of its file, so the
    // file's calls would be at the wrong places.
    let dir = TempDir::new("doctest-text");
    let lib = dir.file_with("src/lib.rs", THREE_CALLS);
    let doctest = in_doctest(no_cargo(&dir.0), &lib, "1");
    let cache = Cache::new();
    for cache in [Some(&cache), None] {
        let id = SiteUnique::of_site(&site(&lib, 1, 1), &doctest, cache).unwrap();
        assert_eq!(id.place, position(1, 1));
        assert_eq!(id.path, FilePath::Local(lib.clone()));
    }
    // Outside the doctest, the same site is an index.
    assert_eq!(
        id_of(&site(&lib, 1, 1), &no_cargo(&dir.0)).place,
        Place::Index(0)
    );
}

#[test]
fn cache_reads_a_file_once() {
    let dir = TempDir::new("read-once");
    let a = dir.file_with("src/a.rs", THREE_CALLS);
    let krate = no_cargo(&dir.0);
    let cache = Cache::new();
    let b_call = site(&a, 2, 10);
    let old = SiteUnique::of_site(&b_call, &krate, Some(&cache)).unwrap();
    assert_eq!(old.place, Place::Index(1));
    // The text changes: an attribute on line 2 moves the rest down.
    fs::write(&a, "#[a]\n#[z]\nfn f() { b!(); c!(); }\n").unwrap();
    // The cache keeps the list it read: the same places as before.
    let cached = SiteUnique::of_site(&b_call, &krate, Some(&cache)).unwrap();
    assert_eq!(cached, old);
    // A new read finds the new calls: `b!()` is now at (3, 10).
    let z_call = site(&a, 2, 1);
    let new = id_of(&z_call, &krate);
    assert_eq!(new.place, Place::Index(1));
    assert_eq!(id_of(&site(&a, 3, 10), &krate).place, Place::Index(2));
    // So without a cache, `#[z]` gets the id `b!()` had: two reads of a
    // file that changed can give two places one id, which is why that
    // promise needs the files not to change.
    assert_eq!(new, old);
}

// ---------------------------------------------------------------- file_unique

#[test]
fn file_unique_reads_the_process() {
    // `file_unique` is `file_unique_at` with the test process's `CrateInfo`. Its
    // arguments name no root file, so it runs no cargo, and a file outside
    // any package gets a hashed key.
    let dir = TempDir::new("file-id");
    let a = dir.file_with("a.rs", THREE_CALLS);
    let id = id_of(&site(&a, 2, 16), &no_cargo(&dir.0));
    let cache = Cache::new();
    let file = file_unique(&id.path, Some(&cache));
    assert_eq!(file.path, id.path);
    assert!(!file.key.is_local());
    assert_eq!(file, file_unique_at(&id.path, &CrateInfo::from_env(), None));
    assert_eq!(file, file_unique(&id.path, None));
    assert_eq!(file, file_unique(&id.path, Some(&cache)));
}
