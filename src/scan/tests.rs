//! Unit tests of the scanner.

use super::*;

fn scan(text: &str) -> Vec<(u32, u32)> {
    scan_calls(text)
}

/// The line and column, as rustc counts them, of the `n`th (from 0) match of
/// `needle` in `text`: lines from 1, columns from 1 in characters, after a
/// byte order mark.
fn nth(text: &str, needle: &str, n: usize) -> (u32, u32) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (at, _) = text
        .match_indices(needle)
        .nth(n)
        .unwrap_or_else(|| panic!("no match {n} of {needle:?}"));
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[line_start..].chars().count() + 1;
    (line as u32, column as u32)
}

/// [`nth`] for the first match.
fn at(text: &str, needle: &str) -> (u32, u32) {
    nth(text, needle, 0)
}

/// The places of the first match of each of `needles`, sorted.
fn all(text: &str, needles: &[&str]) -> Vec<(u32, u32)> {
    let mut starts: Vec<_> = needles.iter().map(|needle| at(text, needle)).collect();
    starts.sort();
    starts
}

#[test]
fn tables_are_sorted() {
    for table in [
        KEYWORDS,
        BUILT_IN_ATTRIBUTES,
        TOOLS,
        STANDARD_DERIVES,
        STANDARD_MACROS,
    ] {
        assert!(table.windows(2).all(|w| w[0] < w[1]), "{table:?}");
    }
}

#[test]
fn attributes_at_their_hash() {
    let text = "#[a]\nfn f() {}\n  # [ b :: c (x) ] struct S;\nmod m { #![inner] }\n";
    assert_eq!(scan(text), all(text, &["#[a]", "# [ b", "#![inner]"]));
    assert_eq!(scan(text)[0], (1, 1));
    assert_eq!(scan(text)[1], (3, 3));
}

#[test]
fn built_in_attributes_are_left_out() {
    let text = "#![allow(unused)]\n#[doc = \"x\"]\n#[inline]\n#[cfg(test)]\n#[test]\n\
                #[rustfmt::skip]\n#[diagnostic::on_unimplemented(message = \"m\")]\n\
                #[unsafe(no_mangle)]\n#[derive(Debug)]\n#[repr(C)]\nstruct S;\n";
    assert_eq!(scan(text), []);
    // A path of more than one segment is never built in, nor a tool's
    // attribute with one segment.
    let text = "#[my::inline] #[rustfmt] #[cfg_attr(test, x)] fn f() {}";
    assert_eq!(
        scan(text),
        all(text, &["#[my", "#[rustfmt]", "#[cfg_attr", "x)"])
    );
}

#[test]
fn doc_comments_are_comments() {
    let text = "/// a\n//! b\n/** c */\n/*! d */\n#[e] fn f() {}";
    assert_eq!(scan(text), [at(text, "#[e]")]);
}

#[test]
fn derive_lists_each_path() {
    let text = "#[derive(Debug, Foo, a::Bar, ::c::Baz, Clone,\n    Qux,)]\nstruct S;";
    assert_eq!(scan(text), all(text, &["Foo", "a::Bar", "::c::Baz", "Qux"]));
    assert_eq!(scan(text)[3], (2, 5));
}

#[test]
fn cfg_attr_lists_its_attributes() {
    let text = "#[cfg_attr(all(), attr(m1), derive(Clone, Der), cfg_attr(any(), inner, derive(D2)), doc = \"x\")]\nstruct T;";
    assert_eq!(
        scan(text),
        all(
            text,
            &[
                "#[cfg_attr",
                "attr(m1)",
                "Der)",
                "cfg_attr(any",
                "inner",
                "D2"
            ]
        )
    );
    // The predicate is not an attribute.
    let text = "#[cfg_attr(feature = \"x\", a)] #[cfg_attr(not(p), b)] fn f() {}";
    assert_eq!(
        scan(text),
        all(text, &["#[cfg_attr(f", "a)", "#[cfg_attr(n", "b)"])
    );
}

#[test]
fn function_like_calls_at_their_path() {
    let text = "foo!(); foo![]; foo!{}\nlet x = a::b!(1); ::c::d! { }\nself::e!(); super::f!(); crate::g!();\nh ! ( 1 );\nr#match!(); r#type::i!();";
    let expected = all(
        text,
        &[
            "foo!(", "foo![", "foo!{", "a::b", "::c::d", "self::e", "super::f", "crate::g", "h !",
            "r#match", "r#type",
        ],
    );
    assert_eq!(scan(text), expected);
}

#[test]
fn metavariables_start_a_path() {
    let text = "macro_rules! m { ($n:ident) => { $crate::x!(); $n!(); $n::y!() }; }";
    assert_eq!(scan(text), all(text, &["$crate", "$n!", "$n::"]));
}

#[test]
fn bang_that_is_no_call() {
    let text = "fn f() -> ! { if !(a) { return !(b); } while !(c) {} let d = a != (b); let e = !(f); match !(g) { _ => {} } }\nimpl !Send for X {}\nlet h: Result<!, ()> = x;";
    assert_eq!(scan(text), []);
}

#[test]
fn standard_macros_are_left_out() {
    let text = "assert_eq!(a, b); vec![1]; println!(\"{}\", x); macro_rules! m { () => {} }\nstd::vec![]; my::assert_eq!(); mine!();";
    assert_eq!(
        scan(text),
        all(text, &["std::vec", "my::assert_eq", "mine!"])
    );
}

#[test]
fn calls_inside_groups_and_other_calls() {
    let text = "outer!(inner!(x), [deep! { 1 }]);\nmacro_rules! m { () => { #[attr] fn f() { call!() } } }\n#[attr(arg!(1))] #[doc = doc!()] fn g() { #[on_stmt] let _ = 1; }";
    assert_eq!(
        scan(text),
        all(
            text,
            &[
                "outer!",
                "inner!",
                "deep!",
                "#[attr] fn",
                "call!",
                "#[attr(arg",
                "arg!",
                "doc!",
                "#[on_stmt]",
            ]
        )
    );
}

#[test]
fn comments_hide_calls() {
    let text = "// a!()\n/* b!() /* c!() */ d!() */ e!();\n/*/ f!() */ g!();\n/**/ h!();\n/***/ i!();\n// j!()";
    assert_eq!(scan(text), all(text, &["e!", "g!", "h!", "i!"]));
    // A comment left open hides the rest.
    assert_eq!(scan("a!(); /* /* */ b!();"), [(1, 1)]);
}

#[test]
fn strings_hide_calls() {
    let text = concat!(
        "\"a!()\" b!();\n",
        "\"\\\" c!()\" d!();\n",
        "r#\"e!() \" f!()\"# g!();\n",
        "r##\"h!() \"# i!()\"## j!();\n",
        "r\"\\\" k!();\n",
        "b\"l!()\" br#\"m!()\"# c\"n!()\" cr#\"o!()\"# p!();\n",
        "\"multi\nline q!()\" r!();\n",
    );
    assert_eq!(
        scan(text),
        all(text, &["b!", "d!", "g!", "j!", "k!", "p!", "r!"])
    );
    assert_eq!(at(text, "r!"), (8, 12));
}

#[test]
fn characters_and_lifetimes() {
    let text = concat!(
        "let a = '\"'; b!();\n",
        "let c = '\\''; d!();\n",
        "fn e<'a>(x: &'a str) -> &'a str { f!(); x }\n",
        "let g = 'h'; i!();\n",
        "let j = b'\"'; k!(); let l = b'\\''; m!();\n",
        "'outer: loop { n!(); break 'outer; }\n",
        "let o = '\\u{1F600}'; p!(); let q = 'é'; r!();\n",
        "fn s<'r#t>() { u!() }\n",
        "let v: &'static str = \"w\"; x!();\n",
    );
    assert_eq!(
        scan(text),
        all(
            text,
            &[
                "b!", "d!", "f!", "i!", "k!", "m!", "n!", "p!", "r!", "u!", "x!"
            ]
        )
    );
}

#[test]
fn paths_are_not_read_back_into_comments() {
    // Read back from `!`, a path stops at a comment, also one that ends a
    // line before it: `systems` and `rustc` are no segments.
    let text = "// a word in comments\n!(x);\n// rustc\n::q::q! {}\n/* end */ ::r!();";
    assert_eq!(scan(text), all(text, &["::q::q", "::r"]));
    // Nor is the end of a comment a raw string's prefix.
    let text = "// r\n\"a!()\" b!();";
    assert_eq!(scan(text), all(text, &["b!"]));
}

#[test]
fn raw_identifiers() {
    let text = "let r#match = 1; r#foo!(); r#bar::baz!(); fn r#fn() {}";
    assert_eq!(scan(text), all(text, &["r#foo", "r#bar"]));
}

#[test]
fn shebang() {
    let text = "#!/usr/bin/env run\na!();";
    assert_eq!(scan(text), [(2, 1)]);
    // `#!` followed by `[` is an inner attribute, also with whitespace and
    // plain comments between.
    let text = "#![x]\na!();";
    assert_eq!(scan(text), [(1, 1), (2, 1)]);
    let text = "#! /* c */ // d\n [x]\na!();";
    assert_eq!(scan(text), [(1, 1), (3, 1)]);
    // A doc comment there is a token, so this is a shebang.
    let text = "#! /// d\n[x]\na!();";
    assert_eq!(scan(text), [(3, 1)]);
}

#[test]
fn byte_order_mark_and_crlf() {
    let text = "\u{feff}a!();\r\n  b!();\r\nlet s = \"x\r\ny\"; c!();\r\n";
    assert_eq!(scan(text), [(1, 1), (2, 3), (4, 5)]);
    // A lone `\r` is not a line break.
    assert_eq!(scan("x;\r d!();"), [(1, 5)]);
}

#[test]
fn columns_count_characters() {
    let text = "/* é日本 */ a!(); let é = 1; b!();\n\tc!();";
    assert_eq!(scan(text), [(1, 11), (1, 28), (2, 2)]);
    assert_eq!(scan(text), all(text, &["a!", "b!", "c!"]));
}

#[test]
fn calls_are_sorted() {
    assert_eq!(scan("#[a] b!();\n#[c]"), [(1, 1), (1, 6), (2, 1)]);
}

#[test]
fn invalid_text_never_panics() {
    let text = "#[derive(A, b::C)] #[cfg_attr(x, y(z!()), derive(D))] \
                fn f<'a>() -> &'a str { r#\"x\"# ; b'\\'' ; 'c' ; e!(); $crate::g!() } \
                /* /* */ */ \"s\\\"\" br##\"t\"## ::h::i! { j![k] } r#l!()";
    let bytes: Vec<usize> = (0..=text.len())
        .filter(|&i| text.is_char_boundary(i))
        .collect();
    for &end in &bytes {
        let _ = scan_calls(&text[..end]);
        let _ = scan_calls(&text[end..]);
    }
    for broken in [
        "#", "#[", "#!", "#![", "a!", "a!(", "::", "$", "'", "b'", "r#", "r#\"", "br", "\"\\",
    ] {
        let _ = scan_calls(broken);
    }
}

#[test]
fn scan_of_this_file() {
    // This file is valid Rust. Its attributes are `#[test]` and its calls
    // are standard macros, which the list leaves out, and every other
    // attribute or call in it is inside a string: so the list is empty.
    assert_eq!(scan_calls(include_str!("tests.rs")), []);
}
