//! Runs the probe macros at places in two files of one crate.

pub fn same_place() -> u128 {
    probe::site!()
}

#[macro_use]
mod other;

// Calls written in many ways; the formatting is part of the test.
#[rustfmt::skip]
mod calls;

// The parts of a packed number; see `pack` in `tests/probe`.

fn file_tag(n: u128) -> u128 {
    n >> 127
}

fn place_tag(n: u128) -> u128 {
    (n >> 126) & 1
}

/// The file: a local key's package and file, or a hash.
fn file(n: u128) -> u128 {
    (n >> 62) & u128::from(u64::MAX)
}

/// The package of a local key.
fn package(n: u128) -> u128 {
    assert_eq!(file_tag(n), 0, "{n:#x} has no local key");
    file(n) >> 32
}

/// The position of a local key's file in its package.
fn position(n: u128) -> u128 {
    assert_eq!(file_tag(n), 0, "{n:#x} has no local key");
    file(n) & u128::from(u32::MAX)
}

fn place(n: u128) -> u128 {
    n & ((1 << 62) - 1)
}

/// The index of a place that is one.
fn index(n: u128) -> u128 {
    assert_eq!(place_tag(n), 0, "{n:#x} is not an index");
    place(n)
}

/// The line of a place that is a line and a column.
fn line(n: u128) -> u128 {
    assert_eq!(place_tag(n), 1, "{n:#x} is not a line and column");
    place(n) >> 30
}

/// The column of a place that is a line and a column.
fn column(n: u128) -> u128 {
    assert_eq!(place_tag(n), 1, "{n:#x} is not a line and column");
    place(n) & ((1 << 30) - 1)
}

fn local() -> bool {
    probe::local!()
}

#[test]
fn call_sites_are_indices_in_order() {
    let a = probe::site!();
    let b = probe::site!();
    assert_eq!(index(b), index(a) + 1);
    // On one line, too.
    let (a, b) = (probe::site!(), probe::site!());
    assert_eq!(index(b), index(a) + 1);
}

#[test]
fn input_tokens_are_lines_and_columns() {
    // The span of `x` does not start a call: a line and a column.
    let (n, l) = (probe::site!(x), line!());
    assert_eq!(line(n), u128::from(l));
    let (a, b) = (probe::site!(x), probe::site!(x));
    assert_ne!(a, b);
    assert_eq!(line(a), line(b));
    assert!(column(a) < column(b));
}

/// The number of a place in the body, and of the input token's place.
macro_rules! body_and_input {
    ($t:tt) => {
        (probe::site!(), probe::site!($t))
    };
}

#[test]
fn macro_rules_body() {
    // The tokens of the body point into its definition: one place for every
    // expansion, which is a call in the body.
    let (body_1, input_1) = body_and_input!(a);
    let (body_2, input_2) = body_and_input!(b);
    assert_eq!(body_1, body_2);
    index(body_1);
    // A token from the input carries the real place of each call.
    assert_ne!(input_1, input_2);
    assert_eq!(line(input_2), line(input_1) + 1);
}

/// Calls the probe macro `$name` at one place in this file, wherever this
/// macro is called.
macro_rules! one_place_in_main {
    ($name:ident) => {
        probe::$name!()
    };
}

#[test]
fn files_differ() {
    let (a, b) = (same_place(), other::same_place());
    // The first call in each file.
    assert_eq!(index(a), 0);
    assert_eq!(index(b), 0);
    assert_ne!(file(a), file(b));
    assert_ne!(a, b);
}

#[test]
fn keys_are_local() {
    assert!(local());
    assert!(other::local());
    assert_eq!(file_tag(same_place()), 0);
    assert_eq!(file_tag(other::same_place()), 0);
    // This package's files: one package, two positions.
    assert_eq!(package(same_place()), package(other::same_place()));
    assert_ne!(position(same_place()), position(other::same_place()));
}

/// The number `cargo metadata` gives the local package `name`: its position
/// among the packages it lists with no source. Worked out here with
/// `cargo_metadata` alone, apart from the library's own numbering.
fn local_package_number(name: &str) -> u128 {
    let metadata = cargo_metadata::MetadataCommand::new()
        .cargo_path(env!("CARGO"))
        .manifest_path(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .other_options(vec!["--frozen".to_owned()])
        .exec()
        .expect("cargo metadata");
    let local = metadata
        .packages
        .iter()
        .filter(|package| package.source.is_none());
    local
        .map(|package| package.name.as_str())
        .position(|local_name| local_name == name)
        .expect("a local package") as u128
}

#[test]
fn a_macro_of_another_package_keeps_its_number() {
    // A call written in `tests/pkg-a/src/lib.rs`, expanded in this crate and
    // in the crate of `pkg-a`: one number, `pkg-a`'s.
    let here = pkg_a::site_in_a!();
    let there = pkg_a::site_here();
    assert_eq!(here, there);
    assert!(pkg_a::local_here());
    assert_eq!(package(here), local_package_number("pkg-a"));
    assert_eq!(position(here), 0);
    assert_eq!(
        package(same_place()),
        local_package_number("proc-macro-unique")
    );
    assert_ne!(package(here), package(same_place()));
}

#[test]
fn cache_and_no_cache_agree() {
    assert_eq!(one_place_in_main!(site), one_place_in_main!(site_nocache));
    let (a, b) = other::with_and_without_cache();
    assert_eq!(a, b);
    assert_eq!(file(a), file(other::same_place()));
}

#[test]
fn input_from_two_files() {
    // `here` is written in this file, and `mixed!` adds a token written in
    // `other.rs`: each gets the key of its own file.
    let (numbers, same_as_first) = mixed!(here);
    assert_eq!(same_as_first, [true, false]);
    assert_eq!(file(numbers[0]), file(same_place()));
    assert_eq!(file(numbers[1]), file(other::same_place()));
    assert_ne!(numbers[0], numbers[1]);
}

/// `probe::sites!` with the first token twice, from a repetition, which keeps
/// the tokens' own places, and the second token once.
macro_rules! two_tokens_twice {
    ([$($a:tt)*] $b:tt) => {
        probe::sites!($($a)* $($a)* $b)
    };
}

#[test]
fn equal_places_give_equal_site_uniques() {
    // Two copies of one token: one `SiteUnique`. Two tokens: two.
    let (numbers, same_as_first) = two_tokens_twice!([a] b);
    assert_eq!(same_as_first, [true, true, false]);
    assert_eq!(numbers[0], numbers[1]);
    assert_ne!(numbers[0], numbers[2]);
}
