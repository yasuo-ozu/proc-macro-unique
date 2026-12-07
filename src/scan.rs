//! The places in a file's text where a macro call can start, found by reading
//! the text: [`scan_calls`].
//!
//! The reader is a small lexer written for this, with no dependencies. It
//! knows Rust's comments, literals and identifiers well enough to never take
//! text inside a comment or a literal for code, and finds three shapes in the
//! code, inside every group too:
//!
//! - an attribute, `#[..]` or `#![..]`, at its `#`;
//! - each path in a `derive(..)` list, at the path's first token;
//! - a call `path!(..)`, `path![..]` or `path!{..}`, at the path's first token.
//!
//! Inside `cfg_attr(predicate, a, b(..))` it also lists each attribute after
//! the predicate, at its path, and the paths of a `derive(..)` there: rustc
//! calls a macro that comes from `cfg_attr` there.

/// The places in `text`, one file's text, where a macro call can start:
/// `(line, column)`, sorted, with no repeats, as rustc numbers them: lines
/// from 1, columns from 1 in characters (a tab is one), with a byte order
/// mark taken off the start and `\r\n` read as `\n`.
///
/// These are the places `Span::call_site()` starts at in a macro, when the
/// call is written in this text: at the `#` of an attribute macro's
/// attribute, at the start of a derive macro's path in `derive(..)`, and at
/// the start of a function-like macro's path. From inside `cfg_attr(..)`, an
/// attribute macro's call site starts at its path.
///
/// The list does not know which names are macros, so it holds every
/// attribute, every path in a `derive(..)` and every `path!` followed by a
/// group, except those whose path is one word that names one of Rust's
/// built-in attributes, standard derives or standard macros, such as
/// `#[inline]`, `#[test]`, `derive(Debug)` and `assert_eq!`, and
/// `macro_rules!`. A built-in attribute is never a proc macro. A standard
/// derive or macro can be shadowed by a `use` of a proc macro with the same
/// name; such a call is not in the list. Doc comments are comments: they are
/// not listed.
///
/// Text that is not valid Rust gives some list, never a panic.
pub fn scan_calls(text: &str) -> Vec<(u32, u32)> {
    // rustc takes a byte order mark off; columns on the first line count
    // from the character after it.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lexer = Lexer::new(text, 0);
    lexer.line_starts.push(0);
    lexer.skip_shebang();
    let mut found = Vec::new();
    lexer.find_calls(&mut found);
    found.sort_unstable();
    found.dedup();
    found
        .into_iter()
        .map(|at| line_and_column(text, &lexer.line_starts, at))
        .collect()
}

// ---------------------------------------------------------------- tokens

/// What a token is, as far as finding calls needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// An identifier or keyword; `raw` for `r#name`.
    Ident { raw: bool },
    /// A lifetime or a label, `'a`.
    Lifetime,
    /// A string, character or number literal.
    Literal,
    /// `::`.
    PathSep,
    /// `(`, `[` or `{`.
    Open(u8),
    /// `)`, `]` or `}`.
    Close(u8),
    /// Any other character that is not whitespace: `#`, `!`, `,`, `$`, ...
    /// Characters that are not ASCII are 0.
    Punct(u8),
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: Kind,
    /// The byte where the token starts, and the byte after it.
    start: usize,
    end: usize,
}

/// The line and column of the byte `at` of `text`, as rustc counts them;
/// `line_starts` holds the byte where each line starts.
fn line_and_column(text: &str, line_starts: &[usize], at: usize) -> (u32, u32) {
    let line = line_starts.partition_point(|&start| start <= at);
    let start = line_starts[line - 1];
    // The first byte of each character counts.
    let column = text.as_bytes()[start..at]
        .iter()
        .filter(|&&byte| byte & 0xC0 != 0x80)
        .count();
    let fit = |n: usize| u32::try_from(n).expect("proc-macro-unique: a file of 2^32 lines or more");
    (fit(line), fit(column + 1))
}

/// A cursor over the text. It notes where lines start, from which a place's
/// line and column are worked out as rustc counts them.
///
/// Proc macros are compiled without optimization in a debug build, which is
/// what `cargo check` and `cargo build` make, so the loops here work on bytes
/// with few calls: a byte below 0x80 is a character, and the bytes of a
/// character that is not ASCII are all 0x80 or more.
struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// The byte where each line starts: a line and column is worked out only
    /// for the places that are listed.
    line_starts: Vec<usize>,
    /// The byte after the last comment or literal stepped over: reading back
    /// from a `!` or a `"` never goes before it, so it never takes the end
    /// of a comment for code.
    code_start: usize,
}

/// Bits of [`CLASS`]: whitespace, the start of an identifier, the rest of
/// one, and the bytes [`Lexer::find_calls`] looks at.
const WHITESPACE: u8 = 1;
const IDENT_START: u8 = 2;
const IDENT_CONTINUE: u8 = 4;
const SPECIAL: u8 = 8;

/// What each ASCII byte is, as bits.
static CLASS: [u8; 128] = classes();

const fn classes() -> [u8; 128] {
    let mut table = [0; 128];
    let mut i = 0;
    while i < 128 {
        let c = i as u8;
        table[i] = if c == b'\n' {
            WHITESPACE | SPECIAL
        } else if matches!(c, b'/' | b'"' | b'\'' | b'#' | b'!') {
            SPECIAL
        } else if matches!(c, b' ' | b'\t' | b'\r' | 0x0B | 0x0C) {
            WHITESPACE
        } else if c == b'_' || c.is_ascii_alphabetic() {
            IDENT_START | IDENT_CONTINUE
        } else if c.is_ascii_digit() {
            IDENT_CONTINUE
        } else {
            0
        };
        i += 1;
    }
    table
}

/// The number of bytes of the character whose first byte is `byte`.
fn char_len(byte: u8) -> usize {
    if byte < 0xC0 {
        1
    } else if byte < 0xE0 {
        2
    } else if byte < 0xF0 {
        3
    } else {
        4
    }
}

impl<'a> Lexer<'a> {
    /// A lexer of `text` from the byte `pos`, which keeps no lines.
    fn new(text: &'a str, pos: usize) -> Lexer<'a> {
        Lexer {
            text,
            bytes: text.as_bytes(),
            pos,
            line_starts: Vec::new(),
            code_start: 0,
        }
    }

    /// Finds the calls in the text from here on, and the lines. It goes a
    /// byte at a time and looks closer only at `\n`, `/`, `"`, `'`, `#` and
    /// `!`: no identifier, number or other token holds one of them, and a
    /// comment or literal, which can, starts with one of them (a prefix such
    /// as `r#` is read back from the `"`).
    fn find_calls(&mut self, found: &mut Vec<usize>) {
        let bytes = self.bytes;
        let len = bytes.len();
        let mut i = self.pos;
        while i < len {
            let byte = bytes[i];
            if byte >= 0x80 || CLASS[byte as usize] & SPECIAL == 0 {
                i += 1;
                continue;
            }
            self.pos = i;
            match byte {
                b'\n' => {
                    self.newline(i);
                    self.pos = i + 1;
                }
                b'/' if matches!(self.at(i + 1), b'/' | b'*') => {
                    self.skip_comment();
                    self.code_start = self.pos;
                }
                b'"' => {
                    self.string_at(i);
                    self.code_start = self.pos;
                }
                b'\'' => {
                    self.char_or_lifetime();
                    self.code_start = self.pos;
                }
                b'#' => {
                    self.attribute_at(i, found);
                    self.pos = i + 1;
                }
                b'!' => {
                    self.call_at(i, found);
                    self.pos = i + 1;
                }
                _ => self.pos = i + 1,
            }
            i = self.pos;
        }
        self.pos = len;
    }

    /// Steps over the string whose `"` is at `quote`: a raw one when `r`
    /// (after a `b`, a `c` or nothing) and `#`s come right before it.
    fn string_at(&mut self, quote: usize) {
        let bytes = self.bytes;
        let mut first = quote;
        while first > self.code_start && bytes[first - 1] == b'#' {
            first -= 1;
        }
        let raw = first > self.code_start && bytes[first - 1] == b'r' && {
            let r = first - 1;
            !self.code_char_before(r)
                || (matches!(bytes[r - 1], b'b' | b'c') && !self.code_char_before(r - 1))
        };
        if raw {
            self.pos = first;
            self.raw_string();
        } else {
            self.pos = quote;
            self.quoted();
        }
    }

    /// Whether the character that ends right before the byte `at` goes on an
    /// identifier.
    fn ident_char_before(&self, at: usize) -> bool {
        if at == 0 {
            return false;
        }
        let byte = self.bytes[at - 1];
        if byte < 0x80 {
            return CLASS[byte as usize] & IDENT_CONTINUE != 0;
        }
        self.wide_whitespace(self.char_start(at - 1)) == 0
    }

    /// [`ident_char_before`](Self::ident_char_before), in code read back no
    /// further than `code_start`.
    fn code_char_before(&self, at: usize) -> bool {
        at > self.code_start && self.ident_char_before(at)
    }

    /// The first byte of the character that holds the byte `at`.
    fn char_start(&self, mut at: usize) -> usize {
        while at > 0 && self.bytes[at] & 0xC0 == 0x80 {
            at -= 1;
        }
        at
    }

    /// A lexer of the same text from `pos`, to look ahead; the lines it
    /// passes are not kept.
    fn probe(&self, pos: usize) -> Lexer<'a> {
        Lexer::new(self.text, pos)
    }

    /// Steps over whitespace and comments.
    fn skip_trivia(&mut self) {
        loop {
            let byte = self.at(self.pos);
            if self.pos >= self.bytes.len() {
                return;
            } else if byte < 0x80 && CLASS[byte as usize] & WHITESPACE != 0 {
                self.pos += 1;
            } else if byte == b'/' && matches!(self.at(self.pos + 1), b'/' | b'*') {
                self.skip_comment();
            } else {
                match self.wide_whitespace(self.pos) {
                    0 => return,
                    width => self.pos += width,
                }
            }
        }
    }

    /// The tokens from the group that opens here to the token that closes
    /// it, both included; to the end for a group left open.
    fn group(&mut self) -> Vec<Token> {
        let mut tokens = Vec::new();
        let mut depth = 0usize;
        while let Some(token) = self.next_token() {
            match token.kind {
                Kind::Open(_) => depth += 1,
                Kind::Close(_) => depth = depth.saturating_sub(1),
                _ => {}
            }
            tokens.push(token);
            if depth == 0 {
                break;
            }
        }
        tokens
    }

    /// The `#` at `hash`, if it starts an attribute: `#[..]` or `#![..]`.
    fn attribute_at(&self, hash: usize, found: &mut Vec<usize>) {
        let mut probe = self.probe(hash + 1);
        probe.skip_trivia();
        if probe.at(probe.pos) == b'!' {
            probe.pos += 1;
            probe.skip_trivia();
        }
        if probe.at(probe.pos) != b'[' {
            return;
        }
        let tokens = probe.group();
        Attribute {
            text: self.text,
            tokens: &tokens,
            found,
        }
        .find(hash);
    }

    /// The `!` at `bang`, if it makes a call: a path comes before it, and a
    /// group after it.
    fn call_at(&self, bang: usize, found: &mut Vec<usize>) {
        let mut probe = self.probe(bang + 1);
        probe.skip_trivia();
        if !matches!(probe.at(probe.pos), b'(' | b'[' | b'{') {
            return;
        }
        if let Some((start, path)) = self.path_before(bang)
            && !(path.len() == 1 && STANDARD_MACROS.binary_search(&path[0]).is_ok())
        {
            found.push(start);
        }
    }

    /// The path that ends right before the byte `end`, with whitespace
    /// between: the byte where it starts (a leading `::` included), and its
    /// segments, the last first. Comments inside a path end it here.
    fn path_before(&self, end: usize) -> Option<(usize, Vec<&'a str>)> {
        let bytes = self.bytes;
        let mut segments = Vec::new();
        let (mut start, mut name) = self.segment_before(self.space_before(end))?;
        loop {
            segments.push(name);
            let before = self.space_before(start);
            if before < self.code_start + 2
                || bytes[before - 1] != b':'
                || bytes[before - 2] != b':'
            {
                return Some((start, segments));
            }
            let sep = before - 2;
            match self.segment_before(self.space_before(sep)) {
                Some(earlier) => (start, name) = earlier,
                None => return Some((sep, segments)),
            }
        }
    }

    /// The segment of a path that ends right before the byte `end`: the byte
    /// where it starts, and its name. A segment is an identifier that is not
    /// a keyword, a raw identifier, `self`, `Self`, `super` or `crate`, or
    /// `$` and an identifier, as a `macro_rules!` body writes `$crate` and
    /// `$name`; that one is named `$`, which never equals a name.
    fn segment_before(&self, end: usize) -> Option<(usize, &'a str)> {
        let bytes = self.bytes;
        let mut start = end;
        while self.code_char_before(start) {
            start = self.char_start(start - 1);
        }
        if start == end || bytes[start].is_ascii_digit() {
            return None;
        }
        let name = &self.text[start..end];
        if start >= self.code_start + 2 && bytes[start - 1] == b'#' && bytes[start - 2] == b'r' {
            return (!self.code_char_before(start - 2)).then_some((start - 2, name));
        }
        let dollar = self.space_before(start);
        if dollar > self.code_start && bytes[dollar - 1] == b'$' {
            return Some((dollar - 1, "$"));
        }
        KEYWORDS
            .binary_search(&name)
            .is_err()
            .then_some((start, name))
    }

    /// The byte after the last one before `end` that is not whitespace, no
    /// further back than `code_start`.
    fn space_before(&self, mut end: usize) -> usize {
        while end > self.code_start {
            let byte = self.bytes[end - 1];
            if byte < 0x80 {
                if CLASS[byte as usize] & WHITESPACE == 0 {
                    break;
                }
                end -= 1;
            } else {
                let start = self.char_start(end - 1);
                if self.wide_whitespace(start) == 0 {
                    break;
                }
                end = start;
            }
        }
        end
    }

    /// The byte at `i`, or 0 past the end.
    fn at(&self, i: usize) -> u8 {
        if i < self.bytes.len() {
            self.bytes[i]
        } else {
            0
        }
    }

    /// Notes the `\n` at `i`, if this lexer keeps lines.
    fn newline(&mut self, i: usize) {
        if !self.line_starts.is_empty() {
            self.line_starts.push(i + 1);
        }
    }

    /// The length of the whitespace character that is not ASCII at `i`, or
    /// 0: U+0085, U+200E, U+200F, U+2028 and U+2029, which with the ASCII
    /// ones make Unicode's `Pattern_White_Space`, Rust's whitespace.
    fn wide_whitespace(&self, i: usize) -> usize {
        match self.at(i) {
            0xC2 if self.at(i + 1) == 0x85 => 2,
            0xE2 if self.at(i + 1) == 0x80
                && matches!(self.at(i + 2), 0x8E | 0x8F | 0xA8 | 0xA9) =>
            {
                3
            }
            _ => 0,
        }
    }

    /// Whether the character at `i` starts an identifier. Outside comments
    /// and literals, valid Rust has characters that are not ASCII only in
    /// identifiers and whitespace, so any such character that is not
    /// whitespace counts.
    fn ident_start(&self, i: usize) -> bool {
        if i >= self.bytes.len() {
            return false;
        }
        let byte = self.bytes[i];
        if byte < 0x80 {
            CLASS[byte as usize] & IDENT_START != 0
        } else {
            self.wide_whitespace(i) == 0
        }
    }

    /// The end of the identifier characters from `i`.
    fn ident_end(&self, mut i: usize) -> usize {
        let bytes = self.bytes;
        let len = bytes.len();
        while i < len {
            let byte = bytes[i];
            if byte < 0x80 {
                if CLASS[byte as usize] & IDENT_CONTINUE == 0 {
                    break;
                }
                i += 1;
            } else {
                if self.wide_whitespace(i) != 0 {
                    break;
                }
                i += char_len(byte);
            }
        }
        i.min(len)
    }

    /// rustc's rule: text that starts with `#!` starts with a shebang line,
    /// unless the next token that is not whitespace or a plain comment is
    /// `[`, which makes it an inner attribute.
    fn skip_shebang(&mut self) {
        if !self.text.starts_with("#!") {
            return;
        }
        let mut probe = self.probe(2);
        loop {
            let byte = probe.at(probe.pos);
            if byte < 0x80
                && CLASS[byte as usize] & WHITESPACE != 0
                && probe.pos < probe.bytes.len()
            {
                probe.pos += 1;
            } else if probe.wide_whitespace(probe.pos) != 0 {
                probe.pos += probe.wide_whitespace(probe.pos);
            } else if probe.plain_comment_here() {
                probe.skip_comment();
            } else {
                break;
            }
        }
        if probe.at(probe.pos) == b'[' {
            return;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
        self.code_start = self.pos;
    }

    /// Whether a comment that is not a doc comment starts here.
    fn plain_comment_here(&self) -> bool {
        let rest = &self.bytes[self.pos.min(self.bytes.len())..];
        if rest.starts_with(b"//") {
            // `///` is a doc comment, but `////` is not; `//!` is one.
            !(rest.starts_with(b"//!") || (rest.starts_with(b"///") && !rest.starts_with(b"////")))
        } else if rest.starts_with(b"/*") {
            // `/**` and `/*!` are doc comments, but `/**/` and `/***` are not.
            !(rest.starts_with(b"/*!")
                || (rest.starts_with(b"/**")
                    && !rest.starts_with(b"/**/")
                    && !rest.starts_with(b"/***")))
        } else {
            false
        }
    }

    /// Steps over the comment that starts here: `//` to the end of the line,
    /// or `/* */`, which nests.
    fn skip_comment(&mut self) {
        let bytes = self.bytes;
        let len = bytes.len();
        let mut i = self.pos + 2;
        if bytes[self.pos + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            self.pos = i;
            return;
        }
        let mut depth = 1;
        while i < len {
            match bytes[i] {
                b'/' if self.at(i + 1) == b'*' => {
                    depth += 1;
                    i += 2;
                }
                b'*' if self.at(i + 1) == b'/' => {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                }
                b'\n' => {
                    self.newline(i);
                    i += 1;
                }
                _ => i += 1,
            }
        }
        self.pos = i.min(len);
    }

    fn next_token(&mut self) -> Option<Token> {
        let bytes = self.bytes;
        let len = bytes.len();
        let mut pos = self.pos;
        loop {
            if pos >= len {
                self.pos = pos;
                return None;
            }
            let byte = bytes[pos];
            if byte < 0x80 {
                if CLASS[byte as usize] & WHITESPACE != 0 {
                    if byte == b'\n' {
                        self.newline(pos);
                    }
                    pos += 1;
                } else if byte == b'/' && pos + 1 < len && matches!(bytes[pos + 1], b'/' | b'*') {
                    self.pos = pos;
                    self.skip_comment();
                    pos = self.pos;
                } else {
                    break;
                }
            } else {
                match self.wide_whitespace(pos) {
                    0 => break,
                    width => pos += width,
                }
            }
        }
        self.pos = pos;
        let start = self.pos;
        let byte = bytes[start];
        // Most tokens are plain identifiers: no prefix to look for.
        if byte < 0x80
            && CLASS[byte as usize] & IDENT_START != 0
            && !matches!(byte, b'b' | b'c' | b'r')
        {
            self.pos = self.ident_end(start + 1);
            return Some(Token {
                kind: Kind::Ident { raw: false },
                start,
                end: self.pos,
            });
        }
        let token = |kind, end| Some(Token { kind, start, end });
        // Literals with a prefix, before identifiers: `b'x'`, `b".."`,
        // `c".."`, `r".."`, `r#".."#`, `br".."`, `cr#".."#`.
        let prefix = match (byte, self.at(start + 1)) {
            (b'b' | b'c', b'r') => 2,
            (b'b' | b'c' | b'r', _) => 1,
            _ => 0,
        };
        if prefix > 0 {
            let raw = self.at(start + prefix - 1) == b'r';
            let after = self.at(start + prefix);
            if raw && (after == b'"' || (after == b'#' && self.raw_string_follows(start + prefix)))
            {
                self.pos = start + prefix;
                self.raw_string();
                return token(Kind::Literal, self.pos);
            }
            if !raw && after == b'"' {
                self.pos = start + prefix;
                self.quoted();
                return token(Kind::Literal, self.pos);
            }
            if byte == b'b' && prefix == 1 && after == b'\'' {
                self.pos = start + 1;
                self.char_or_lifetime();
                return token(Kind::Literal, self.pos);
            }
            if byte == b'r' && prefix == 1 && after == b'#' && self.ident_start(start + 2) {
                self.pos = self.ident_end(start + 2);
                return token(Kind::Ident { raw: true }, self.pos);
            }
        }
        if self.ident_start(start) {
            self.pos = self.ident_end(start);
            return token(Kind::Ident { raw: false }, self.pos);
        }
        let kind = match byte {
            b'0'..=b'9' => {
                // Digits, then letters and digits: `0x1F`, `1u8`, `1e5`. A
                // `.` is left as a token of its own, which is no call.
                self.pos = self.ident_end(start);
                Kind::Literal
            }
            b'"' => {
                self.quoted();
                Kind::Literal
            }
            b'\'' => self.char_or_lifetime(),
            b'(' | b'[' | b'{' => {
                self.pos += 1;
                Kind::Open(byte)
            }
            b')' | b']' | b'}' => {
                self.pos += 1;
                Kind::Close(byte)
            }
            b':' if self.at(start + 1) == b':' => {
                self.pos += 2;
                Kind::PathSep
            }
            _ if byte < 0x80 => {
                self.pos += 1;
                Kind::Punct(byte)
            }
            _ => {
                self.pos = (start + char_len(byte)).min(bytes.len());
                Kind::Punct(0)
            }
        };
        token(kind, self.pos)
    }

    /// Whether `#`s and then `"` start at `i`.
    fn raw_string_follows(&self, mut i: usize) -> bool {
        while self.at(i) == b'#' {
            i += 1;
        }
        self.at(i) == b'"'
    }

    /// Steps over `#..#".."#..#`, from its first `#` or `"`.
    fn raw_string(&mut self) {
        let bytes = self.bytes;
        let mut hashes = 0;
        while self.at(self.pos) == b'#' {
            hashes += 1;
            self.pos += 1;
        }
        let mut i = self.pos + 1;
        while i < bytes.len() {
            match bytes[i] {
                b'"' if (1..=hashes).all(|n| self.at(i + n) == b'#') => {
                    i += 1 + hashes;
                    break;
                }
                b'\n' => self.newline(i),
                _ => {}
            }
            i += 1;
        }
        self.pos = i.min(bytes.len());
    }

    /// Steps over a literal between two `"`s, from the first, with `\`
    /// escapes. A `\` before a line break continues the string on the next
    /// line.
    fn quoted(&mut self) {
        let bytes = self.bytes;
        let len = bytes.len();
        let mut i = self.pos + 1;
        while i < len {
            match bytes[i] {
                b'\\' => {
                    if self.at(i + 1) == b'\n' {
                        self.newline(i + 1);
                    }
                    i += 2;
                }
                b'"' => {
                    i += 1;
                    break;
                }
                b'\n' => {
                    self.newline(i);
                    i += 1;
                }
                _ => i += 1,
            }
        }
        self.pos = i.min(len);
    }

    /// Steps over a character literal or a lifetime, from its `'`, by
    /// rustc's rule: `'` and an identifier make a lifetime, unless a `'`
    /// follows it (`'a'`), or the character after `'` is followed by `'`.
    fn char_or_lifetime(&mut self) -> Kind {
        let bytes = self.bytes;
        let first = self.pos + 1;
        let second = first + char_len(self.at(first));
        let lifetime_like = self.at(second) != b'\''
            && (self.ident_start(first) || self.at(first).is_ascii_digit());
        if !lifetime_like {
            let mut i = first;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => {
                        if self.at(i + 1) == b'\n' {
                            self.newline(i + 1);
                        }
                        i += 2;
                    }
                    b'\'' => {
                        i += 1;
                        break;
                    }
                    // A newline ends a literal rustc would reject: no
                    // character literal spans lines.
                    b'\n' => break,
                    _ => i += 1,
                }
            }
            self.pos = i.min(bytes.len());
            return Kind::Literal;
        }
        let mut i = first;
        // A raw lifetime, `'r#a`.
        if self.at(i) == b'r' && self.at(i + 1) == b'#' && self.ident_start(i + 2) {
            i += 2;
        }
        i = self.ident_end(i);
        if self.at(i) == b'\'' {
            self.pos = i + 1;
            Kind::Literal
        } else {
            self.pos = i;
            Kind::Lifetime
        }
    }
}

// ---------------------------------------------------------------- attributes

/// The tokens of one attribute's group, `[..]`, to find the calls it makes:
/// its own, and those of `derive` and `cfg_attr`.
struct Attribute<'t, 'a> {
    text: &'a str,
    tokens: &'t [Token],
    /// The bytes where the places found start.
    found: &'t mut Vec<usize>,
}

impl<'a> Attribute<'_, 'a> {
    fn kind(&self, i: usize) -> Option<Kind> {
        self.tokens.get(i).map(|token| token.kind)
    }

    fn record(&mut self, i: usize) {
        self.found.push(self.tokens[i].start);
    }

    /// The name of the identifier at `i`, without `r#`.
    fn name(&self, i: usize) -> &'a str {
        let token = self.tokens[i];
        match token.kind {
            Kind::Ident { raw: true } => &self.text[token.start + 2..token.end],
            _ => &self.text[token.start..token.end],
        }
    }

    /// The index of the token that closes the group opened at `open`, or the
    /// end of the tokens for a group left open.
    fn close(&self, open: usize) -> usize {
        let mut depth = 0usize;
        let mut i = open;
        while i < self.tokens.len() {
            match self.tokens[i].kind {
                Kind::Open(_) => depth += 1,
                Kind::Close(_) => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.tokens.len()
    }

    /// The attribute whose `#` is at the byte `hash`, and whose `[` is the
    /// first token.
    fn find(&mut self, hash: usize) {
        let end = self.close(0);
        let Some((after, path)) = self.path_at(1, end) else {
            return;
        };
        if !is_built_in_attribute(&path) {
            self.found.push(hash);
        }
        self.special(&path, after, end);
    }

    /// The arguments of `derive` and `cfg_attr`, which start at `after`.
    fn special(&mut self, path: &[&'a str], after: usize, end: usize) {
        if after >= end || self.kind(after) != Some(Kind::Open(b'(')) {
            return;
        }
        let close = self.close(after).min(end);
        match path {
            ["derive"] => {
                for (start, end) in self.items(after + 1, close) {
                    if let Some((_, path)) = self.path_at(start, end)
                        && !(path.len() == 1 && STANDARD_DERIVES.binary_search(&path[0]).is_ok())
                    {
                        self.record(start);
                    }
                }
            }
            ["cfg_attr"] => {
                // The predicate, then the attributes.
                for (start, end) in self.items(after + 1, close).into_iter().skip(1) {
                    if let Some((after, path)) = self.path_at(start, end) {
                        if !is_built_in_attribute(&path) {
                            self.record(start);
                        }
                        self.special(&path, after, end);
                    }
                }
            }
            _ => {}
        }
    }

    /// The ranges of tokens between `start` and `end` that commas outside
    /// groups divide.
    fn items(&self, start: usize, end: usize) -> Vec<(usize, usize)> {
        let mut items = Vec::new();
        let (mut item, mut i) = (start, start);
        while i < end {
            match self.tokens[i].kind {
                Kind::Open(_) => i = self.close(i),
                Kind::Punct(b',') => {
                    items.push((item, i));
                    item = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        if item < end {
            items.push((item, end));
        }
        items
    }

    /// The path that starts at `i` (before `end`): its segments, and the
    /// index of the token after it. `$name`, which a `macro_rules!` body can
    /// write, as in `$crate::name`, is a segment; it is written `$`, so it
    /// never equals a name.
    fn path_at(&self, mut i: usize, end: usize) -> Option<(usize, Vec<&'a str>)> {
        let mut segments = Vec::new();
        if i < end && self.kind(i) == Some(Kind::PathSep) {
            i += 1;
        }
        loop {
            let after = self.segment_at(i).filter(|&after| after <= end)?;
            segments.push(self.segment_name(i));
            i = after;
            if i < end && self.kind(i) == Some(Kind::PathSep) {
                i += 1;
            } else {
                return Some((i, segments));
            }
        }
    }

    /// If a segment starts at `i`, the index of the token after it.
    fn segment_at(&self, i: usize) -> Option<usize> {
        if self.kind(i) == Some(Kind::Punct(b'$'))
            && matches!(self.kind(i + 1), Some(Kind::Ident { .. }))
        {
            Some(i + 2)
        } else if self.is_segment(i) {
            Some(i + 1)
        } else {
            None
        }
    }

    /// The name of the segment that starts at `i`: `$` for `$name`.
    fn segment_name(&self, i: usize) -> &'a str {
        match self.kind(i) {
            Some(Kind::Punct(b'$')) => "$",
            _ => self.name(i),
        }
    }

    /// Whether the token at `i` can be a segment of a path: an identifier
    /// that is not a keyword, a raw identifier, or `self`, `Self`, `super`
    /// or `crate`.
    fn is_segment(&self, i: usize) -> bool {
        let Some(token) = self.tokens.get(i) else {
            return false;
        };
        match token.kind {
            Kind::Ident { raw: true } => true,
            Kind::Ident { raw: false } => KEYWORDS.binary_search(&self.name(i)).is_err(),
            _ => false,
        }
    }
}

/// Whether an attribute with `path` is one of Rust's built-in attributes, by
/// name: one word in [`BUILT_IN_ATTRIBUTES`], or a tool's attribute such as
/// `rustfmt::skip`. `unsafe(..)` is not a path, so it never gets here.
fn is_built_in_attribute(path: &[&str]) -> bool {
    match path {
        [name] => BUILT_IN_ATTRIBUTES.binary_search(name).is_ok(),
        [tool, _, ..] => TOOLS.binary_search(tool).is_ok(),
        [] => false,
    }
}

/// Keywords, which cannot be a path's segment; without `self`, `Self`,
/// `super` and `crate`, which can. It holds the keywords of every edition,
/// and the reserved ones. Sorted.
const KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "do", "dyn",
    "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let",
    "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return",
    "static", "struct", "trait", "true", "try", "type", "typeof", "unsafe", "unsized", "use",
    "virtual", "where", "while", "yield",
];

/// Rust's built-in attributes, which a proc macro cannot shadow, and the
/// standard attribute macros, which a `use` can. Not `cfg_attr`: rustc gives
/// an attribute macro that comes from one the `#` of the `cfg_attr` as its
/// call site in some cases. Sorted.
const BUILT_IN_ATTRIBUTES: &[&str] = &[
    "allow",
    "automatically_derived",
    "bench",
    "cfg",
    "cold",
    "collapse_debuginfo",
    "crate_name",
    "crate_type",
    "debugger_visualizer",
    "deny",
    "deprecated",
    "derive",
    "doc",
    "expect",
    "export_name",
    "feature",
    "forbid",
    "global_allocator",
    "ignore",
    "inline",
    "instruction_set",
    "link",
    "link_name",
    "link_ordinal",
    "link_section",
    "macro_export",
    "macro_use",
    "must_use",
    "naked",
    "no_builtins",
    "no_implicit_prelude",
    "no_link",
    "no_main",
    "no_mangle",
    "no_std",
    "non_exhaustive",
    "panic_handler",
    "path",
    "proc_macro",
    "proc_macro_attribute",
    "proc_macro_derive",
    "recursion_limit",
    "repr",
    "should_panic",
    "target_feature",
    "test",
    "track_caller",
    "type_length_limit",
    "used",
    "warn",
    "windows_subsystem",
];

/// Tools whose attributes are built in, such as `rustfmt::skip`. Sorted.
const TOOLS: &[&str] = &["clippy", "diagnostic", "miri", "rustdoc", "rustfmt"];

/// The standard library's derives. Sorted.
const STANDARD_DERIVES: &[&str] = &[
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "Eq",
    "Hash",
    "Ord",
    "PartialEq",
    "PartialOrd",
];

/// The standard library's macros that code calls by one word, and
/// `macro_rules`. Sorted.
const STANDARD_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include",
    "include_bytes",
    "include_str",
    "line",
    "macro_rules",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "thread_local",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

#[cfg(test)]
mod tests;
