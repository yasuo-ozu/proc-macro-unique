#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

extern crate proc_macro;

mod packages;
mod scan;

pub use packages::{LocalPackages, build_dir_of};
pub use scan::scan_calls;

use proc_macro::Span;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

// ---------------------------------------------------------------- two steps

/// The [`SiteUnique`] of the place `span` starts at: its file's path and the
/// place in the file. Reads the span's file, or finds its calls in `cache`;
/// runs no `cargo metadata` and lists no folder. The same span gives the same
/// `SiteUnique` every time, with or without `cache`. `None` if the span has
/// no place (see the crate docs).
///
/// Panics outside a proc macro, as every method of [`Span`] does.
pub fn site_unique(span: Span, cache: Option<&Cache>) -> Option<SiteUnique> {
    let site = Site::of(span);
    if !site.has_place() {
        return None;
    }
    let current_dir = std::env::current_dir().ok();
    SiteUnique::read(
        &site,
        current_dir.as_deref(),
        doctest_from_env().as_ref(),
        cache,
    )
}

/// The [`FileUnique`] of the file at `path`, such as the
/// [`path`](SiteUnique::path) of a [`SiteUnique`]: the path and its key (see
/// [`FileKey`]), local if the build's local packages are
/// known and one of them holds the file and lists it, else hashed. For a
/// file on disk, the first call runs `cargo metadata` and lists the
/// package's files; with `cache`, that happens once per crate and package,
/// and each path is looked up once. Without a cache, every call does it all
/// again. A path gives the same key every time, with or without `cache`, as
/// long as the packages and their files do not change while the crate
/// compiles.
///
/// Reads rustc's command line, the current folder and the variables cargo
/// and rustdoc set, so call it in the proc macro that got `path`.
pub fn file_unique(path: &FilePath, cache: Option<&Cache>) -> FileUnique {
    file_unique_at(path, &CrateInfo::from_env(), cache)
}

// ---------------------------------------------------------------- sites

/// The file a [`SiteUnique`] is in, as its span names it.
///
/// Paths are compared as they are written: symbolic links are not followed,
/// and `..` is not taken out. So a file that spans reach by two paths gives
/// two `FilePath`s; one `FilePath` never names two files at one time.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FilePath {
    /// A file on disk: [`Span::local_file`], made absolute from the current
    /// folder when it is relative. Path remapping does not change it. In a
    /// standalone doctest, the file the doctest was taken from.
    Local(PathBuf),
    /// Code that is not in a file on disk: [`Span::file`], the name it is
    /// shown by, as it is.
    Display(String),
}

/// Where a span starts in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Place {
    /// The position of the span's start among the file's calls
    /// ([`scan_calls`]), from 0: the span starts where a macro call can
    /// start.
    Index(u32),
    /// The line and the column, as [`Span`] gives them: the span does not
    /// start at one of the file's calls, or the file's text was not read (it
    /// is not a file on disk, it cannot be read, or it is the text of a
    /// standalone doctest).
    Position {
        /// The line, from 1.
        line: u32,
        /// The column, from 1, in characters.
        column: u32,
    },
}

/// A place in the source: the path of its file and the place in the file.
///
/// Two `SiteUnique`s are equal, and compare and hash, as their paths and places
/// do, in that order: exactly, with no hash. A `SiteUnique` holds no file
/// number: [`file_unique`] gives one for its path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SiteUnique {
    /// The file, as the span names it.
    pub path: FilePath,
    /// Where in the file.
    pub place: Place,
}

impl SiteUnique {
    /// The `SiteUnique` of `site`, without a proc macro, for tests: what
    /// [`site_unique`] gives for a span with this site, in a crate with `krate`'s
    /// current folder and doctest. Reads the file's text, or finds its calls
    /// in `cache`. `None` if `site` has no place.
    #[cfg(test)]
    pub(crate) fn of_site(
        site: &Site,
        krate: &CrateInfo,
        cache: Option<&Cache>,
    ) -> Option<SiteUnique> {
        SiteUnique::read(
            site,
            krate.current_dir.as_deref(),
            krate.doctest.as_ref(),
            cache,
        )
    }

    /// The `SiteUnique` of `site`, or `None` if it has no place. A relative
    /// path is read from `current_dir`; `doctest` is the standalone doctest
    /// being compiled, if any (see [`CrateInfo::doctest`]).
    fn read(
        site: &Site,
        current_dir: Option<&Path>,
        doctest: Option<&(PathBuf, String)>,
        cache: Option<&Cache>,
    ) -> Option<SiteUnique> {
        if !site.has_place() {
            return None;
        }
        let position = Place::Position {
            line: site.line,
            column: site.column,
        };
        let (path, place) = match &site.local_file {
            Some(file) => {
                let file = resolve(current_dir, file);
                // The line and column of doctest text are not those of its
                // file, so its file is not read.
                let place = if doctest_of(&file, current_dir, doctest).is_some() {
                    position
                } else {
                    match cache {
                        Some(cache) => cache.place(&file, site.line, site.column),
                        None => place_in(read_calls(&file).as_deref(), site.line, site.column),
                    }
                };
                (FilePath::Local(file), place)
            }
            None => (FilePath::Display(site.file.clone()), position),
        };
        Some(SiteUnique { path, place })
    }
}

/// The place `(line, column)` in a file whose calls are `calls`, or `None`
/// if its text was not read.
fn place_in(calls: Option<&[(u32, u32)]>, line: u32, column: u32) -> Place {
    match calls.and_then(|calls| calls.binary_search(&(line, column)).ok()) {
        Some(index) => Place::Index(
            u32::try_from(index).expect("proc-macro-unique: a file has more than 2^32 calls"),
        ),
        None => Place::Position { line, column },
    }
}

/// The doctest being compiled, `(file, line)`, if the absolute path `file`
/// is its file: the doctest's file, read from `current_dir` if relative, is
/// `file`, as it is or with symbolic links followed.
fn doctest_of<'a>(
    file: &Path,
    current_dir: Option<&Path>,
    doctest: Option<&'a (PathBuf, String)>,
) -> Option<&'a (PathBuf, String)> {
    doctest.filter(|(source, _)| same_file_path(file, &resolve(current_dir, source)))
}

// ---------------------------------------------------------------- file keys

/// Which file, in a short form.
///
/// A `.rs` file of one of the build's local packages (the workspace's members
/// and its path dependencies) gets a local key: the package's number, in the
/// order `cargo metadata` lists the packages, and the file's position among
/// the package's `.rs` files. Every other file gets a hashed key. So does
/// every file when the local packages are not known: when `cargo metadata`
/// fails, or describes another build, as for crates from a registry or git,
/// path dependencies outside the workspace folder, doctests, and builds
/// without cargo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileKey {
    /// A `.rs` file of one of the build's local packages, with the local
    /// packages known ([`LocalPackages`]).
    Local {
        /// The package's number among the build's local packages.
        package: u32,
        /// The file's position in the package's [`FileList`].
        file: u32,
    },
    /// Any other file (no file on disk, a file in no local package or not
    /// listed in its package, a file of a crate whose local packages are not
    /// known, or the text of a standalone doctest): a 64-bit hash.
    ///
    /// For a file on disk, of its path made absolute and written relative to
    /// the first of these folders it is in: the cargo home's `registry/src`
    /// and `git/checkouts`, and the workspace root, if cargo compiles the
    /// crate there ([`CrateInfo::workspace_root`]). A path in none of them is
    /// hashed whole. For other code, of the name the span gives; for doctest
    /// text, of the doctest's file and line.
    Hashed(u64),
}

impl FileKey {
    /// Whether the key is [`FileKey::Local`].
    pub fn is_local(&self) -> bool {
        matches!(self, FileKey::Local { .. })
    }
}

/// A file and its number within the build, from [`file_unique`].
///
/// Two `FileUnique`s are equal, and compare and hash, as their paths and keys
/// do, in that order. In one crate, one path gives one key (see
/// [`file_unique`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileUnique {
    /// The file, as the span names it.
    pub path: FilePath,
    /// Its number within the build: `Local { package, file }` or
    /// `Hashed(u64)`.
    pub key: FileKey,
}

/// [`file_unique`] in a crate with `krate`, so tests can call it without a proc
/// macro.
pub(crate) fn file_unique_at(
    path: &FilePath,
    krate: &CrateInfo,
    cache: Option<&Cache>,
) -> FileUnique {
    let key = match cache {
        Some(cache) => key_of(path, krate, |file| cache.local_key(krate, file)),
        None => key_of(path, krate, |file| {
            listed_key(&LocalPackages::load(krate)?, file)
        }),
    };
    FileUnique {
        path: path.clone(),
        key,
    }
}

/// [`file_unique`] without a proc macro and without `cargo metadata`, for tests:
/// in a crate with `krate`, a local key if `packages` has a package that
/// holds the file and lists it, else a hashed one. It lists the package's
/// files, as [`file_unique`] does without a cache.
#[cfg(test)]
pub(crate) fn file_unique_with(
    path: &FilePath,
    krate: &CrateInfo,
    packages: Option<&LocalPackages>,
) -> FileUnique {
    FileUnique {
        path: path.clone(),
        key: key_of(path, krate, |file| listed_key(packages?, file)),
    }
}

/// The key of the file at `path`, in a crate with `krate`. `look_up` gives
/// the local key of a file on disk, by its absolute path, if it has one.
fn key_of(
    path: &FilePath,
    krate: &CrateInfo,
    look_up: impl FnOnce(&Path) -> Option<FileKey>,
) -> FileKey {
    match path {
        FilePath::Display(name) => FileKey::Hashed(hash_display_path(name)),
        FilePath::Local(file) => {
            match doctest_of(file, krate.current_dir.as_deref(), krate.doctest.as_ref()) {
                // Doctest text never gets its file's local key.
                Some((source, line)) => FileKey::Hashed(hash_doctest_text(source, line, krate)),
                None => {
                    look_up(file).unwrap_or_else(|| FileKey::Hashed(hash_local_path(file, krate)))
                }
            }
        }
    }
}

/// The local key of the file at the absolute path `file`, if one of
/// `packages` holds it and the file list of that package's folder holds it.
/// Lists the folder.
fn listed_key(packages: &LocalPackages, file: &Path) -> Option<FileKey> {
    local_key(packages, file, |folder| {
        FileList::scan(folder, Some(packages.build_dir()))
            .ok()?
            .position(file)
    })
}

/// The local key of the file at the absolute path `file`, if one of
/// `packages` holds it and `position` finds it in the file list of that
/// package's folder.
fn local_key(
    packages: &LocalPackages,
    file: &Path,
    position: impl FnOnce(&Path) -> Option<u32>,
) -> Option<FileKey> {
    let (package, folder) = packages.package_of(file)?;
    Some(FileKey::Local {
        package,
        file: position(folder)?,
    })
}

/// Whether the absolute paths `a` and `b` name one file: they are equal as
/// they are, or with symbolic links followed.
pub(crate) fn same_file_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The hash of a file on disk, for a [`FileKey::Hashed`]: of its path, made
/// absolute, written relative to a known folder ([`path_fields`]).
fn hash_local_path(path: &Path, krate: &CrateInfo) -> u64 {
    let mut hash = Fnv::new();
    path_fields(&mut hash, path, krate);
    hash.0
}

/// The hash of code that is not in a file on disk, for a
/// [`FileKey::Hashed`]: of its display path.
fn hash_display_path(file: &str) -> u64 {
    let mut hash = Fnv::new();
    hash.field(b"display");
    hash.field(file.as_bytes());
    hash.0
}

/// The hash of doctest text, for a [`FileKey::Hashed`]: of the doctest's
/// file and line.
fn hash_doctest_text(source: &Path, line: &str, krate: &CrateInfo) -> u64 {
    let mut hash = Fnv::new();
    hash.field(b"doctest");
    path_fields(&mut hash, &krate.resolve(source), krate);
    hash.field(line.as_bytes());
    hash.0
}

/// Writes the absolute `path` into `hash` as two fields: a tag that names a
/// known folder, and the path relative to it, with `/` between its parts.
/// The folders, tried in order:
///
/// - `registry`: the cargo home's `registry/src/`, so the rest starts with
///   `<index>/<crate>-<version>/`;
/// - `git`: the cargo home's `git/checkouts/`, so the rest starts with
///   `<repo>/<rev>/`;
/// - `workspace`: the workspace root, when cargo compiles the crate there
///   ([`CrateInfo::workspace_root`]).
///
/// A path under none of them is written whole, with the tag `absolute`. No
/// tag here is `display` or `doctest`, the first fields of the other hashed
/// keys.
///
/// Every crate of one build sees the same cargo home, and every crate that
/// has a workspace root has the build's, so within one build two files never
/// give the same fields.
fn path_fields(hash: &mut Fnv, path: &Path, krate: &CrateInfo) {
    let home = krate.cargo_home.as_deref();
    let registry = home.map(|home| home.join("registry").join("src"));
    let git = home.map(|home| home.join("git").join("checkouts"));
    let folders = [
        ("registry", registry.as_deref()),
        ("git", git.as_deref()),
        ("workspace", krate.workspace_root()),
    ];
    for (tag, folder) in folders {
        if let Some(folder) = folder
            && let Ok(rest) = path.strip_prefix(folder)
            && rest.components().next().is_some()
        {
            let mut bytes = Vec::new();
            for (i, part) in rest.components().enumerate() {
                if i > 0 {
                    bytes.push(b'/');
                }
                bytes.extend_from_slice(part.as_os_str().as_encoded_bytes());
            }
            hash.field(tag.as_bytes());
            hash.field(&bytes);
            return;
        }
    }
    hash.field(b"absolute");
    hash.field(path.as_os_str().as_encoded_bytes());
}

/// FNV-1a with 64 bits: small, and the same on every machine and every run.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    /// `bytes`, after their length in 8 bytes; so the fields ("ab", "c") and
    /// ("a", "bc") give different hashes, whatever bytes they hold.
    fn field(&mut self, bytes: &[u8]) {
        self.bytes(&(bytes.len() as u64).to_le_bytes());
        self.bytes(bytes);
    }
}

// ---------------------------------------------------------------- the cache

/// What the library caches between calls: the calls of each file read
/// ([`scan_calls`]), which [`site_unique`] uses; and, filled only by
/// [`file_unique`], the build's local packages, the file list of each package,
/// and the key found for each file path looked up. The caller keeps it where
/// it lasts across macro calls, such as a `proc_state::Global<Cache>` or a
/// `static`.
///
/// No number depends on the cache: it only saves work. A file is read,
/// `cargo metadata` runs, and a package's files are listed, at most once per
/// cache, so the numbers stay the same within one cache, and two places in
/// one file never share an index. A file that cannot be read counts as one
/// with no list of calls, and a package folder that cannot be listed as one
/// with no files.
#[derive(Debug, Default)]
pub struct Cache {
    /// For each file read, by its path made absolute: its calls, or `None`
    /// if it could not be read.
    // A plain list of `(line, column)`, as `scan_calls` gives it, not a type.
    #[allow(clippy::type_complexity)]
    calls: Mutex<BTreeMap<PathBuf, Option<Vec<(u32, u32)>>>>,
    /// For each build, by what [`LocalPackages::load`] reads: its local
    /// packages, their file lists, and the paths looked up.
    builds: Mutex<BTreeMap<BuildQuery, Build>>,
}

/// What [`LocalPackages::load`] reads of a [`CrateInfo`]: `CARGO`, the
/// workspace root and rustc's `--out-dir`.
type BuildQuery = (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>);

/// A build, in a [`Cache`].
#[derive(Debug)]
struct Build {
    /// Loaded once, when the build is first asked for; `None` if they are not
    /// known.
    packages: Option<LocalPackages>,
    /// The file list of each package folder, made when first asked for.
    lists: BTreeMap<PathBuf, FileList>,
    /// Each path looked up, made absolute, and its local key, or `None`; so
    /// a path is followed through its symbolic links only once.
    found: BTreeMap<PathBuf, Option<FileKey>>,
}

impl Cache {
    /// An empty cache. `const`, so it can be a `static`.
    pub const fn new() -> Cache {
        Cache {
            calls: Mutex::new(BTreeMap::new()),
            builds: Mutex::new(BTreeMap::new()),
        }
    }

    /// The place `(line, column)` in the file at the absolute path `file`,
    /// whose calls are read the first time it is asked for.
    fn place(&self, file: &Path, line: u32, column: u32) -> Place {
        // The lock is held while reading, so two threads never both read one
        // file, which could give two lists.
        let mut calls = lock(&self.calls);
        if !calls.contains_key(file) {
            calls.insert(file.to_path_buf(), read_calls(file));
        }
        place_in(calls[file].as_deref(), line, column)
    }

    /// The local key of the file at the absolute path `file`, in the build
    /// that compiles `krate`, if it has one. Loads the build's local packages
    /// and lists a package's files only the first time they are asked for.
    fn local_key(&self, krate: &CrateInfo, file: &Path) -> Option<FileKey> {
        // The lock is held while loading and listing, so two threads never
        // both run `cargo metadata` or list one folder.
        let mut builds = lock(&self.builds);
        let query = (
            krate.cargo.clone(),
            krate.workspace_root().map(Path::to_path_buf),
            krate.rustc_out_dir.as_deref().map(|dir| krate.resolve(dir)),
        );
        let build = builds.entry(query).or_insert_with(|| Build {
            packages: LocalPackages::load(krate),
            lists: BTreeMap::new(),
            found: BTreeMap::new(),
        });
        if let Some(&key) = build.found.get(file) {
            return key;
        }
        let key = build.packages.as_ref().and_then(|packages| {
            local_key(packages, file, |folder| {
                build
                    .lists
                    .entry(folder.to_path_buf())
                    .or_insert_with(|| {
                        FileList::scan(folder, Some(packages.build_dir())).unwrap_or_else(|_| {
                            FileList::from_paths(folder.to_path_buf(), Vec::new())
                        })
                    })
                    .position(file)
            })
        });
        build.found.insert(file.to_path_buf(), key);
        key
    }
}

/// The calls of the file at `file`, or `None` if it cannot be read as text.
fn read_calls(file: &Path) -> Option<Vec<(u32, u32)>> {
    let text = fs::read_to_string(file).ok()?;
    Some(scan_calls(&text))
}

/// Locks `mutex`. A poisoned lock is used as it is: no code here panics
/// halfway through a change, so the data is whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------- pieces

/// What a [`Span`] says about where it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// [`Span::local_file`]: the file on disk; `None` for code that is not in
    /// a file on disk, such as code read from standard input. Path remapping
    /// does not change it. A relative path is relative to rustc's current
    /// folder, which under cargo is the workspace root, not the crate folder.
    /// In a standalone doctest, rustc reads the code from standard input but
    /// this names the file the doctest was taken from, while the line and
    /// column count from the start of the doctest's text.
    pub local_file: Option<PathBuf>,
    /// [`Span::file`]: the path for display, which may be remapped. Empty
    /// together with a `None` `local_file` means the span has no place.
    pub file: String,
    /// [`Span::line`], from 1.
    pub line: u32,
    /// [`Span::column`], from 1, in characters.
    pub column: u32,
}

impl Site {
    /// Reads the site off `span`. Panics outside a proc macro, and if the
    /// line or column does not fit in 32 bits.
    pub fn of(span: Span) -> Site {
        Site {
            local_file: span.local_file(),
            file: span.file(),
            line: to_u32(span.line(), "line"),
            column: to_u32(span.column(), "column"),
        }
    }

    /// Whether the span names a file, on disk or for display. rust-analyzer's
    /// default proc-macro protocol names none, and gives line 1, column 1,
    /// for every span.
    fn has_place(&self) -> bool {
        self.local_file.is_some() || !self.file.is_empty()
    }
}

/// `value` as a `u32`; panics, naming `what`, if it does not fit. A panic in
/// a proc macro is a compile error, which is better than a wrong number.
fn to_u32(value: usize, what: &str) -> u32 {
    u32::try_from(value)
        .unwrap_or_else(|_| panic!("proc-macro-unique: {what} {value} does not fit in 32 bits"))
}

/// What the compiling process says about the crate and its build: the
/// variables cargo and rustdoc set, rustc's command line, and the current
/// folder. [`site_unique`] reads only the current folder and the doctest;
/// [`file_unique`] reads all of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateInfo {
    /// `CARGO`: the cargo that runs the build, which sets it for rustc.
    pub cargo: Option<PathBuf>,
    /// rustc's `--out-dir`, from its command line.
    pub rustc_out_dir: Option<PathBuf>,
    /// The crate's root file, as rustc's command line names it: its one
    /// argument that is not an option or an option's value and ends in
    /// `.rs`. `None` if there is not exactly one, as when rustc reads the
    /// crate from standard input.
    pub root_file: Option<PathBuf>,
    /// The cargo home, which holds the source of dependencies from a registry
    /// or from git: `CARGO_HOME`, else `.cargo` in the home folder (`HOME`,
    /// or `USERPROFILE` on Windows).
    pub cargo_home: Option<PathBuf>,
    /// The current folder, which a relative path is read from. Under cargo it
    /// is the workspace root for a package under it, else the package's
    /// folder.
    pub current_dir: Option<PathBuf>,
    /// For a standalone doctest: the file it was taken from and its line, from
    /// `UNSTABLE_RUSTDOC_TEST_PATH` and `UNSTABLE_RUSTDOC_TEST_LINE`. These
    /// are rustdoc's own names, not a stable interface, so this is a best
    /// guess. A file on disk that is this file is not read, so its places
    /// are lines and columns, and it gets a hashed key of the doctest's file
    /// and line, never a local one: the line and column of doctest text
    /// count from the start of the doctest.
    pub doctest: Option<(PathBuf, String)>,
}

impl CrateInfo {
    /// Reads the variables, rustc's command line and the current folder; a
    /// missing or empty variable is `None`.
    pub fn from_env() -> CrateInfo {
        let home = env_path("HOME").or_else(|| env_path("USERPROFILE"));
        let (rustc_out_dir, root_file) = read_rustc_args(std::env::args_os().skip(1));
        CrateInfo {
            cargo: env_path("CARGO"),
            rustc_out_dir,
            root_file,
            cargo_home: env_path("CARGO_HOME").or_else(|| home.map(|home| home.join(".cargo"))),
            current_dir: std::env::current_dir().ok(),
            doctest: doctest_from_env(),
        }
    }

    /// The workspace root of the build, if cargo compiles the crate there:
    /// the current folder, when `CARGO` is set and the crate's root file is a
    /// relative path. Cargo gives rustc a relative path only for a package
    /// under the workspace root, and then runs rustc in the workspace root;
    /// a package from a registry or git, or a path dependency outside the
    /// workspace folder, it compiles in the package's folder, from an
    /// absolute path.
    pub fn workspace_root(&self) -> Option<&Path> {
        match (&self.cargo, &self.root_file, &self.current_dir) {
            (Some(_), Some(root_file), Some(dir)) if root_file.is_relative() => Some(dir),
            _ => None,
        }
    }

    /// `path`, read from [`current_dir`](Self::current_dir) if it is
    /// relative.
    fn resolve(&self, path: &Path) -> PathBuf {
        resolve(self.current_dir.as_deref(), path)
    }
}

/// `path`, read from `dir` if it is relative and `dir` is known.
fn resolve(dir: Option<&Path>, path: &Path) -> PathBuf {
    match dir {
        Some(dir) if path.is_relative() => dir.join(path),
        _ => path.to_path_buf(),
    }
}

/// The variable `name` as a path; `None` if it is missing or empty.
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// [`CrateInfo::doctest`], from the variables.
fn doctest_from_env() -> Option<(PathBuf, String)> {
    env_path("UNSTABLE_RUSTDOC_TEST_PATH").map(|source| {
        let line = std::env::var("UNSTABLE_RUSTDOC_TEST_LINE")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_default();
        (source, line)
    })
}

/// rustc's options that take their value as the next argument when they are
/// written alone, as `--out-dir DIR`.
const TAKES_VALUE: &[&str] = &[
    "-A",
    "-C",
    "-D",
    "-F",
    "-L",
    "-W",
    "-Z",
    "-l",
    "-o",
    "--allow",
    "--cap-lints",
    "--cfg",
    "--check-cfg",
    "--codegen",
    "--color",
    "--crate-name",
    "--crate-type",
    "--deny",
    "--diagnostic-width",
    "--edition",
    "--emit",
    "--env-set",
    "--error-format",
    "--explain",
    "--extern",
    "--forbid",
    "--force-warn",
    "--json",
    "--out-dir",
    "--print",
    "--remap-path-prefix",
    "--remap-path-scope",
    "--sysroot",
    "--target",
    "--warn",
];

/// rustc's `--out-dir` and the crate's root file (see
/// [`CrateInfo::root_file`]), from rustc's arguments without the program's
/// name. Under a wrapper such as clippy-driver, the first argument is
/// rustc's path, which does not end in `.rs`.
pub(crate) fn read_rustc_args(
    args: impl IntoIterator<Item = OsString>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut out_dir = None;
    let mut root_files = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.to_str();
        if text == Some("--out-dir") {
            out_dir = args.next().map(PathBuf::from);
        } else if let Some(dir) = text.and_then(|text| text.strip_prefix("--out-dir=")) {
            out_dir = Some(PathBuf::from(dir));
        } else if text.is_some_and(|text| TAKES_VALUE.contains(&text)) {
            args.next();
        } else if !arg.as_encoded_bytes().starts_with(b"-")
            && Path::new(&arg).extension() == Some(OsStr::new("rs"))
        {
            root_files.push(PathBuf::from(arg));
        }
    }
    let root_file = match root_files.len() {
        1 => root_files.pop(),
        _ => None,
    };
    (out_dir, root_file)
}

/// The `.rs` files of a package: every `.rs` file under the package's folder,
/// as paths relative to it with `/` between parts, sorted by bytes.
/// [`scan`](Self::scan) says which folders it skips. A file's position in
/// this list is the `file` of its [`FileKey::Local`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileList {
    root: PathBuf,
    /// Relative to `root`, `/` between parts, sorted by bytes.
    paths: Vec<String>,
    /// Each listed file with its symbolic links followed, and its position;
    /// sorted by path, with the lowest position when two files are one. A
    /// file whose links cannot be followed is left out.
    real: Vec<(PathBuf, u32)>,
}

impl FileList {
    /// Lists the `.rs` files under `root`. It skips build folders (`target`
    /// right below `root`, any folder that holds a `CACHEDIR.TAG` file, and
    /// the folder right below `root` that holds `build_dir`), folders whose
    /// name starts with `.`, and folders with a `Cargo.toml` of their own.
    ///
    /// Fails only if `root` itself cannot be read. Below it, a folder that
    /// cannot be read, a name that is not UTF-8, and a symbolic link to a
    /// folder are skipped; a file there is not listed, so it gets a hashed
    /// key (unless a link leads to a listed file).
    pub fn scan(root: &Path, build_dir: Option<&Path>) -> io::Result<FileList> {
        // The name of the folder right below `root` that holds `build_dir`.
        let build = build_dir
            .and_then(|dir| dir.strip_prefix(root).ok())
            .and_then(|inside| inside.components().next())
            .map(|first| first.as_os_str().to_os_string());
        let mut paths = Vec::new();
        walk(root, "", build.as_deref(), &mut paths)?;
        Ok(FileList::from_paths(root.to_path_buf(), paths))
    }

    /// A list of the given relative paths, for tests; it sorts them and drops
    /// repeated ones.
    pub fn from_paths(root: PathBuf, mut paths: Vec<String>) -> FileList {
        paths.sort();
        paths.dedup();
        let mut real: Vec<(PathBuf, u32)> = paths
            .iter()
            .enumerate()
            .filter_map(|(index, path)| {
                let position = u32::try_from(index)
                    .expect("proc-macro-unique: the number of files does not fit in 32 bits");
                Some((fs::canonicalize(root.join(path)).ok()?, position))
            })
            .collect();
        // By path, then position; then keep the first of each path.
        real.sort();
        real.dedup_by(|later, earlier| later.0 == earlier.0);
        FileList { root, paths, real }
    }

    /// The position of `file` in the list, if it is one of the files, with
    /// symbolic links followed on both sides. `None` also if the links of
    /// `file` cannot be followed (it does not exist, say). A relative `file`
    /// is read from the process's current folder.
    pub fn position(&self, file: &Path) -> Option<u32> {
        let file = fs::canonicalize(file).ok()?;
        let index = self
            .real
            .binary_search_by(|(path, _)| path.cmp(&file))
            .ok()?;
        Some(self.real[index].1)
    }
}

/// Adds the `.rs` files under `dir` to `paths`, as `prefix/name`; `prefix`
/// is empty for the root. `build` is the name of the folder right below the
/// root that holds the build folder. Fails only if `dir` itself cannot be
/// read.
fn walk(
    dir: &Path,
    prefix: &str,
    build: Option<&OsStr>,
    paths: &mut Vec<String>,
) -> io::Result<()> {
    let at_root = prefix.is_empty();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let file_name = entry.file_name();
        let is_build = at_root && (file_name == "target" || Some(file_name.as_os_str()) == build);
        let Ok(name) = file_name.into_string() else {
            continue;
        };
        let path = entry.path();
        let relative = if at_root {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        // `file_type` does not follow links, so a link to a folder is not
        // entered, and a loop of links cannot make the walk endless.
        if kind.is_dir() {
            let skip = is_build
                || name.starts_with('.')
                || path.join("CACHEDIR.TAG").is_file()
                || path.join("Cargo.toml").is_file();
            if !skip {
                // A folder that cannot be read is skipped.
                let _ = walk(&path, &relative, build, paths);
            }
        } else if name.ends_with(".rs") && (kind.is_file() || (kind.is_symlink() && path.is_file()))
        {
            paths.push(relative);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- doctests

/// Doctests that check the keys of places in doctests. `probe` is the
/// proc-macro crate in `tests/probe`, a dev-dependency.
///
/// A standalone doctest: rustc reads it from standard input, but its spans
/// name this file, with lines counted from the start of the doctest. Its
/// places must not get this file's local key.
///
/// `probe::site!` packs the file key and the place as the probe's `pack`
/// does: the top bit is 1 for a hashed file key, the next one is 1 for a
/// line and column.
///
/// ```rust,standalone_crate
/// assert!(!probe::local!());
/// // File tag 1: a hashed file key. Place tag 1: a line and column, since
/// // the doctest's file is not read.
/// assert_eq!(probe::site!() >> 126, 0b11);
/// ```
///
/// A merged doctest: rustdoc writes it to a file of its own, which is in no
/// local package. That file is read, so its places are indices.
///
/// ```
/// assert!(!probe::local!());
/// // File tag 1, place tag 0: an index.
/// assert_eq!(probe::site!() >> 126, 0b10);
/// ```
#[cfg(doctest)]
pub struct Doctests;

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests;
