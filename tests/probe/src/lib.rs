//! Proc macros for the tests of proc-macro-unique. Each one turns what the
//! library gives into a constant: a `SiteUnique` and its file key, packed in
//! one number by [`pack`]. The function-like ones read the span of their first
//! input token, or their call site when the input is empty; the attribute
//! and the derives read their call site.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use proc_macro_unique::{Cache, FileKey, Place, SiteUnique, file_unique, site_unique};

/// Kept across the calls of these macros, while rustc compiles one crate.
static CACHE: Cache = Cache::new();

/// The library gives `None` only for a span with no place, and rustc gives
/// every span a place.
const PLACE: &str = "rustc gives every span a place";

/// The `SiteUnique` of `span`, with the cache.
fn id(span: Span) -> SiteUnique {
    site_unique(span, Some(&CACHE)).expect(PLACE)
}

/// The file key of `id`'s path and its place, in one number. From the most
/// significant bit: the file tag (1 bit: 0 for a local file key, 1 for a
/// hashed one), the place tag (1: 0 for an index, 1 for a line and column),
/// the file (64: the package in the high 32 and the file in the low 32, or
/// the hash), and the place (62: the index in the low 32 of them, or the line
/// in 32 and the column in 30). Every part is kept whole, so two numbers are
/// equal exactly when the keys and the places are.
fn pack(id: &SiteUnique, cache: Option<&Cache>) -> u128 {
    let (file_tag, file): (u128, u128) = match file_unique(&id.path, cache).key {
        FileKey::Local { package, file } => (0, (u128::from(package) << 32) | u128::from(file)),
        FileKey::Hashed(hash) => (1, hash.into()),
    };
    let (place_tag, place): (u128, u128) = match id.place {
        Place::Index(index) => (0, index.into()),
        Place::Position { line, column } => {
            assert!(column < 1 << 30, "column {column} does not fit in 30 bits");
            (1, (u128::from(line) << 30) | u128::from(column))
        }
    };
    (file_tag << 127) | (place_tag << 126) | (file << 62) | place
}

/// [`site_unique`] and [`file_unique`] with the cache, packed.
#[proc_macro]
pub fn site(input: TokenStream) -> TokenStream {
    number(pack(&id(first_span(input)), Some(&CACHE)))
}

/// [`site_unique`] and [`file_unique`] with no cache, packed.
#[proc_macro]
pub fn site_nocache(input: TokenStream) -> TokenStream {
    number(pack(
        &site_unique(first_span(input), None).expect(PLACE),
        None,
    ))
}

/// `true` if the file key is local, else `false`.
#[proc_macro]
pub fn local(input: TokenStream) -> TokenStream {
    boolean(
        file_unique(&id(first_span(input)).path, Some(&CACHE))
            .key
            .is_local(),
    )
}

/// Two arrays, with one entry for each input token:
///
/// - its number, from [`site_unique`] and [`file_unique`], packed;
/// - whether its `SiteUnique` equals the first token's.
///
/// One call does both, since `macro_rules!` can give a token that it passes
/// on more than once a new place for each copy after the first.
#[proc_macro]
pub fn sites(input: TokenStream) -> TokenStream {
    let ids: Vec<SiteUnique> = input.into_iter().map(|token| id(token.span())).collect();
    let numbers = ids.iter().map(|id| number(pack(id, Some(&CACHE))));
    let same_as_first = ids.iter().map(|id| boolean(Some(id) == ids.first()));
    let parts = [array(numbers), array(same_as_first)];
    TokenTree::Group(Group::new(Delimiter::Parenthesis, list(parts.into_iter()))).into()
}

/// `#[at(NAME)]` on an item: the item, and `pub const NAME: u128` with the
/// number of the attribute's call site.
#[proc_macro_attribute]
pub fn at(name: TokenStream, item: TokenStream) -> TokenStream {
    let n = pack(&id(Span::call_site()), Some(&CACHE));
    let mut out = item;
    out.extend(code(&format!("pub const {name}: u128 = {n}u128;")));
    out
}

/// `#[derive(Site)]` on a struct: `impl Struct { const SITE: u128 }`, with
/// the number of the derive's call site.
#[proc_macro_derive(Site)]
pub fn derive_site(item: TokenStream) -> TokenStream {
    derive_const(item, "SITE")
}

/// `#[derive(SiteToo)]`: as `Site`, with `SITE_TOO`.
#[proc_macro_derive(SiteToo)]
pub fn derive_site_too(item: TokenStream) -> TokenStream {
    derive_const(item, "SITE_TOO")
}

fn derive_const(item: TokenStream, name: &str) -> TokenStream {
    let n = pack(&id(Span::call_site()), Some(&CACHE));
    let tokens: Vec<TokenTree> = item.into_iter().collect();
    let ty = tokens
        .windows(2)
        .find_map(|pair| match pair {
            [TokenTree::Ident(word), TokenTree::Ident(ty)] if word.to_string() == "struct" => {
                Some(ty.to_string())
            }
            _ => None,
        })
        .expect("a struct");
    code(&format!(
        "impl {ty} {{ pub const {name}: u128 = {n}u128; }}"
    ))
}

fn code(text: &str) -> TokenStream {
    text.parse().expect("valid tokens")
}

fn first_span(input: TokenStream) -> Span {
    input
        .into_iter()
        .next()
        .map_or_else(Span::call_site, |token| token.span())
}

fn number(n: u128) -> TokenStream {
    TokenTree::Literal(Literal::u128_suffixed(n)).into()
}

fn boolean(b: bool) -> TokenStream {
    let word = if b { "true" } else { "false" };
    TokenTree::Ident(Ident::new(word, Span::call_site())).into()
}

fn array(items: impl Iterator<Item = TokenStream>) -> TokenStream {
    TokenTree::Group(Group::new(Delimiter::Bracket, list(items))).into()
}

/// `items` with a comma after each.
fn list(items: impl Iterator<Item = TokenStream>) -> TokenStream {
    let mut out = TokenStream::new();
    for item in items {
        out.extend(item);
        out.extend([TokenTree::Punct(Punct::new(',', Spacing::Alone))]);
    }
    out
}
