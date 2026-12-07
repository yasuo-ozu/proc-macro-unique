//! Calls of the probe's attribute, derives and function-like macros, written
//! in many ways. rustc gives each its call site; each must be a place the
//! library lists in this file, so each gets an index, and no two the same.

use super::{index, place_tag};
use probe::site as renamed;

#[probe::at(ATTRIBUTE)]
fn attribute() {}

  # [ probe :: at ( SPACED ) ] fn spaced() {}

#[cfg_attr(all(), probe::at(FROM_CFG_ATTR))]
fn from_cfg_attr() {}

#[derive(Debug, probe::Site, Clone, probe::SiteToo)]
struct Derived;

#[cfg_attr(all(), derive(probe::Site))]
struct DerivedFromCfgAttr;

#[derive(
    probe::Site,
)]
struct DerivedOnTwoLines;

/* probe::site!() /* nested */ probe::site!() */ const AFTER_COMMENT: u128 = probe::site!();

const AFTER_STRINGS: u128 = { let _ = "probe::site!()\""; let _ = r#"" probe::site!()"#; probe::site!() };

const AFTER_CHARS: (char, char, u128) = ('"', '\'', probe::site![]);

const NON_ASCII: u128 = { let _ = "日本"; let _é = 'é'; probe::site! {} };

const AFTER_TAB: u128 =	probe::site!();

const LEADING_COLONS: u128 = ::probe::site!();

const RENAMED: u128 = renamed!();

const IN_ARGUMENTS: [u128; 2] = [probe::site!(), { let v = [probe::site!()]; v[0] }];

fn with_lifetime<'a>(x: &'a str, _: &str) -> (&'a str, u128) { (x, probe::site!()) }

macro_rules! in_a_body {
    () => {
        probe::site!()
    };
}

const IN_A_BODY: u128 = in_a_body!();

fn local() -> u128 {
    #[probe::at(LOCAL)]
    fn f() {}
    f();
    LOCAL
}

mod nested {
    pub const INSIDE: u128 = probe::site!();

    #[probe::at(INNER_ATTRIBUTE)]
    pub fn inner() {}
}

#[test]
fn every_call_gets_its_own_index() {
    attribute();
    spaced();
    from_cfg_attr();
    nested::inner();
    // In the order they are written in.
    let all = [
        ATTRIBUTE,
        SPACED,
        FROM_CFG_ATTR,
        Derived::SITE,
        Derived::SITE_TOO,
        DerivedFromCfgAttr::SITE,
        DerivedOnTwoLines::SITE,
        AFTER_COMMENT,
        AFTER_STRINGS,
        AFTER_CHARS.2,
        NON_ASCII,
        AFTER_TAB,
        LEADING_COLONS,
        RENAMED,
        IN_ARGUMENTS[0],
        IN_ARGUMENTS[1],
        with_lifetime("", "").1,
        IN_A_BODY,
        local(),
        nested::INSIDE,
        nested::INNER_ATTRIBUTE,
    ];
    for n in all {
        assert_eq!(place_tag(n), 0, "{n:#x} is not an index");
    }
    // The list is in the order of the text, so the indices go up.
    let indices: Vec<u128> = all.iter().map(|&n| index(n)).collect();
    assert!(indices.windows(2).all(|w| w[0] < w[1]), "{indices:?}");
}
