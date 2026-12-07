//! A second local package for the integration test in `tests/sites`: a
//! `macro_rules!` written here, which this crate and the test crate both
//! expand.

/// The number of a call of the probe written in this file, wherever this
/// macro is expanded.
#[macro_export]
macro_rules! site_in_a {
    () => {
        probe::site!()
    };
}

/// [`site_in_a!`] expanded while this package's crate compiles.
pub fn site_here() -> u128 {
    site_in_a!()
}

/// Whether this file has a local key while this package's crate compiles.
pub fn local_here() -> bool {
    probe::local!()
}
