//! `too_many_lines`: a function's body has more lines of code than the threshold (clippy's `functions/too_many_lines.rs`).

use super::Sink;
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::SyntaxNode;
use ra_ap_syntax::ast::{self, AstNode};

/// Run the lint on a function `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    let Some(body) = f.body() else { return };
    // A function that an attribute macro rewrites has a body that clippy takes for the macro's (`#[tokio::test]` and the like).
    if super::complexity::has_attribute_macro(node) {
        return;
    }
    let threshold = config.too_many_lines_threshold;
    // A line of code has a character and a line break, but the last: a body that is shorter than that has no finding, and
    // most have not. The threshold may be too big for the arithmetic.
    let len = u64::from(u32::from(body.syntax().text_range().len()));
    if len / 2 < threshold {
        return;
    }
    // An `async fn`'s body is the compiler's closure around the block, which isn't a block: its braces are lines of code.
    // The text comes from the green tree: `text()` makes a cursor for every token, 0.19 s of the 2.5 s that a debug build
    // took on a body of 16,000 lines (tests/roots.rs, `a_flat_file_is_checked_however_long_it_is`; an M-series Mac,
    // 2026-12-21, macOS `sample`), and 0.03 s this way.
    let count = lines_of_code(&body.syntax().green().to_string(), f.async_token().is_none());
    if count > threshold {
        sink(Lint::TooManyLines, node, head_start(node), format!("this function has too many lines ({count}/{threshold})").into());
    }
}

/// How many lines of `src`, the text of a function's body, have code in them: not blank, and not comments alone. With
/// `block`, the body is a block whose braces aren't counted. It is clippy's loop, so what is in a string is
/// read as it is written.
fn lines_of_code(src: &str, block: bool) -> u64 {
    let mut in_comment = false;
    let mut count = 0;
    let src = if block && src.starts_with('{') && src.ends_with('}') { &src[1..src.len() - 1] } else { src };
    for mut line in crate::work::counted(src.trim().lines()) {
        let mut code_in_line = false;
        loop {
            line = line.trim_start();
            if line.is_empty() {
                break;
            }
            if in_comment {
                if let Some(i) = line.find("*/") {
                    line = &line[i + 2..];
                    in_comment = false;
                    continue;
                }
            } else {
                let multi_idx = line.find("/*").unwrap_or(line.len());
                let single_idx = line.find("//").unwrap_or(line.len());
                code_in_line |= multi_idx > 0 && single_idx > 0;
                // Implies multi_idx is below line.len()
                if multi_idx < single_idx {
                    line = &line[multi_idx + 2..];
                    in_comment = true;
                    continue;
                }
            }
            break;
        }
        if code_in_line {
            count += 1;
        }
    }
    count
}
