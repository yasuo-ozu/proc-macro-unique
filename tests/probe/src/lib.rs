//! Proc macros for the tests of proc-macro-unique. Each one turns a number of
//! the library into a constant. They read the span of their first input
//! token, or their call site when the input is empty.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use proc_macro_unique::{Cache, file_id, site_id};

/// Kept across the calls of these macros, while rustc compiles one crate.
static CACHE: Cache = Cache::new();

/// The library gives `None` only for a span with no place, and rustc gives
/// every span a place.
const PLACE: &str = "rustc gives every span a place";

/// [`site_id`] with the cache, as a `u128`.
#[proc_macro]
pub fn site(input: TokenStream) -> TokenStream {
    number(
        site_id(first_span(input), Some(&CACHE))
            .expect(PLACE)
            .to_u128(),
    )
}

/// [`site_id`] with no cache, as a `u128`.
#[proc_macro]
pub fn site_nocache(input: TokenStream) -> TokenStream {
    number(site_id(first_span(input), None).expect(PLACE).to_u128())
}

/// `true` if the file key is exact, else `false`.
#[proc_macro]
pub fn exact(input: TokenStream) -> TokenStream {
    boolean(
        file_id(first_span(input), Some(&CACHE))
            .expect(PLACE)
            .is_exact(),
    )
}

/// Three arrays, with one entry for each input token:
///
/// - its number from `site_or_lookup`, on the file of the first token, which
///   is found once;
/// - whether `FileId::site` finds it in the file of the first token;
/// - its number from [`site_id`] alone.
///
/// One call does all three, since `macro_rules!` can give a token that it
/// passes on more than once a new place for each copy after the first.
#[proc_macro]
pub fn sites(input: TokenStream) -> TokenStream {
    let spans = spans(input);
    let first = spans.first().copied().unwrap_or_else(Span::call_site);
    let file = file_id(first, Some(&CACHE)).expect(PLACE);
    let lookup = spans.iter().map(|&span| {
        number(
            file.site_or_lookup(span, Some(&CACHE))
                .expect(PLACE)
                .to_u128(),
        )
    });
    let in_first_file = spans.iter().map(|&span| boolean(file.site(span).is_some()));
    let alone = spans
        .iter()
        .map(|&span| number(site_id(span, Some(&CACHE)).expect(PLACE).to_u128()));
    let parts = [array(lookup), array(in_first_file), array(alone)];
    TokenTree::Group(Group::new(Delimiter::Parenthesis, list(parts.into_iter()))).into()
}

fn spans(input: TokenStream) -> Vec<Span> {
    input.into_iter().map(|token| token.span()).collect()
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
