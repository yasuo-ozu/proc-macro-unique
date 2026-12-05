//! Runs the probe macros at places in two files of one crate.

pub fn same_place() -> u128 {
    probe::site!()
}

#[macro_use]
mod other;

// The parts of a packed number; see `SiteId::to_u128`.

fn tag(n: u128) -> u128 {
    n >> 126
}

fn file(n: u128) -> u128 {
    (n >> 96) & ((1 << 30) - 1)
}

fn line(n: u128) -> u128 {
    (n >> 72) & ((1 << 24) - 1)
}

fn column(n: u128) -> u128 {
    (n >> 52) & ((1 << 20) - 1)
}

fn exact() -> bool {
    probe::exact!()
}

#[test]
fn lines_differ() {
    let a = probe::site!();
    let b = probe::site!();
    assert_ne!(a, b);
    assert_eq!(line(b), line(a) + 1);
    assert_eq!(column(a), column(b));
}

#[test]
fn line_is_the_line() {
    let (n, l) = (probe::site!(), line!());
    assert_eq!(line(n), u128::from(l));
}

#[test]
fn columns_differ() {
    let (a, b) = (probe::site!(), probe::site!());
    assert_ne!(a, b);
    assert_eq!(line(a), line(b));
    assert!(column(a) < column(b));
    // The same with the span of an input token.
    let (a, b) = (probe::site!(x), probe::site!(x));
    assert_ne!(a, b);
    assert_eq!(line(a), line(b));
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
    // expansion.
    let (body_1, input_1) = body_and_input!(a);
    let (body_2, input_2) = body_and_input!(b);
    assert_eq!(body_1, body_2);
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
    // The same line and column in both files.
    assert_eq!((line(a), column(a)), (4, 5));
    assert_eq!((line(b), column(b)), (4, 5));
    assert_ne!(file(a), file(b));
    assert_ne!(a, b);
}

#[test]
fn keys_are_exact() {
    assert!(exact());
    assert!(other::exact());
    assert_eq!(tag(same_place()), 0);
    assert_eq!(tag(other::same_place()), 0);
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
    // `other.rs`.
    let (lookup, inside, alone) = mixed!(here);
    assert_eq!(inside, [true, false]);
    assert_eq!(lookup, alone);
    assert_eq!(file(alone[0]), file(same_place()));
    assert_eq!(file(alone[1]), file(other::same_place()));
}
