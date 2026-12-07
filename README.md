# proc-macro-unique

[![Crates.io](https://img.shields.io/crates/v/proc-macro-unique.svg)](https://crates.io/crates/proc-macro-unique)
[![Documentation](https://docs.rs/proc-macro-unique/badge.svg)](https://docs.rs/proc-macro-unique)
[![CI](https://github.com/yasuo-ozu/proc-macro-unique/actions/workflows/ci.yml/badge.svg)](https://github.com/yasuo-ozu/proc-macro-unique/actions/workflows/ci.yml)
[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue.svg)](https://github.com/yasuo-ozu/proc-macro-unique/blob/main/Cargo.toml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

Unique ids for the places where macros are called, for proc macros.

```rust,ignore
use proc_macro::{Span, TokenStream};
use proc_macro_unique::{Cache, file_unique, site_unique};

static CACHE: Cache = Cache::new();

#[proc_macro_attribute]
pub fn my_macro(_: TokenStream, item: TokenStream) -> TokenStream {
    // Where this call is. This only reads the call's file.
    let Some(site) = site_unique(Span::call_site(), Some(&CACHE)) else {
        return item; // The span has no place, as in rust-analyzer.
    };
    // A short key for the file, if you need one. This may run `cargo metadata`.
    let file = file_unique(&site.path, Some(&CACHE));
    // Use `site.place` and `file.key` here.
    item
}
```

## Two steps

`site_unique(span, cache)` gives a `SiteUnique { path, place }`:

- `path` is the span's file.
- `place` is the position of the call among all macro calls in that file
  (attributes, derives and `name!(..)` calls). If the span does not start a
  call, it is the line and column instead.

It only reads the span's file.

`file_unique(&path, cache)` gives a `FileUnique { path, key }`, where `key` is a
short key for the file:

- `FileKey::Local { package, file }` for a `.rs` file of a local package of
  the build (a workspace member or a path dependency).
- `FileKey::Hashed(..)`, a 64-bit hash of the path, for any other file.

It runs `cargo metadata` the first time.

## What is promised

Within one build:

- In one crate, different places get different `SiteUnique`s, and the same
  span always gets the same one.
- Different files get different file keys, unless two 64-bit hashes are equal.

`site_unique` returns `None` if the span has no place. rust-analyzer gives such
spans.

## What is not promised

- The same results in another build. A new package, file or macro call
  changes the numbers after it.
- Agreement with a crate that cargo kept from an earlier build. After a
  package or a `.rs` file is added or removed, such a crate can hold old
  numbers until cargo builds it again.
- Different results for calls that share one place: each expansion of one
  `macro_rules!` body, calls that another proc macro writes, and a file that
  is included twice.
- One `SiteUnique` for a file that is reached by two paths.

## The cache

Pass a `Cache` so that each file is read, and `cargo metadata` runs, only once.
Keep it in a `static` or a
[proc-state](https://github.com/yasuo-ozu/proc-state) `Global`. The results
do not depend on the cache.

## Rust version

Needs Rust 1.88. On Rust older than 1.91, use cargo's resolver 3 (the
default for edition 2024) or set `incompatible-rust-versions = "fallback"`.
Otherwise cargo picks `cargo-platform` 0.3.3, which needs Rust 1.91.
