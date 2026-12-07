//! The second file of the test crate.

pub fn same_place() -> u128 {
    probe::site!()
}

pub fn local() -> bool {
    probe::local!()
}

/// Calls the probe macro `$name` at one place in this file, wherever this
/// macro is called.
macro_rules! one_place_in_other {
    ($name:ident) => {
        probe::$name!()
    };
}

pub fn with_and_without_cache() -> (u128, u128) {
    (one_place_in_other!(site), one_place_in_other!(site_nocache))
}

/// `probe::sites!` with the caller's token first and a token written in this
/// file second. Each metavariable is used once: rustc gives a token that a
/// body uses more than once the place of the metavariable for each copy after
/// the first.
macro_rules! mixed {
    ($t:tt) => {
        probe::sites!($t there)
    };
}
