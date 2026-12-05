# proc-macro-unique

[![Crates.io](https://img.shields.io/crates/v/proc-macro-unique.svg)](https://crates.io/crates/proc-macro-unique)
[![Documentation](https://docs.rs/proc-macro-unique/badge.svg)](https://docs.rs/proc-macro-unique)
[![CI](https://github.com/yasuo-ozu/proc-macro-unique/actions/workflows/ci.yml/badge.svg)](https://github.com/yasuo-ozu/proc-macro-unique/actions/workflows/ci.yml)
[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue.svg)](https://github.com/yasuo-ozu/proc-macro-unique/blob/main/Cargo.toml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

Numbers for source positions, for proc macros.

`file_id(span, cache)` finds the file a `Span` is in, which is the part that
reads the disk; `file.site(span)` then gives a number for the place the span
starts at, with no disk read, or `None` if the span is in another file
(`site_id` does both; `file.site_or_lookup(span, cache)` finds the other file
when it has to):

- within one crate, exact: the file's position among the crate's `.rs`
  files, the line and the column, so two places never share a number;
- between crates, a 64-bit hash of the crate's names, version and file list;
- for code that is not in the crate's files, a hash.

`None` means the library cannot give a number it can stand behind: today, a
span with no place (no file and no file name), which is what rust-analyzer's
default proc-macro protocol gives for every span. The macro decides what to
do then, such as use a scheme of its own or emit `compile_error!`.

Pass a `Cache` to save listing the crate's files on every call; keep it
across macro calls in a [proc-state](https://github.com/yasuo-ozu/proc-state)
`Global<Cache>` or a `static`.

No dependencies. Needs Rust 1.88. The [documentation](https://docs.rs/proc-macro-unique)
states what is promised and what is not.
