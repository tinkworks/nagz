//! A format string as rustc reads it for `format_args!`: its text and its placeholders, each with the argument it takes.
//!
//! Ported from `rustc_parse_format` and `make_format_args` (1.100.1), as far as the lints on `print!` and `write!`
//! need. A string that rustc refuses (a brace that isn't closed, an unknown trait) is none: the code doesn't compile.

use std::ops::Range;

/// Where a placeholder takes its argument from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Position {
    /// The argument at this index: `{}` takes the next one, `{1}` the second.
    Index(usize),
    /// The argument of this name: `{name}`.
    Name(String),
}

/// One `{..}` of a format string.
#[derive(Debug)]
pub(super) struct Hole {
    pub(super) argument: Position,
    /// The `Display` trait and no option: `{}`, `{0}`, `{name}`, `{:}`. These are the placeholders that a literal could
    /// have been written in.
    pub(super) plain: bool,
    /// Where it is, with its braces, in characters.
    pub(super) at: Range<usize>,
    /// Where the index is that it says: the `1` of `{1}`.
    pub(super) number: Option<Range<usize>>,
    /// Its precision is an argument of its own, before the value: `{:.*}`.
    pub(super) star: bool,
    /// Its width or its precision is the argument at an index: `{:1$}`.
    pub(super) counted: bool,
    /// The `Debug` trait: `{:?}`, `{:#?}`, `{:x?}`.
    pub(super) debug: bool,
    /// The `Pointer` trait: `{:p}`, `{:#p}`.
    pub(super) pointer: bool,
}

#[derive(Debug)]
pub(super) enum Piece {
    /// Text between the placeholders, the doubled braces as one.
    Text(String),
    Hole(Hole),
}

/// A format string that rustc refuses.
struct Refused;

/// The pieces of a format string. Adjacent text is one piece, as rustc has it.
pub(super) fn parse(input: &str) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    pieces(input, &mut out).ok().map(|()| out)
}

/// Where the placeholders of `input` start, in characters, up to the first thing that rustc refuses, and where that is, if there is one: how
/// far the parser came, which is in what it refuses or right after it.
pub(in crate::syntax) fn holes(input: &str) -> (Vec<usize>, Option<usize>) {
    let mut out = Vec::new();
    let refused = pieces(input, &mut out).err().map(|Stopped(at)| at);
    let starts = out.into_iter().filter_map(|piece| match piece {
        Piece::Hole(hole) => Some(hole.at.start),
        Piece::Text(_) => None,
    });
    (starts.collect(), refused)
}

/// Where the parser was when it refused the string.
struct Stopped(usize);

fn pieces(input: &str, out: &mut Vec<Piece>) -> Result<(), Stopped> {
    let mut parser =
        Parser { chars: input.chars().collect(), at: 0, next_argument: 0, star: false, counted: false, debug: false, pointer: false };
    let text = |out: &mut Vec<Piece>, more: &str| match out.last_mut() {
        Some(Piece::Text(last)) => last.push_str(more),
        _ => out.push(Piece::Text(more.to_string())),
    };
    while let Some(c) = parser.peek() {
        match c {
            '{' => {
                parser.at += 1;
                if parser.consume('{') {
                    text(out, "{");
                } else {
                    let start = parser.at - 1;
                    let mut hole = parser.argument().map_err(|Refused| Stopped(parser.at))?;
                    parser.skip_space();
                    if !parser.consume('}') {
                        return Err(Stopped(parser.at));
                    }
                    hole.at = start..parser.at;
                    out.push(Piece::Hole(hole));
                }
            }
            '}' => {
                parser.at += 1;
                if !parser.consume('}') {
                    return Err(Stopped(parser.at));
                }
                text(out, "}");
            }
            _ => {
                let start = parser.at;
                while parser.peek().is_some_and(|c| c != '{' && c != '}') {
                    parser.at += 1;
                }
                let run: String = parser.chars[start..parser.at].iter().collect();
                text(out, &run);
            }
        }
    }
    Ok(())
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    /// The index that the next `{}` takes.
    next_argument: usize,
    /// Of the placeholder that is read: [`Hole::star`] and [`Hole::counted`].
    star: bool,
    counted: bool,
    /// Of the same: [`Hole::debug`] and [`Hole::pointer`].
    debug: bool,
    pointer: bool,
}

/// A name's first character: an identifier's, as far as `char` knows it.
fn is_id_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_ahead(&self) -> Option<char> {
        self.chars.get(self.at + 1).copied()
    }

    fn consume(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        self.at += usize::from(found);
        found
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    /// An identifier, or nothing. `_` alone isn't a name.
    fn word(&mut self) -> Result<String, Refused> {
        if !self.peek().is_some_and(is_id_start) {
            return Ok(String::new());
        }
        let start = self.at;
        while self.peek().is_some_and(|c| c == '_' || c.is_alphanumeric()) {
            self.at += 1;
        }
        let word: String = self.chars[start..self.at].iter().collect();
        if word == "_" { Err(Refused) } else { Ok(word) }
    }

    /// A number that fits in a `u16`: none when there is no digit, and refused when it doesn't fit.
    fn integer(&mut self) -> Result<Option<usize>, Refused> {
        let mut value: u16 = 0;
        let mut found = false;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
            self.at += 1;
            value = value.checked_mul(10).and_then(|v| v.checked_add(u16::try_from(digit).ok()?)).ok_or(Refused)?;
            found = true;
        }
        Ok(found.then_some(usize::from(value)))
    }

    /// What is inside the braces.
    fn argument(&mut self) -> Result<Hole, Refused> {
        (self.star, self.counted, self.debug, self.pointer) = (false, false, false, false);
        let start = self.at;
        let position = self.position()?;
        let number = matches!(position, Some(Position::Index(_))).then_some(start..self.at);
        self.skip_space();
        let (plain, display) = self.format()?;
        // Resolved after the spec, so that `{:.*}` takes the precision before the value.
        let argument = position.unwrap_or_else(|| {
            let index = self.next_argument;
            self.next_argument += 1;
            Position::Index(index)
        });
        Ok(Hole {
            argument,
            plain: plain && display,
            at: 0..0,
            number,
            star: self.star,
            counted: self.counted,
            debug: self.debug,
            pointer: self.pointer,
        })
    }

    /// The argument's index or name, which is none when it takes the next one.
    fn position(&mut self) -> Result<Option<Position>, Refused> {
        if let Some(index) = self.integer()? {
            return Ok(Some(Position::Index(index)));
        }
        if self.peek().is_some_and(is_id_start) {
            let word = self.word()?;
            // `r#name` is refused.
            if word == "r" && self.peek() == Some('#') && self.peek_ahead().is_some_and(is_id_start) {
                return Err(Refused);
            }
            return Ok(Some(Position::Name(word)));
        }
        Ok(None)
    }

    /// The options after the `:`: whether there is none (a `.` alone is none), and whether the trait is `Display`.
    fn format(&mut self) -> Result<(bool, bool), Refused> {
        if !self.consume(':') {
            return Ok((true, true));
        }
        let mut plain = true;
        // A fill character, which an alignment follows.
        if self.peek().is_some() && matches!(self.peek_ahead(), Some('>' | '<' | '^')) {
            self.at += 1;
            plain = false;
        }
        for align in ['<', '>', '^'] {
            plain &= !self.consume(align);
        }
        plain &= !(self.consume('+') || self.consume('-'));
        plain &= !self.consume('#');
        let mut have_width = false;
        if self.consume('0') {
            // `0$` is a width.
            have_width = self.consume('$');
            self.counted |= have_width;
            plain = false;
        }
        if !have_width {
            plain &= !self.count()?;
        }
        if self.consume('.') {
            if self.consume('*') {
                self.next_argument += 1;
                self.star = true;
                plain = false;
            } else {
                plain &= !self.count()?;
            }
        }
        let display = if self.consume('x') || self.consume('X') {
            // `x?` and `X?` are Debug's.
            self.debug = self.consume('?');
            false
        } else if self.consume('?') {
            // `?#`, `?x` and `?X` are refused.
            if matches!(self.peek(), Some('#' | 'x' | 'X')) {
                return Err(Refused);
            }
            self.debug = true;
            false
        } else {
            let word = self.word()?;
            if !word.is_empty() && !matches!(word.as_str(), "e" | "E" | "o" | "p" | "b") {
                return Err(Refused);
            }
            self.pointer = word == "p";
            word.is_empty()
        };
        Ok((plain, display))
    }

    /// Is there a width or a precision here: a number, `n$` or `name$`?
    fn count(&mut self) -> Result<bool, Refused> {
        if self.integer()?.is_some() {
            self.counted |= self.consume('$');
            return Ok(true);
        }
        let start = self.at;
        let word = self.word()?;
        if !word.is_empty() && self.consume('$') {
            return Ok(true);
        }
        self.at = start;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::{Piece, Position, holes, parse};

    /// The pieces as `text` and `{index or name, plain}`.
    fn shape(input: &str) -> Option<String> {
        let pieces = parse(input)?;
        Some(
            pieces
                .iter()
                .map(|p| match p {
                    Piece::Text(t) => t.clone(),
                    Piece::Hole(h) => {
                        let at = match &h.argument {
                            Position::Index(i) => i.to_string(),
                            Position::Name(n) => n.clone(),
                        };
                        format!("<{at}{}>", if h.plain { "" } else { "!" })
                    }
                })
                .collect(),
        )
    }

    #[test]
    fn placeholders_take_the_arguments_that_rustc_gives_them() {
        for (input, want) in [
            ("a{}b{}", "a<0>b<1>"),
            ("{1}{}{0}", "<1><0><0>"),
            ("{name} {0}", "<name> <0>"),
            ("{{}} {{{}}}", "{} {<0>}"),
            ("{:?} {:#} {:>5} {:x}", "<0!> <1!> <2!> <3!>"),
            ("{:.*} {}", "<1!> <2>"),
            ("{:.} {:}", "<0> <1>"),
            ("{ } {1 } {a }", "<0> <1> <a>"),
            ("{:w$} {:.p$} {:1$}", "<0!> <1!> <2!>"),
            ("{:0} {:0$}", "<0!> <1!>"),
            ("{:<}{:^}{:+}{:e}", "<0!><1!><2!><3!>"),
            ("é{}é", "é<0>é"),
        ] {
            assert_eq!(shape(input).as_deref(), Some(want), "{input}");
        }
    }

    #[test]
    fn the_placeholders_before_an_error_are_there() {
        assert_eq!(holes("é{a} {{ {b:?}"), (vec![1, 8], None));
        assert_eq!(holes("{a} {"), (vec![0], Some(5)));
        assert_eq!(holes("{a} } {b}"), (vec![0], Some(5)));
    }

    #[test]
    fn a_string_that_rustc_refuses_has_no_pieces() {
        for input in ["{", "}", "{:z}", "{:?x}", "{r#a}", "{_}", "{99999}", "{:99999}", "{:$}", "{a b}", "{ 1 }", "{ a }"] {
            assert!(parse(input).is_none(), "{input}");
        }
    }
}
