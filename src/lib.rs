//! Numbers for source positions, for proc macros.
//!
//! Given a [`Span`], this crate gives a number for the place in the source
//! where the span starts. [`file_id`] finds which file the span is in and
//! gives a [`FileId`]; that is the step that reads the disk. [`FileId::site`]
//! then gives the [`SiteId`] of a span in that file from its line and
//! column, with no disk read. [`site_id`] does both. When a macro's input
//! can mix files, [`FileId::site_or_lookup`] finds the file again for a span
//! that is not in this one.
//!
//! # The numbers
//!
//! A [`SiteId`] has these parts:
//!
//! - the file key: for one of the crate's `.rs` files, its position in the
//!   sorted list of them ([`FileKey::Exact`], see [`FileList`]); for any other
//!   file, a 64-bit hash of its path ([`FileKey::Hashed`]);
//! - the line and the column;
//! - the crate part: a 64-bit hash of the crate's names and version, whether
//!   it is an integration test or a bench, the doctest it is (if it is one),
//!   and its file list.
//!
//! # What is promised
//!
//! Within one compilation of one crate:
//!
//! - the same span gives the same number every time, with a cache or without
//!   one, as long as the crate's files do not change while it compiles;
//! - spans that start at different places get different numbers: always, if
//!   both are in the crate's files or in one file; otherwise unless two
//!   64-bit hashes of file paths clash.
//!
//! Between two crates, numbers differ unless their 64-bit crate parts clash.
//! Two crates that saw different file lists get different crate parts, even
//! with the same name: cargo does not build a crate again when a file is
//! added, so two crates that meet may have been built from different lists.
//!
//! `None` means the crate cannot give a number it can stand behind. Today
//! that is a span with no place: no file on disk and an empty file name,
//! which rust-analyzer's default proc-macro protocol gives for every span.
//! The macro decides what to do then: for example, fall back to a scheme of
//! its own and accept clashes in the editor, or emit `compile_error!`. rustc
//! gives every span a place.
//!
//! # What is not promised
//!
//! - The same number in two compilations: adding a file moves the positions
//!   of others.
//! - Different numbers for calls that share one place. These do:
//!   - every expansion of one `macro_rules!` body, whose tokens point into
//!     the body;
//!   - calls written by another proc macro with `Span::call_site()`, `quote!`
//!     or parsed text, which get that macro's call site;
//!   - a file included twice, by `#[path]` or `include!`.
//!
//!   A macro that needs a number for each call should take the span of a
//!   token from its input, which carries the real place of the call, or have
//!   the numbers passed down to it. Note that when a `macro_rules!` body uses
//!   one `$t:tt` more than once, rustc keeps the token's own place only for
//!   the first copy; each later copy gets the place of `$t` in the body.
//! - Exact places in a standalone doctest. rustc reads it from standard
//!   input, but its spans name the file it was taken from, with lines counted
//!   from the start of the doctest. So its text gets a hashed key of the
//!   doctest's file and line, and the doctest gets a crate part of its own.
//!   This uses rustdoc's internal variables `UNSTABLE_RUSTDOC_TEST_PATH` and
//!   `UNSTABLE_RUSTDOC_TEST_LINE`, so it is a best guess. A token that really
//!   comes from the doctest's file, through that crate's `macro_rules!` say,
//!   cannot be told apart from doctest text, so it can share a number with
//!   doctest text at the same line and column. A merged doctest (edition
//!   2024) is compiled from a temporary file: its numbers are safe, but
//!   change on every run.
//! - The same number on every machine for a file outside these folders: the
//!   crate folder, `OUT_DIR`, the cargo home's `registry/src` and
//!   `git/checkouts`, and the current folder (the workspace root). Its hash
//!   holds its absolute path.
//! - Numbers that are hard to guess. This is not for security.
//!
//! # Packing
//!
//! [`SiteId::to_u128`] puts the parts in one number, most significant first:
//!
//! | bits | part |
//! |---:|---|
//! | 2 | tag: 0 for an exact file key, 1 for a hashed one |
//! | 30 | file: the position, or the low 30 bits of the hash |
//! | 24 | line |
//! | 20 | column |
//! | 52 | the low 52 bits of the crate part |
//!
//! It drops bits of the hashes: packed numbers of two crates are equal with a
//! chance of about 2^-52, and those of two hashed files at the same line and
//! column about 2^-30. It never cuts an exact part: it panics on a line of
//! 2^24 or more, a column of 2^20 or more, or a file position of 2^30 or
//! more, and a panic in a proc macro is a compile error. [`SiteId::to_digits`]
//! writes the number in a base from 2 to 256.
//!
//! # The cache
//!
//! No number depends on the cache: it only saves listing the crate's files on
//! every call. The crate keeps no global state, so the caller keeps a
//! [`Cache`] where it lasts across macro calls, such as a
//! [proc-state](https://github.com/yasuo-ozu/proc-state) `Global`:
//!
//! ```ignore
//! use proc_macro::{Span, TokenStream};
//! use proc_macro_unique::{Cache, file_id};
//!
//! const CACHE: proc_state::Global<Cache> = proc_state::new!();
//!
//! #[proc_macro_attribute]
//! pub fn keyed(_: TokenStream, item: TokenStream) -> TokenStream {
//!     let cache = CACHE.or_insert_with(Cache::new);
//!     let Some(file) = file_id(Span::call_site(), Some(cache)) else {
//!         // No place, as under rust-analyzer: no number to stand behind.
//!         return item;
//!     };
//!     let id = file.site(Span::call_site()).unwrap();
//!     // ... file.site(other_span) for more places in the same file
//!     item
//! }
//! ```
//!
//! A plain `static CACHE: Cache = Cache::new();` works too. `None` means no
//! cache: the same numbers, only slower.
//!
//! Needs Rust 1.88, for `Span::local_file`, `line` and `column`.

#![forbid(unsafe_code)]

extern crate proc_macro;

use proc_macro::Span;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// For an `expect` that cannot fail: a [`FileId`] made from a site holds
/// that site's file.
const SAME_FILE: &str = "a site is in the file found from it";

// ---------------------------------------------------------------- with a Span

/// The file `span` starts in. This is the step that lists the crate's files
/// and looks the path up, or finds both in `cache`. `None` if the span has no
/// place (see the crate docs).
///
/// Panics outside a proc macro, as every method of [`Span`] does.
pub fn file_id(span: Span, cache: Option<&Cache>) -> Option<FileId> {
    file_id_at(&Site::of(span), &CrateInfo::from_env(), cache)
}

/// The number of the place `span` starts at: [`file_id`], then
/// [`FileId::site`]. The same span gives the same number every time, with or
/// without `cache`. `None` if the span has no place.
pub fn site_id(span: Span, cache: Option<&Cache>) -> Option<SiteId> {
    let site = Site::of(span);
    let file = file_id_at(&site, &CrateInfo::from_env(), cache)?;
    Some(file.site_at(&site).expect(SAME_FILE))
}

/// [`file_id`] for a [`Site`] and a [`CrateInfo`], so tests can call it
/// without a proc macro.
pub(crate) fn file_id_at(site: &Site, krate: &CrateInfo, cache: Option<&Cache>) -> Option<FileId> {
    let out_dir = krate.out_dir.as_deref();
    match (&krate.manifest_dir, cache) {
        (Some(root), Some(cache)) => {
            FileId::new(site, krate, |file| cache.look_up(root, out_dir, file))
        }
        (Some(root), None) => FileId::new(site, krate, |file| {
            look_up(FileList::scan(root, out_dir).ok().as_ref(), file)
        }),
        (None, _) => FileId::of_site(site, krate, None),
    }
}

// ---------------------------------------------------------------- files

/// A file of the source: its key and its crate, and the path it was found by,
/// so [`site`](Self::site) can check that a span is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileId {
    key: FileKey,
    krate: u64,
    path: FilePath,
}

/// The path a [`FileId`] was found by, as the span gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FilePath {
    /// [`Span::local_file`], when there was one.
    Local(PathBuf),
    /// [`Span::file`], when there was no file on disk.
    Display(String),
}

/// Which file, within its crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileKey {
    /// One of the crate's files: its position in [`FileList`].
    Exact(u32),
    /// Any other file (no file on disk, a file that is not the crate's, or
    /// the text of a standalone doctest): a 64-bit hash. For a file on disk,
    /// of its path written relative to the first of these folders it is in:
    /// `OUT_DIR`, the crate folder, the cargo home's `registry/src/<index>`
    /// or `git/checkouts`, and the current folder; a path in none of them is
    /// hashed whole. For other code, of the name the span gives; for doctest
    /// text, of the doctest's file and line.
    Hashed(u64),
}

impl FileId {
    /// The file key.
    pub fn key(&self) -> FileKey {
        self.key
    }

    /// The crate part: [`CrateInfo::hash`] of the crate, with the file list
    /// the key was looked up in.
    pub fn krate(&self) -> u64 {
        self.krate
    }

    /// Whether the key is [`FileKey::Exact`].
    pub fn is_exact(&self) -> bool {
        matches!(self.key, FileKey::Exact(_))
    }

    /// The number of the place `span` starts at, if `span` is in this file.
    /// Reads only the span: no disk, no cache.
    ///
    /// `None` if `span` is in another file (then ask [`file_id`] for that
    /// one, or use [`site_or_lookup`](Self::site_or_lookup)), or if it has
    /// no place (see the crate docs). A span is in this file when its
    /// [`Span::local_file`] (or, when that is `None`, its [`Span::file`]) is
    /// the path this `FileId` was made from; a span with no place never is.
    pub fn site(&self, span: Span) -> Option<SiteId> {
        self.site_at(&Site::of(span))
    }

    /// The number of the place `span` starts at, in whatever file it is. If
    /// `span` is in this file, this is [`site`](Self::site); if not, it calls
    /// [`file_id`] for `span` (which reads the disk, or `cache`) and gives the
    /// number in that file. `None` only if the span has no place.
    ///
    /// For macros whose input can mix files: a `macro_rules!` written in
    /// another file can pass in tokens from there.
    pub fn site_or_lookup(&self, span: Span, cache: Option<&Cache>) -> Option<SiteId> {
        self.site_or_lookup_at(&Site::of(span), &CrateInfo::from_env(), cache)
    }

    /// The file of `site`, without a proc macro: an exact key if `files`
    /// lists it, else a hashed one. The crate part is [`CrateInfo::hash`]
    /// with `files`. `None` if `site` has no place.
    pub fn of_site(site: &Site, krate: &CrateInfo, files: Option<&FileList>) -> Option<FileId> {
        FileId::new(site, krate, |file| look_up(files, file))
    }

    /// The number of `site`, if `site` is in this file. A site with no place
    /// is in no file.
    pub fn site_at(&self, site: &Site) -> Option<SiteId> {
        let same_file = match &self.path {
            FilePath::Local(path) => site.local_file.as_ref() == Some(path),
            FilePath::Display(name) => site.local_file.is_none() && site.file == *name,
        };
        same_file.then_some(SiteId {
            file: self.key,
            line: site.line,
            column: site.column,
            krate: self.krate,
        })
    }

    /// The file of `site`, or `None` if it has no place. `look_up` gives the
    /// position of a path in the crate's file list (if a path is given and
    /// listed) and the hash of that list.
    fn new(
        site: &Site,
        krate: &CrateInfo,
        look_up: impl FnOnce(Option<&Path>) -> (Option<u32>, u64),
    ) -> Option<FileId> {
        if !site.has_place() {
            return None;
        }
        let local = site.local_file.as_deref().map(|file| krate.resolve(file));
        // The line and column of doctest text are not those of its file, so
        // it never gets the file's exact key.
        let doctest = match (&krate.doctest, &local) {
            (Some(doctest), Some(local)) if same_file_path(local, &krate.resolve(&doctest.0)) => {
                Some(doctest)
            }
            _ => None,
        };
        let path_to_look_up = match doctest {
            Some(_) => None,
            None => local.as_deref(),
        };
        let (position, list_hash) = look_up(path_to_look_up);
        let key = match (position, doctest, &local) {
            (Some(position), _, _) => FileKey::Exact(position),
            (None, Some((source, line)), _) => {
                FileKey::Hashed(hash_doctest_text(source, line, krate))
            }
            (None, None, Some(local)) => FileKey::Hashed(hash_local_path(local, krate)),
            (None, None, None) => FileKey::Hashed(hash_display_path(&site.file)),
        };
        let path = match &site.local_file {
            Some(file) => FilePath::Local(file.clone()),
            None => FilePath::Display(site.file.clone()),
        };
        Some(FileId {
            key,
            krate: krate.hash_with(list_hash),
            path,
        })
    }

    /// [`site_or_lookup`](Self::site_or_lookup) for a [`Site`], so tests can
    /// call it without a proc macro.
    pub(crate) fn site_or_lookup_at(
        &self,
        site: &Site,
        krate: &CrateInfo,
        cache: Option<&Cache>,
    ) -> Option<SiteId> {
        match self.site_at(site) {
            Some(id) => Some(id),
            None => Some(
                file_id_at(site, krate, cache)?
                    .site_at(site)
                    .expect(SAME_FILE),
            ),
        }
    }
}

/// Whether the absolute paths `a` and `b` name one file: they are equal as
/// they are, or with symbolic links followed.
fn same_file_path(a: &Path, b: &Path) -> bool {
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
/// [`FileKey::Hashed`]: of its display path, which path remapping has already
/// made the same on every machine, if the build remaps paths.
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
/// - `out_dir`: `OUT_DIR`;
/// - `manifest_dir`: `CARGO_MANIFEST_DIR`;
/// - `registry`: the cargo home's `registry/src/<index>/`, so the rest starts
///   with `<crate>-<version>/`;
/// - `git`: the cargo home's `git/checkouts/`, so the rest starts with
///   `<repo>/<rev>/`, whose names come from the repository's address and the
///   commit;
/// - `current_dir`: the current folder, which is the workspace root under
///   cargo.
///
/// A path under none of them is written whole, with the tag `as_is`: the one
/// case where the hash depends on the machine. No tag here is `display` or
/// `doctest`, the first fields of the other hashed keys.
fn path_fields(hash: &mut Fnv, path: &Path, krate: &CrateInfo) {
    let home = krate.cargo_home.as_deref();
    let registry = home.map(|home| home.join("registry").join("src"));
    let git = home.map(|home| home.join("git").join("checkouts"));
    let folders = [
        ("out_dir", krate.out_dir.as_deref(), 0),
        ("manifest_dir", krate.manifest_dir.as_deref(), 0),
        // Skip `<index>`, whose name changes with the version of cargo.
        ("registry", registry.as_deref(), 1),
        ("git", git.as_deref(), 0),
        ("current_dir", krate.current_dir.as_deref(), 0),
    ];
    for (tag, folder, skip) in folders {
        if let Some(folder) = folder
            && let Ok(rest) = path.strip_prefix(folder)
            && rest.components().count() > skip
        {
            let parts: Vec<_> = rest
                .components()
                .skip(skip)
                .map(|part| part.as_os_str().to_string_lossy())
                .collect();
            hash.field(tag.as_bytes());
            hash.field(parts.join("/").as_bytes());
            return;
        }
    }
    hash.field(b"as_is");
    hash.field(path.to_string_lossy().as_bytes());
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

    /// `bytes`, then the byte 0xFF, which UTF-8 text never holds; so the
    /// fields ("ab", "c") and ("a", "bc") give different hashes.
    fn field(&mut self, bytes: &[u8]) {
        self.bytes(bytes);
        self.bytes(&[0xFF]);
    }

    /// A field that may be missing: the byte 0 for `None`, or the byte 1 and
    /// the field; so `None` and `Some("")` differ.
    fn option(&mut self, bytes: Option<&[u8]>) {
        match bytes {
            None => self.field(&[0]),
            Some(bytes) => {
                self.bytes(&[1]);
                self.field(bytes);
            }
        }
    }
}

// ---------------------------------------------------------------- places

/// The number of a place: its file's key and crate part, its line and
/// column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SiteId {
    file: FileKey,
    line: u32,
    column: u32,
    krate: u64,
}

impl SiteId {
    /// The file key.
    pub fn file(&self) -> FileKey {
        self.file
    }

    /// The line, from 1.
    pub fn line(&self) -> u32 {
        self.line
    }

    /// The column, from 1.
    pub fn column(&self) -> u32 {
        self.column
    }

    /// The crate part: [`FileId::krate`] of its file.
    pub fn krate(&self) -> u64 {
        self.krate
    }

    /// Whether the file key is [`FileKey::Exact`].
    pub fn is_exact(&self) -> bool {
        matches!(self.file, FileKey::Exact(_))
    }

    /// The parts in one number, the place first. From the most significant
    /// bit: tag (2 bits: 0 for an exact file key,
    /// 1 for a hashed one), file (30: the position, or the low bits of the
    /// hash), line (24), column (20), and the low 52 bits of the crate part.
    ///
    /// It loses bits of the hashed parts: it keeps 30 of the 64 bits of a
    /// hashed file key and 52 of the 64 bits of the crate part. So packed
    /// numbers of two crates are equal with a chance of about 2^-52, and
    /// those of two hashed files at the same line and column about 2^-30.
    ///
    /// The exact parts it keeps whole: it panics if one does not fit its
    /// field (a line of 2^24 or more, a column of 2^20 or more, a file
    /// position of 2^30 or more), rather than give a number that is not
    /// exact.
    pub fn to_u128(&self) -> u128 {
        let (tag, file): (u128, u128) = match self.file {
            FileKey::Exact(position) => (0, fit(position.into(), 30, "file position")),
            FileKey::Hashed(hash) => (1, u128::from(hash) & ((1 << 30) - 1)),
        };
        let line = fit(self.line.into(), 24, "line");
        let column = fit(self.column.into(), 20, "column");
        let krate = u128::from(self.krate) & ((1 << 52) - 1);
        (tag << 126) | (file << 96) | (line << 72) | (column << 52) | krate
    }

    /// [`to_u128`](Self::to_u128) in base `radix` (2 to 256), most
    /// significant digit first, with no leading zeros (`[0]` for zero).
    ///
    /// Panics if `radix` is not between 2 and 256, or as `to_u128` does.
    pub fn to_digits(&self, radix: u32) -> Vec<u8> {
        assert!(
            (2..=256).contains(&radix),
            "proc-macro-unique: radix {radix} is not between 2 and 256"
        );
        let radix = u128::from(radix);
        let mut rest = self.to_u128();
        let mut digits = Vec::new();
        loop {
            // A digit is less than `radix`, so at most 255: it fits a u8.
            digits.push((rest % radix) as u8);
            rest /= radix;
            if rest == 0 {
                break;
            }
        }
        digits.reverse();
        digits
    }
}

/// `value`, if it is less than 2^`bits`; else panics, naming `what`.
fn fit(value: u64, bits: u32, what: &str) -> u128 {
    assert!(
        value < 1 << bits,
        "proc-macro-unique: {what} {value} does not fit in {bits} bits"
    );
    u128::from(value)
}

// ---------------------------------------------------------------- the cache

/// What the library caches between calls: the file list of each crate
/// folder, and the position found for each file path looked up. The caller
/// keeps it where it lasts across macro calls, such as a
/// `proc_state::Global<Cache>` or a `static`.
///
/// No number depends on the cache: it only saves work. A list made at
/// another time gives another crate part if the files changed in between, so
/// its positions cannot clash with those of another list. A folder is listed
/// at most once per cache, so the numbers stay the same within one cache. A
/// folder that cannot be listed counts as one with no files.
#[derive(Debug, Default)]
pub struct Cache {
    /// For each crate folder and `OUT_DIR`: the file list and the paths
    /// looked up in it.
    folders: Mutex<BTreeMap<(PathBuf, Option<PathBuf>), Folder>>,
}

/// A crate folder, in a [`Cache`].
#[derive(Debug)]
struct Folder {
    /// Made once, when the folder is first asked for.
    files: FileList,
    /// Each path looked up, made absolute, and its position in `files`, or
    /// `None`; so a path is followed through its symbolic links only once.
    found: BTreeMap<PathBuf, Option<u32>>,
}

impl Cache {
    /// An empty cache. `const`, so it can be a `static`.
    pub const fn new() -> Cache {
        Cache {
            folders: Mutex::new(BTreeMap::new()),
        }
    }

    /// The position of `file` (if one is given and listed) in the file list
    /// of `root`, and the hash of that list. Lists `root` only the first time
    /// it is asked for with this `out_dir`.
    fn look_up(
        &self,
        root: &Path,
        out_dir: Option<&Path>,
        file: Option<&Path>,
    ) -> (Option<u32>, u64) {
        // The lock is held while listing, so two threads never both list one
        // folder.
        let mut folders = lock(&self.folders);
        let key = (root.to_path_buf(), out_dir.map(Path::to_path_buf));
        let folder = folders.entry(key).or_insert_with(|| Folder {
            files: FileList::scan(root, out_dir)
                .unwrap_or_else(|_| FileList::from_paths(root.to_path_buf(), Vec::new())),
            found: BTreeMap::new(),
        });
        let list_hash = folder.files.hash;
        let Some(file) = file else {
            return (None, list_hash);
        };
        let position = match folder.found.get(file) {
            Some(&position) => position,
            None => {
                let position = folder.files.position(file);
                folder.found.insert(file.to_path_buf(), position);
                position
            }
        };
        (position, list_hash)
    }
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
    /// [`Span::column`], from 1.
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

/// The crate being compiled, from the variables cargo and rustdoc set for
/// it, and the folders that paths are written relative to before they are
/// hashed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateInfo {
    /// `CARGO_MANIFEST_DIR`, where [`FileList::scan`] starts.
    pub manifest_dir: Option<PathBuf>,
    /// `OUT_DIR`, for a crate with a build script.
    pub out_dir: Option<PathBuf>,
    /// The cargo home, which holds the source of dependencies from a registry
    /// or from git: `CARGO_HOME`, else `.cargo` in the home folder (`HOME`,
    /// or `USERPROFILE` on Windows).
    pub cargo_home: Option<PathBuf>,
    /// The current folder, which a relative path is read from. Under cargo it
    /// is the workspace root.
    pub current_dir: Option<PathBuf>,
    /// `CARGO_CRATE_NAME`.
    pub name: String,
    /// `CARGO_PKG_NAME`.
    pub package: String,
    /// `CARGO_PKG_VERSION`.
    pub version: String,
    /// `CARGO_BIN_NAME`, for a binary or an example.
    pub bin: Option<String>,
    /// Whether `CARGO_TARGET_TMPDIR` is set. Cargo sets it only for an
    /// integration test or a bench, so this tells such a crate apart from the
    /// library with the same name.
    pub target_tmpdir_set: bool,
    /// For a standalone doctest: the file it was taken from and its line, from
    /// `UNSTABLE_RUSTDOC_TEST_PATH` and `UNSTABLE_RUSTDOC_TEST_LINE`. These
    /// are rustdoc's own names, not a stable interface, so this is a best
    /// guess. A file on disk that is this file gets a hashed key of the
    /// doctest's file and line, never an exact one: the line and column of
    /// doctest text count from the start of the doctest.
    pub doctest: Option<(PathBuf, String)>,
}

impl CrateInfo {
    /// Reads the variables and the current folder; a missing or empty
    /// variable is empty, `None` or `false`.
    pub fn from_env() -> CrateInfo {
        let text = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let path = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let home = path("HOME").or_else(|| path("USERPROFILE"));
        CrateInfo {
            manifest_dir: path("CARGO_MANIFEST_DIR"),
            out_dir: path("OUT_DIR"),
            cargo_home: path("CARGO_HOME").or_else(|| home.map(|home| home.join(".cargo"))),
            current_dir: std::env::current_dir().ok(),
            name: text("CARGO_CRATE_NAME").unwrap_or_default(),
            package: text("CARGO_PKG_NAME").unwrap_or_default(),
            version: text("CARGO_PKG_VERSION").unwrap_or_default(),
            bin: text("CARGO_BIN_NAME"),
            target_tmpdir_set: path("CARGO_TARGET_TMPDIR").is_some(),
            doctest: path("UNSTABLE_RUSTDOC_TEST_PATH").map(|source| {
                let line = text("UNSTABLE_RUSTDOC_TEST_LINE").unwrap_or_default();
                (source, line)
            }),
        }
    }

    /// The crate part: a 64-bit hash of the names, the version, the binary,
    /// whether it is an integration test or bench, the doctest, and the paths
    /// in `files` (`None` counts as a list with no files). The folders do not
    /// go in, except that the doctest's file is written relative to them as
    /// a hashed file key is. Two crates that see different file lists get
    /// different crate parts.
    pub fn hash(&self, files: Option<&FileList>) -> u64 {
        self.hash_with(list_hash(files))
    }

    /// [`hash`](Self::hash), given the hash of the file list.
    fn hash_with(&self, list_hash: u64) -> u64 {
        let mut hash = Fnv::new();
        // Always 8 bytes, so it needs no separator.
        hash.bytes(&list_hash.to_le_bytes());
        hash.field(self.name.as_bytes());
        hash.field(self.package.as_bytes());
        hash.field(self.version.as_bytes());
        hash.option(self.bin.as_deref().map(str::as_bytes));
        hash.field(&[u8::from(self.target_tmpdir_set)]);
        match &self.doctest {
            None => hash.field(&[0]),
            Some((source, line)) => {
                hash.bytes(&[1]);
                hash.field(line.as_bytes());
                path_fields(&mut hash, &self.resolve(source), self);
            }
        }
        hash.0
    }

    /// `path`, read from [`current_dir`](Self::current_dir) if it is
    /// relative.
    fn resolve(&self, path: &Path) -> PathBuf {
        match &self.current_dir {
            Some(dir) if path.is_relative() => dir.join(path),
            _ => path.to_path_buf(),
        }
    }
}

/// The crate's `.rs` files: every `.rs` file under the crate folder
/// (`CARGO_MANIFEST_DIR`), as paths relative to it with `/` between parts,
/// sorted by bytes. [`scan`](Self::scan) says which folders it skips. A
/// file's position in this list is its exact file key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileList {
    root: PathBuf,
    /// Relative to `root`, `/` between parts, sorted by bytes.
    paths: Vec<String>,
    /// Each listed file with its symbolic links followed, and its position;
    /// sorted by path, with the lowest position when two files are one. A
    /// file whose links cannot be followed is left out.
    real: Vec<(PathBuf, u32)>,
    /// [`hash_paths`] of `paths`, for the crate part.
    hash: u64,
}

impl FileList {
    /// Lists the `.rs` files under `root`. It skips build folders (`target`
    /// right below `root`, any folder that holds a `CACHEDIR.TAG` file, and
    /// the folder right below `root` that holds `out_dir`, the crate's
    /// `OUT_DIR`), folders whose name starts with `.`, and folders with a
    /// `Cargo.toml` of their own.
    ///
    /// Fails only if `root` itself cannot be read. Below it, a folder that
    /// cannot be read, a name that is not UTF-8, and a symbolic link to a
    /// folder are skipped; a file there is not listed, so it gets a hashed
    /// key (unless a link leads to a listed file).
    pub fn scan(root: &Path, out_dir: Option<&Path>) -> io::Result<FileList> {
        // The name of the folder right below `root` that holds `OUT_DIR`.
        let build = out_dir
            .and_then(|out_dir| out_dir.strip_prefix(root).ok())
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
        let hash = hash_paths(&paths);
        FileList {
            root,
            paths,
            real,
            hash,
        }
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

/// A hash of a sorted list of relative paths, for the crate part.
fn hash_paths(paths: &[String]) -> u64 {
    let mut hash = Fnv::new();
    for path in paths {
        hash.field(path.as_bytes());
    }
    hash.0
}

/// The hash of the paths in `files`; `None` counts as a list with no files.
fn list_hash(files: Option<&FileList>) -> u64 {
    files.map_or_else(|| hash_paths(&[]), |files| files.hash)
}

/// The position of `file` in `files` (if both are given and the file is
/// listed), and [`list_hash`] of `files`.
fn look_up(files: Option<&FileList>, file: Option<&Path>) -> (Option<u32>, u64) {
    let position = match (files, file) {
        (Some(files), Some(file)) => files.position(file),
        _ => None,
    };
    (position, list_hash(files))
}

/// Adds the `.rs` files under `dir` to `paths`, as `prefix/name`; `prefix`
/// is empty for the root. `build` is the name of the folder right below the
/// root that holds `OUT_DIR`. Fails only if `dir` itself cannot be read.
fn walk(
    dir: &Path,
    prefix: &str,
    build: Option<&std::ffi::OsStr>,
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
/// places must not get this file's exact key.
///
/// ```rust,standalone_crate
/// assert!(!probe::exact!());
/// // Tag 1: a hashed file key.
/// assert_eq!(probe::site!() >> 126, 1);
/// ```
///
/// A merged doctest: rustdoc writes it to a file of its own, which is not one
/// of the crate's files.
///
/// ```
/// assert!(!probe::exact!());
/// ```
#[cfg(doctest)]
pub struct Doctests;

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests;
