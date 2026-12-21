//! What clippy asks of the `url` crate: does `Url::parse` take a word, what is its scheme, and can it be a base (`foo::bar`
//! parses, as a scheme and an opaque path, and can't).
//!
//! This is the part of the WHATWG algorithm that decides that, not the whole of it: a host that needs more than a look
//! (an address, a name in Unicode or `xn--`, a percent sign, brackets) is [`Parsed::Unsure`], and its word is left alone.

/// How `Url::parse` answers.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Parsed {
    /// A URL, with its scheme in lowercase and whether `cannot_be_a_base` is false.
    Url {
        scheme: String,
        base: bool,
    },
    Not,
    /// Not known: the answer needs more of the algorithm than this has.
    Unsure,
}

/// The schemes that have a host and slashes, whichever way they are written.
const SPECIAL: &[&str] = &["http", "https", "ws", "wss", "ftp", "file"];

pub(super) fn parse(input: &str) -> Parsed {
    let input = input.trim_matches(|c: char| c <= ' ');
    let Some((scheme, rest)) = input.split_once(':') else { return Parsed::Not };
    let mut chars = scheme.chars();
    let is_scheme =
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !is_scheme {
        return Parsed::Not;
    }
    let scheme = scheme.to_ascii_lowercase();
    if rest.chars().any(|c| c.is_control() || !c.is_ascii()) {
        return Parsed::Unsure;
    }
    let special = SPECIAL.contains(&scheme.as_str());
    let base = special || rest.starts_with('/');
    let url = |scheme| Parsed::Url { scheme, base };
    if scheme == "file" {
        return url(scheme);
    }
    let authority = if special {
        rest.trim_start_matches(['/', '\\'])
    } else if let Some(after) = rest.strip_prefix("//") {
        after
    } else {
        return url(scheme);
    };
    let end = authority.find(if special { &['/', '\\', '?', '#'][..] } else { &['/', '?', '#'][..] }).unwrap_or(authority.len());
    match authority_is_valid(&authority[..end], special) {
        Some(true) => url(scheme),
        Some(false) => Parsed::Not,
        None => Parsed::Unsure,
    }
}

/// Whether `authority`, the part between the slashes and the path, parses; `None` when this can't tell.
fn authority_is_valid(authority: &str, special: bool) -> Option<bool> {
    let (credentials, host_and_port) = match authority.rsplit_once('@') {
        Some((_, rest)) => (true, rest),
        None => (false, authority),
    };
    if host_and_port.starts_with('[') {
        return None;
    }
    let (host, port) = match host_and_port.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_and_port, None),
    };
    if let Some(port) = port {
        if !port.chars().all(|c| c.is_ascii_digit()) {
            return Some(false);
        }
        if port.parse::<u32>().is_ok_and(|p| p > 65535) || port.len() > 9 {
            return Some(false);
        }
    }
    let has_port = port.is_some_and(|p| !p.is_empty());
    if host.is_empty() {
        return Some(!(special || credentials || has_port));
    }
    // Forbidden host code points, and for a domain the forbidden domain code points too.
    let forbidden = |c: char| matches!(c, ' ' | '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|');
    if host.chars().any(forbidden) {
        return Some(false);
    }
    if !special {
        return Some(true);
    }
    if host.contains('%') || host.split('.').any(|label| label.len() >= 4 && label[..4].eq_ignore_ascii_case("xn--")) {
        return None;
    }
    // A host whose last label is a number is an address, or an error.
    let last = host.strip_suffix('.').unwrap_or(host).rsplit('.').next().unwrap_or("");
    if last.chars().all(|c| c.is_ascii_digit()) || last.starts_with("0x") || last.starts_with("0X") {
        return None;
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::{Parsed, parse};

    fn url(scheme: &str, base: bool) -> Parsed {
        Parsed::Url { scheme: scheme.to_string(), base }
    }

    #[test]
    fn a_path_with_colons_is_a_url_that_is_no_base() {
        assert_eq!(parse("foo::bar"), url("foo", false));
        assert_eq!(parse("std::io::Error"), url("std", false));
        assert_eq!(parse("mailto:a@b.c"), url("mailto", false));
        assert_eq!(parse("foo"), Parsed::Not);
        assert_eq!(parse("1:2"), Parsed::Not);
    }

    #[test]
    fn a_url_with_a_host_is_a_base() {
        assert_eq!(parse("http://x.com/a_b"), url("http", true));
        assert_eq!(parse("HTTPS://x.com"), url("https", true));
        assert_eq!(parse("http:x.com"), url("http", true));
        assert_eq!(parse("foo://bar_baz"), url("foo", true));
        assert_eq!(parse("a:/b"), url("a", true));
        assert_eq!(parse("foo:///b"), url("foo", true));
    }

    #[test]
    fn a_host_or_a_port_that_is_wrong_makes_no_url() {
        assert_eq!(parse("http://"), Parsed::Not);
        assert_eq!(parse("http:"), Parsed::Not);
        assert_eq!(parse("http://x.com:port"), Parsed::Not);
        assert_eq!(parse("http://x.com:99999"), Parsed::Not);
        assert_eq!(parse("foo://a:b"), Parsed::Not);
        assert_eq!(parse("foo://:80"), Parsed::Not);
        assert_eq!(parse("http://a^b"), Parsed::Not);
    }

    #[test]
    fn what_needs_more_of_the_algorithm_is_unsure() {
        assert_eq!(parse("http://1.2.3.4.5"), Parsed::Unsure);
        assert_eq!(parse("http://[::1]/"), Parsed::Unsure);
        assert_eq!(parse("http://b%C3.com"), Parsed::Unsure);
        assert_eq!(parse("http://caf\u{e9}.com"), Parsed::Unsure);
    }
}
