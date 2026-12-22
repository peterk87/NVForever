//! Source text → lines of tokens (docs/spec-notes/scripts.md §3.4, script-compiler.md §1).
//!
//! A line ends at a line break. Comments run from `;` outside double quotes to the end of
//! the line. A line with no letter or digit left produces no statement and is dropped
//! here, as are blank lines [observed: scripts.md §3.4].

/// What a token is, as far as the lexer can tell without knowing names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Letters, digits, `_` and `.`: a name, a number, `Ref.Func`, `Quest.var`.
    Word,
    /// `"…"`: the text between the quotes (an unterminated string runs to the end of the
    /// line).
    Str,
    /// `==` `!=` `<=` `>=` `&&` `||` `<` `>` `+` `-` `*` `/` `%`.
    Op,
    Open,
    Close,
    /// Any other single character (`:`, `` ` ``, `=` …).
    Punct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tok {
    pub kind: Kind,
    pub text: String,
}

impl Tok {
    pub fn is_word(&self, w: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(w)
    }
    pub fn is_op(&self, o: &str) -> bool {
        self.kind == Kind::Op && self.text == o
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 1-based line number in the source.
    pub no: usize,
    pub toks: Vec<Tok>,
    /// The line's text without its comment, for the extender's lexer ([`xtokens`]).
    pub text: String,
}

/// The longest source line the editor accepts [documented: Inline Expression; Lambda].
pub const MAX_LINE: usize = 512;

/// The text of `line` before its comment.
///
/// A `;` starts a comment even inside double quotes [observed: the GECK refused
/// `Sv_Split "a,b;c", ",;"` with "Mismatched quotes" (probe strings/03, ext-bytecode.md
/// §7); the golden's three pieces came from the line rewritten without `;`]. No shipped
/// string holds a `;`, so vanilla parity is the same either way.
pub fn strip_comment(line: &str) -> &str {
    line.find(';').map_or(line, |i| &line[..i])
}

/// Whether a line's double quotes do not pair up (an unclosed string).
pub fn unclosed_quote(line: &str) -> bool {
    line.matches('"').count() % 2 == 1
}

/// A number as the compiler writes it: digits with at most one `.`, at least one digit
/// [observed: scripts.md §2.3].
pub fn is_number(s: &str) -> bool {
    let mut dot = false;
    let mut digit = false;
    for ch in s.chars() {
        match ch {
            '0'..='9' => digit = true,
            '.' if !dot => dot = true,
            _ => return false,
        }
    }
    digit
}

pub(super) fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

/// Tokens of one line (comment already removed). Commas separate like spaces; a word
/// ending in `.` joins the next word (`SomeREF. Disable`) [observed: scripts.md §3.4].
pub fn tokens(line: &str) -> Vec<Tok> {
    tokens_at(line, None)
}

/// The same tokens with character ranges into the original line. Inline call operands
/// keep that text (including signed-argument spacing), rather than reprinting tokens.
pub(super) fn spanned_tokens(line: &str) -> (Vec<Tok>, Vec<std::ops::Range<usize>>) {
    let mut spans = Vec::new();
    let toks = tokens_at(line, Some(&mut spans));
    (toks, spans)
}

// Word characters are all ASCII. These byte counts always end at a character
// boundary, even when followed by non-ASCII punctuation or an accented letter.
fn word_len(s: &str) -> usize {
    s.bytes().take_while(|&b| word_char(char::from(b))).count()
}

// The input starts with the opening quote. An unterminated string consumes the
// rest of its line, just as it does in both source grammars.
fn quoted(s: &str) -> (&str, usize) {
    let body = &s[1..];
    match body.find('"') {
        Some(end) => (&body[..end], end + 2),
        None => (body, s.len()),
    }
}

fn tokens_at(line: &str, mut spans: Option<&mut Vec<std::ops::Range<usize>>>) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let c = rest.chars().next().unwrap();
        if c.is_whitespace() || c == ',' {
            i += c.len_utf8();
            continue;
        }
        let start = i;
        let (kind, text) = if c == '"' {
            let (body, n) = quoted(rest);
            i += n;
            // Keep the quotes on a reference such as "E32A9".GetItemCount (#2275).
            let tail = &line[i..];
            if tail.starts_with('.') && tail.as_bytes().get(1).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_') {
                i += word_len(tail);
                (Kind::Word, &line[start..i])
            } else {
                (Kind::Str, body)
            }
        } else if matches!(rest.get(..2), Some("==" | "!=" | "<=" | ">=" | "&&" | "||")) {
            i += 2;
            (Kind::Op, &line[start..i])
        } else if word_char(c) {
            i += word_len(rest);
            let text = &line[start..i];
            if let Some(prev) = out.last_mut() {
                if prev.kind == Kind::Word && prev.text.ends_with('.') && !is_number(&prev.text) && (c.is_ascii_alphabetic() || c == '_') {
                    prev.text.push_str(text);
                    if let Some(spans) = spans.as_mut() { spans.last_mut().unwrap().end = i; }
                    continue;
                }
            }
            (Kind::Word, text)
        } else {
            let kind = match c {
                '<' | '>' | '+' | '-' | '*' | '/' | '%' => Kind::Op,
                '(' => Kind::Open,
                ')' => Kind::Close,
                _ => Kind::Punct,
            };
            i += c.len_utf8();
            (kind, &line[start..i])
        };
        out.push(Tok { kind, text: text.to_owned() });
        if let Some(spans) = spans.as_mut() { spans.push(start..i); }
    }
    // The caller slices the original line by character offsets. Convert in one
    // forward pass only for callers requesting spans on a non-ASCII line.
    if let Some(spans) = spans {
        if !line.is_ascii() {
            let (mut pos, mut chars) = (0, 0);
            for span in spans {
                chars += line[pos..span.start].chars().count();
                let start = chars;
                chars += line[span.clone()].chars().count();
                pos = span.end;
                *span = start..chars;
            }
        }
    }
    out
}

/// The line without `/* … */` comments, which may span lines (`in_block` carries one over)
/// [documented: xNVSE 6.1.7 comments]. Inside quotes they are text.
fn block_comments(line: &str, in_block: &mut bool) -> String {
    let cs: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut quoted = false;
    let mut i = 0;
    while i < cs.len() {
        if *in_block {
            if cs[i] == '*' && cs.get(i + 1) == Some(&'/') {
                *in_block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        match cs[i] {
            '"' => quoted = !quoted,
            ';' => {
                out.extend(&cs[i..]);
                break;
            }
            '/' if !quoted && cs.get(i + 1) == Some(&'*') => {
                *in_block = true;
                i += 2;
                continue;
            }
            _ => {}
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

/// Every line that can produce a statement, with its tokens; `long` collects the numbers
/// of lines over [`MAX_LINE`] characters.
pub fn lines(src: &str, long: &mut Vec<usize>) -> Vec<Line> {
    let src = src.trim_end_matches('\0');
    let mut out = Vec::new();
    let mut in_block = false;
    for (n, raw) in src.split('\n').enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let owned;
        let raw = if in_block || raw.contains("/*") {
            owned = block_comments(raw, &mut in_block);
            owned.as_str()
        } else {
            raw
        };
        if raw.chars().count() > MAX_LINE {
            long.push(n + 1);
        }
        let text = strip_comment(raw).trim();
        if !text.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        let toks = tokens(text);
        if !toks.is_empty() {
            out.push(Line { no: n + 1, toks, text: text.to_string() });
        }
    }
    out
}

/// An `if`/`elseif` line whose parentheses are still open at its end takes the next lines
/// that start with `||`, `&&` or `)` until they close [observed: NpcCombatChem.esp ships
/// `If (( iConf == 4 && … )` with `|| ( iConf == 3 && … )` and more on the lines below, and
/// compiled bytes testing all of them in one condition, #2275; hypothesis: other lines do
/// not continue, and a continuation starts so].
pub fn join_open_conditions(lines: Vec<Line>) -> Vec<Line> {
    let depth = |t: &str| t.chars().fold(0i32, |d, c| match c {
        '(' => d + 1,
        ')' => d - 1,
        _ => d,
    });
    let mut out: Vec<Line> = Vec::new();
    let mut open = 0i32;
    for l in lines {
        let starts = |p: &str| l.text.starts_with(p);
        if open > 0 && (starts("||") || starts("&&") || starts(")")) {
            if let Some(prev) = out.last_mut() {
                prev.text.push(' ');
                prev.text.push_str(&l.text);
                prev.toks = tokens(&prev.text);
                open += depth(&l.text);
                continue;
            }
        }
        let condition = l.toks.first().is_some_and(|t| t.text.eq_ignore_ascii_case("if") || t.text.eq_ignore_ascii_case("elseif"));
        open = if condition { depth(&l.text) } else { 0 };
        out.push(l);
    }
    out
}

/// What a token of the extender's expressions is ([`xtokens`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XKind {
    Word,
    Num,
    Str,
    /// Every operator of NVSE Expressions, assignments included, and `=` (the Let macro's
    /// assignment, docs/spec-notes/ext-syntax.md).
    Op,
    Open,
    Close,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    /// Anything else.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XTok {
    pub kind: XKind,
    pub text: String,
    /// A `-` with a space before it and a digit right after (`GetMaxOf -1 -5`): among
    /// arguments it starts the next one [observed: maxof.neg, aux.append.* in the
    /// original with JIP; `- 5` with spaces stays a subtraction, probe expressions/08].
    pub sign: bool,
}

/// `toks` without the one pair of parentheses that wraps all of it, if there is one
/// (`(a <- b)`; not `(a) <- (b)`).
pub fn unwrapped(toks: &[XTok]) -> &[XTok] {
    let wraps = toks.len() >= 2 && toks[0].kind == XKind::Open && toks[toks.len() - 1].kind == XKind::Close && {
        let mut depth = 0i32;
        toks[..toks.len() - 1].iter().all(|t| {
            match t.kind {
                XKind::Open => depth += 1,
                XKind::Close => depth -= 1,
                _ => {}
            }
            depth > 0
        })
    };
    if wraps {
        &toks[1..toks.len() - 1]
    } else {
        toks
    }
}

impl XTok {
    pub fn is(&self, kind: XKind, text: &str) -> bool {
        self.kind == kind && self.text.eq_ignore_ascii_case(text)
    }
}

/// Operators of the extender's expressions, longest first [documented: NVSE Expressions;
/// observed: 2026-11-23, GSDocMitchellHouse (0x00103DF9), Fallout: New Vegas 1.4.0.525 +
/// xNVSE 6.4.9 (10 official base masters), #3678 / PR #3679 probes
/// `b3_syn_01_shift_compound_assign` (`let iA <<= 4; let iB >>= 2` -> `Error: Too many
/// operators.`, RHS fallback `4, 2`) and `w1_3495_compound_assign_and_datan2` (`CompileScript`
/// probes: bare `x <<= 2`/`x >>= 2` fail to precompile; `let x <<= 2`/`let x >>= 2` log
/// `Error: Too many operators.` and assign RHS `2`; binary `3 << 2 = 12`, `20 >> 2 = 5`);
/// design: NVForever rejects `let x <<= y` / `let x >>= y` at compile time rather than
/// assigning the RHS].
// The 21 two-character operators have priority over a one-character prefix.
fn xop_len(rest: &str) -> usize {
    match rest.as_bytes() {
        [b'<', b'-' | b'<', ..] | [b'=' | b'-' | b'>', b'>', ..]
        | [b':', b':', ..] | [b'&', b'&', ..] | [b'|', b'|', ..] => 2,
        [b':' | b'+' | b'-' | b'*' | b'/' | b'^' | b'|' | b'&' | b'%' | b'=' | b'!' | b'<' | b'>', b'=', ..] => 2,
        [b':' | b'|' | b'&' | b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'<' | b'>' | b'=', ..] => 1,
        _ => 0,
    }
}

/// Tokens of a line in the extender's grammar. Words and numbers as in [`tokens`]; `!`,
/// `$`, `#` and `~` are operators too.
pub fn xtokens(line: &str) -> Vec<XTok> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let c = rest.chars().next().unwrap();
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        if c == '"' {
            let (s, n) = quoted(rest);
            out.push(XTok { kind: XKind::Str, text: s.to_owned(), sign: false });
            i += n;
            continue;
        }
        if word_char(c) {
            let n = word_len(rest);
            let text = &rest[..n];
            i += n;
            if let Some(prev) = out.last_mut() {
                if prev.kind == XKind::Word && prev.text.ends_with('.') && !is_number(&prev.text) && (c.is_ascii_alphabetic() || c == '_') {
                    prev.text.push_str(text);
                    continue;
                }
            }
            let kind = if is_number(text) { XKind::Num } else { XKind::Word };
            out.push(XTok { kind, text: text.to_owned(), sign: false });
            continue;
        }
        let n = xop_len(rest);
        if n != 0 {
            let op = &rest[..n];
            // A sign or box/unbox prefix needs a space before it and the
            // appropriate character immediately after it, including Unicode.
            let sign = matches!(op, "-" | "*" | "&")
                && line[..i].ends_with(char::is_whitespace)
                && rest[n..].starts_with(|d: char| match op {
                    "-" => d.is_ascii_digit() || d == '.',
                    _ => d.is_alphabetic() || d == '_' || d == '(',
                });
            out.push(XTok { kind: XKind::Op, text: op.to_owned(), sign });
            i += n;
            continue;
        }
        let kind = match c {
            '(' => XKind::Open,
            ')' => XKind::Close,
            '[' => XKind::LBracket,
            ']' => XKind::RBracket,
            '{' => XKind::LBrace,
            '}' => XKind::RBrace,
            ',' => XKind::Comma,
            '!' | '$' | '#' | '~' => XKind::Op,
            _ => XKind::Other,
        };
        out.push(XTok { kind, text: c.to_string(), sign: false });
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extender_operators_keep_the_longest_match() {
        const XOPS: [&str; 33] = [
            "<-", "=>", ":=", "+=", "-=", "*=", "/=", "^=", "|=", "&=", "%=", "::", "->", "<<", ">>", "==", "!=", "<=", ">=", "&&", "||", ":", "|",
            "&", "+", "-", "*", "/", "%", "^", "<", ">", "=",
        ];
        for a in 0u8..128 {
            for b in 0u8..128 {
                let bytes = [a, b];
                let pair = std::str::from_utf8(&bytes).unwrap();
                for s in [pair, &pair[..1]] {
                    let n = XOPS.iter().find(|op| s.starts_with(**op)).map_or(0, |op| op.len());
                    assert_eq!(xop_len(s), n, "{s:?}");
                }
            }
        }
    }

    #[test]
    fn spans_signs_and_joined_words_count_unicode_characters() {
        let line = "雪\u{2003}\"Café\".GetX a.\u{2003}b \"é😀\"";
        let (toks, spans) = spanned_tokens(line);
        assert_eq!(toks.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["雪", "\"Café\".GetX", "a.b", "é😀"]);
        let text: Vec<char> = line.chars().collect();
        let pieces: Vec<String> = spans.into_iter().map(|r| text[r].iter().collect()).collect();
        assert_eq!(pieces, ["雪", "\"Café\".GetX", "a.\u{2003}b", "\"é😀\""]);
        let signs = xtokens("é\u{2003}-1\u{2003}*猫 &α x-y");
        assert_eq!(signs.iter().filter(|x| x.sign).map(|x| x.text.as_str()).collect::<Vec<_>>(), ["-", "*", "&"]);
    }

    #[test]
    fn blocked_comments_carry_across_plain_and_quoted_lines() {
        let source = "say \"/*\" ; /*\na /* x\nignored\n*/ b\n/*gone*/ c";
        let parsed = lines(source, &mut Vec::new());
        let rows: Vec<_> = parsed.iter().map(|l| (l.no, l.text.as_str())).collect();
        assert_eq!(rows, [(1, "say \"/*\""), (2, "a"), (4, "b"), (5, "c")]);
    }

    fn texts(l: &str) -> Vec<String> {
        tokens(l).into_iter().map(|t| t.text).collect()
    }

    #[test]
    fn splits_operators_words_and_strings() {
        assert_eq!(texts("if GetStage MQ01 >= 10 && x"), ["if", "GetStage", "MQ01", ">=", "10", "&&", "x"]);
        assert_eq!(texts("set x to (a+-1)*2"), ["set", "x", "to", "(", "a", "+", "-", "1", ")", "*", "2"]);
        let t = tokens("ModPCMiscStat \"Corpses Eaten\" 1");
        assert_eq!(t[1], Tok { kind: Kind::Str, text: "Corpses Eaten".into() });
    }

    #[test]
    fn commas_and_dot_space() {
        assert_eq!(texts("SomeREF. Disable"), ["SomeREF.Disable"]);
        assert_eq!(texts("AddItem Caps001, 10"), ["AddItem", "Caps001", "10"]);
        assert_eq!(texts("set x to 1. * 2"), ["set", "x", "to", "1.", "*", "2"]);
    }

    #[test]
    fn comments_and_empty_lines() {
        let mut long = Vec::new();
        let l = lines("scn Foo ; name\r\n\r\n; only a comment\n=====\nset s to \"a;b\" ; c\n", &mut long);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].no, 1);
        assert_eq!(l[1].no, 5);
        // A `;` starts a comment even inside quotes (the GECK, probe strings/03); the
        // vanilla line's unclosed string then runs to the end.
        assert_eq!(l[1].toks[3].text, "a");
        assert!(long.is_empty());
    }

    #[test]
    fn extender_tokens() {
        let t: Vec<String> = xtokens("let a[0] := b -> key + $c :: 2 != !d").into_iter().map(|t| t.text).collect();
        assert_eq!(t, ["let", "a", "[", "0", "]", ":=", "b", "->", "key", "+", "$", "c", "::", "2", "!=", "!", "d"]);
        let t = xtokens("x += 1.5, \"s\"");
        assert_eq!(t.iter().map(|t| t.kind).collect::<Vec<_>>(), [XKind::Word, XKind::Op, XKind::Num, XKind::Comma, XKind::Str]);
        let t: Vec<String> = xtokens("let SomeRef. Flag := 1").into_iter().map(|t| t.text).collect();
        assert_eq!(t, ["let", "SomeRef.Flag", ":=", "1"]);
    }

    #[test]
    fn numbers() {
        assert!(is_number("19.50") && is_number(".5") && is_number("3") && is_number("1."));
        assert!(!is_number("1.2.3") && !is_number(".") && !is_number("0x10") && !is_number("a1"));
    }

    #[test]
    fn optional_spans_keep_original_strings_sign_spacing_and_joined_references() {
        for source in ["Fn \"hé  llo\" (-1 - 5)", "SomeREF. Disable", "\"Name\".Fn, x"] {
            let (with_spans, spans) = spanned_tokens(source);
            assert_eq!(with_spans, tokens(source));
            assert_eq!(with_spans.len(), spans.len());
            let originals: Vec<String> = spans.iter().map(|s| source.chars().skip(s.start).take(s.end - s.start).collect()).collect();
            if source.starts_with("Fn") {
                assert_eq!(originals, ["Fn", "\"hé  llo\"", "(", "-", "1", "-", "5", ")"]);
            } else if source.starts_with("SomeREF") {
                assert_eq!(originals, ["SomeREF. Disable"]);
            } else {
                assert_eq!(originals, ["\"Name\".Fn", "x"]);
            }
        }
    }
}
