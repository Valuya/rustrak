//! Sensitive values in free text and under telling keys, found as Relay's
//! default data scrubbing finds them (`relay-pii`: `@creditcard`, `@usssn`,
//! `@pemkey`, `@urlauth`, `@bearer`, `@password`, and `@ip` when the
//! project removes addresses), and replaced with `[Filtered]`.
//!
//! Hand-written scanners over bytes, no regex: they run on every string of
//! every replay recording, so each first checks the one thing a match needs
//! and returns the text untouched, unallocated, when it is not there. Every
//! match starts and ends on an ASCII byte, so slicing at its bounds keeps
//! the text UTF-8; a non-ASCII byte counts as a separator, which scrubs
//! rather than spares a number next to one.

use std::borrow::Cow;
use std::net::{Ipv4Addr, Ipv6Addr};

/// What a scrubbed value becomes: Relay's `:filter` redaction.
pub const FILTERED: &str = "[Filtered]";

/// Parts of a key whose value is a secret whatever it holds: Relay's
/// `@password` key pattern (Sentry's legacy sensitive fields), matched
/// anywhere in the key once it is lowercased and stripped of `-`, `_` and
/// `.`, so `X-Auth-Token` and `data-api-key` match too.
const SECRET_KEY_PARTS: [&str; 11] = [
    "password",
    "passwd",
    "secret",
    "apikey",
    "auth",
    "credentials",
    "mysqlpwd",
    "privatekey",
    "token",
    "bearer",
    "cookie",
];

/// Whether a value under `key` is a secret whatever it holds.
pub fn is_secret_key(key: &str) -> bool {
    // Keys are short; most hold none of these letters, so look before
    // normalising.
    if key.len() > 128 {
        return false;
    }
    let normalised: String = key
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    SECRET_KEY_PARTS
        .iter()
        .any(|part| normalised.contains(part))
}

/// What to look for besides the defaults.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rules {
    /// IPv4 and IPv6 addresses (the project's "Prevent Storing of IP
    /// Addresses").
    pub ips: bool,
}

/// `text` with every sensitive value in it replaced with [`FILTERED`].
pub fn scrub_text(text: &str, rules: Rules) -> Cow<'_, str> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let has_digit = bytes.iter().any(u8::is_ascii_digit);
    if has_digit {
        cards(bytes, &mut spans);
        ssns(bytes, &mut spans);
        if rules.ips {
            ips(text, &mut spans);
        }
    }
    pem_keys(text, &mut spans);
    url_auth(bytes, &mut spans);
    bearer(bytes, &mut spans);
    replace(text, spans)
}

/// `text` with each span replaced; overlapping spans merge.
fn replace(text: &str, mut spans: Vec<(usize, usize)>) -> Cow<'_, str> {
    if spans.is_empty() {
        return Cow::Borrowed(text);
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in spans {
        if end <= at {
            continue;
        }
        let start = start.max(at);
        out.push_str(&text[at..start]);
        out.push_str(FILTERED);
        at = end;
    }
    out.push_str(&text[at..]);
    Cow::Owned(out)
}

/// A byte that can sit inside a word or a number: a match needs something
/// else on each side.
fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

fn bounded(bytes: &[u8], start: usize, end: usize) -> bool {
    (start == 0 || !word(bytes[start - 1])) && (end == bytes.len() || !word(bytes[end]))
}

/// Card numbers: 13 to 19 digits, single spaces or dashes allowed between
/// groups of them, starting as card networks do (2 to 6) and passing the
/// Luhn check. Every group but the last has 4 digits or more, as cards are
/// written: coordinates of a drawing, in twos and threes, pass Luhn one time
/// in ten.
fn cards(bytes: &[u8], spans: &mut Vec<(usize, usize)>) {
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() || (i > 0 && word(bytes[i - 1])) {
            i += 1;
            continue;
        }
        let start = i;
        let first_end = digits_end(bytes, start);
        // The longest run of whole groups that is a card: the next number
        // in the text may be another one, or nothing to do with it.
        let mut card = None;
        let mut digits = Vec::with_capacity(19);
        let mut group = start;
        loop {
            let end = digits_end(bytes, group);
            if digits.len() + (end - group) > 19 {
                break;
            }
            digits.extend(bytes[group..end].iter().map(|b| b - b'0'));
            if digits.len() >= 13
                && (2..=6).contains(&digits[0])
                && bounded(bytes, start, end)
                && luhn(&digits)
            {
                card = Some(end);
            }
            let next = end + 1;
            if end - group < 4
                || !matches!(bytes.get(end), Some(b' ' | b'-'))
                || !bytes.get(next).is_some_and(u8::is_ascii_digit)
            {
                break;
            }
            group = next;
        }
        if let Some(end) = card {
            spans.push((start, end));
        }
        // Without one, a card may still start at the next group.
        i = card.unwrap_or(first_end);
    }
}

/// Where the digits that start at `start` end.
fn digits_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|b| !b.is_ascii_digit())
        .map_or(bytes.len(), |length| start + length)
}

fn luhn(digits: &[u8]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            let d = u32::from(d);
            if i % 2 == 1 {
                let doubled = d * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// US social security numbers, `ddd-dd-dddd`, without the ranges never
/// issued (area 000, 666 or 9xx, group 00, serial 0000).
fn ssns(bytes: &[u8], spans: &mut Vec<(usize, usize)>) {
    const SHAPE: &[u8; 11] = b"ddd-dd-dddd";
    if bytes.len() < SHAPE.len() {
        return;
    }
    for start in 0..=bytes.len() - SHAPE.len() {
        let end = start + SHAPE.len();
        let candidate = &bytes[start..end];
        let shaped = candidate.iter().zip(SHAPE).all(|(b, s)| match s {
            b'd' => b.is_ascii_digit(),
            _ => b == s,
        });
        if !shaped || !bounded(bytes, start, end) {
            continue;
        }
        let area = &candidate[0..3];
        if area == b"000" || area == b"666" || area[0] == b'9' {
            continue;
        }
        if &candidate[4..6] == b"00" || &candidate[7..11] == b"0000" {
            continue;
        }
        spans.push((start, end));
    }
}

/// The body of a PEM private key, between its `BEGIN` and `END` lines.
fn pem_keys(text: &str, spans: &mut Vec<(usize, usize)>) {
    const BEGIN: &str = "-----BEGIN ";
    const TAIL: &str = "PRIVATE KEY-----";
    let mut from = 0;
    while let Some(found) = text[from..].find(BEGIN) {
        let begin = from + found;
        let Some(tail) = text[begin..].find(TAIL) else {
            return;
        };
        let body = begin + tail + TAIL.len();
        // The label is a line: no newline between BEGIN and its tail.
        if text[begin..body].contains('\n') {
            from = begin + BEGIN.len();
            continue;
        }
        let end = text[body..]
            .find("-----END ")
            .map_or(text.len(), |e| body + e);
        if end > body {
            spans.push((body, end));
        }
        from = end;
    }
}

/// The `user:password` of a URL (`https://user:password@host`). A user
/// with no password (`ssh://git@host`) is kept.
fn url_auth(bytes: &[u8], spans: &mut Vec<(usize, usize)>) {
    let mut from = 0;
    while let Some(found) = find(&bytes[from..], b"://") {
        let start = from + found + 3;
        let authority_end = bytes[start..]
            .iter()
            .position(|b| {
                matches!(b, b'/' | b'?' | b'#' | b'"' | b'\'' | b'<' | b'>')
                    || b.is_ascii_whitespace()
            })
            .map_or(bytes.len(), |p| start + p);
        let authority = &bytes[start..authority_end];
        if let Some(at) = authority.iter().rposition(|&b| b == b'@')
            && authority[..at].contains(&b':')
        {
            spans.push((start, start + at));
        }
        from = start;
    }
}

/// The token after `Bearer ` (an `Authorization` header copied into text).
fn bearer(bytes: &[u8], spans: &mut Vec<(usize, usize)>) {
    const WORD: &[u8] = b"bearer";
    if bytes.len() <= WORD.len() {
        return;
    }
    let mut i = 0;
    while i + WORD.len() < bytes.len() {
        let is_word =
            bytes[i..i + WORD.len()].eq_ignore_ascii_case(WORD) && (i == 0 || !word(bytes[i - 1]));
        if !is_word {
            i += 1;
            continue;
        }
        let mut j = i + WORD.len();
        let gap = j;
        while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
            j += 1;
        }
        let token = j;
        while j < bytes.len()
            && (bytes[j].is_ascii_alphanumeric()
                || matches!(bytes[j], b'-' | b'.' | b'_' | b'~' | b'+' | b'/'))
        {
            j += 1;
        }
        while j < bytes.len() && bytes[j] == b'=' {
            j += 1;
        }
        // A real token is long; "bearer of bad news" is not one.
        if token > gap && j - token >= 8 {
            spans.push((token, j));
        }
        i = j.max(i + 1);
    }
}

/// IPv4 and IPv6 addresses standing alone: a run of hex digits, `.` and
/// `:` with no letter or digit on either side, that parses as an address
/// once its port and the punctuation after it are left out.
fn ips(text: &str, spans: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    let part = |b: u8| b.is_ascii_hexdigit() || b == b'.' || b == b':';
    let mut i = 0;
    while i < bytes.len() {
        if !part(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && part(bytes[i]) {
            i += 1;
        }
        if bounded(bytes, start, i)
            && let Some(length) = address(&text[start..i])
        {
            spans.push((start, start + length));
        }
    }
}

/// How much of `run`, from its start, is an address. An IPv6 address needs
/// two colons and a digit, so `::before` in a style sheet or `std::vec` in
/// text stay as they are.
fn address(run: &str) -> Option<usize> {
    // A sentence's full stop is not part of the address.
    let run = run.trim_end_matches('.');
    let v4 = run.split(':').next().unwrap_or_default();
    if v4.parse::<Ipv4Addr>().is_ok() {
        return Some(v4.len());
    }
    // `2001:db8::` ends in colons of its own; `2001:db8::1:` does not.
    [run, run.strip_suffix(':').unwrap_or(run)]
        .into_iter()
        .find(|v6| v6.bytes().any(|b| b.is_ascii_digit()) && v6.parse::<Ipv6Addr>().is_ok())
        .map(str::len)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrub(text: &str) -> String {
        scrub_text(text, Rules::default()).into_owned()
    }

    fn scrub_ips(text: &str) -> String {
        scrub_text(text, Rules { ips: true }).into_owned()
    }

    #[test]
    fn text_with_nothing_sensitive_is_not_copied() {
        let text = "Add to cart (3 items, total 129.90 EUR) on 2025-12-01";
        assert!(matches!(
            scrub_text(text, Rules { ips: true }),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn card_numbers_are_filtered_when_they_pass_luhn() {
        assert_eq!(scrub("card 4111 1111 1111 1111 ok"), "card [Filtered] ok");
        assert_eq!(scrub("4111-1111-1111-1111"), "[Filtered]");
        assert_eq!(scrub("amex 378282246310005."), "amex [Filtered].");
        // One digit off: not a card.
        assert_eq!(scrub("4111 1111 1111 1112"), "4111 1111 1111 1112");
        // An order id of the same length that no network issues.
        assert_eq!(scrub("order 1234567890123456"), "order 1234567890123456");
        // Part of a longer number or a word.
        assert_eq!(scrub("x4111111111111111"), "x4111111111111111");
        assert_eq!(scrub("41111111111111110000"), "41111111111111110000");
    }

    #[test]
    fn a_card_number_is_filtered_whatever_number_is_next_to_it() {
        assert_eq!(
            scrub("4111111111111111 5555555555554444"),
            "[Filtered] [Filtered]"
        );
        assert_eq!(
            scrub("4111 1111 1111 1111 5555 5555 5555 4444"),
            "[Filtered] [Filtered]"
        );
        assert_eq!(scrub("4111111111111111 12/27"), "[Filtered] 12/27");
        assert_eq!(scrub("qty 42 4111111111111111"), "qty 42 [Filtered]");
        assert_eq!(scrub("2025 4111111111111111"), "2025 [Filtered]");
    }

    #[test]
    fn coordinates_are_not_a_card_number() {
        // 16 digits that pass Luhn, in groups no card is written in.
        let path = "41 11 11 11 11 11 11 11";
        assert_eq!(scrub(path), path);
        assert_eq!(scrub("411-111-111-111-1111"), "411-111-111-111-1111");
    }

    #[test]
    fn social_security_numbers_are_filtered_unless_never_issued() {
        assert_eq!(scrub("SSN: 123-45-6789"), "SSN: [Filtered]");
        assert_eq!(
            scrub("000-12-3456 666-12-3456 900-12-3456"),
            "000-12-3456 666-12-3456 900-12-3456"
        );
        assert_eq!(scrub("123-00-6789 123-45-0000"), "123-00-6789 123-45-0000");
        assert_eq!(scrub("call 0123-45-67890"), "call 0123-45-67890");
    }

    #[test]
    fn a_private_key_keeps_its_armour_and_loses_its_body() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nIBAAK\n-----END RSA PRIVATE KEY-----";
        assert_eq!(
            scrub(pem),
            "-----BEGIN RSA PRIVATE KEY-----[Filtered]-----END RSA PRIVATE KEY-----"
        );
        let public = "-----BEGIN PUBLIC KEY-----\nMIIB\n-----END PUBLIC KEY-----";
        assert_eq!(scrub(public), public);
    }

    #[test]
    fn a_password_in_a_url_is_filtered_and_a_bare_user_kept() {
        assert_eq!(
            scrub("fetch https://ada:hunter2@api.example.com/v1?q=1"),
            "fetch https://[Filtered]@api.example.com/v1?q=1"
        );
        assert_eq!(
            scrub("ssh://git@example.com/repo"),
            "ssh://git@example.com/repo"
        );
        assert_eq!(
            scrub("https://example.com/@ada:profile"),
            "https://example.com/@ada:profile"
        );
    }

    #[test]
    fn a_bearer_token_is_filtered_and_the_word_kept() {
        assert_eq!(
            scrub("Authorization: Bearer eyJhbGciOi.payload.sig_x-1="),
            "Authorization: Bearer [Filtered]"
        );
        assert_eq!(scrub("the bearer of bad news"), "the bearer of bad news");
    }

    #[test]
    fn addresses_are_filtered_only_when_the_project_asks() {
        let text = "from 203.0.113.9 and 2001:db8::1.";
        assert_eq!(scrub(text), text);
        assert_eq!(scrub_ips(text), "from [Filtered] and [Filtered].");
        // Not addresses.
        for text in [
            "a::before { color: #fff }",
            "std::vec::Vec",
            "version 1.2.3",
            "999.1.1.1",
            "v1.2.3.4b",
            "12:30:45",
        ] {
            assert_eq!(scrub_ips(text), text);
        }
    }

    #[test]
    fn an_address_is_filtered_with_a_port_or_a_trailing_compression() {
        for (text, expected) in [
            (
                "http://203.0.113.9:8080/orders",
                "http://[Filtered]:8080/orders",
            ),
            ("203.0.113.9:8080", "[Filtered]:8080"),
            ("peer 203.0.113.9: refused", "peer [Filtered]: refused"),
            ("http://[2001:db8::1]:8080/", "http://[[Filtered]]:8080/"),
            ("net 2001:db8:: up", "net [Filtered] up"),
            ("net 2001:db8::.", "net [Filtered]."),
            ("from 2001:db8::1: refused", "from [Filtered]: refused"),
        ] {
            assert_eq!(scrub_ips(text), expected);
        }
        for text in ["1.2.3:80", "999.1.1.1:80", "10:20:30:", "app.js:10:20"] {
            assert_eq!(scrub_ips(text), text);
        }
    }

    #[test]
    fn non_ascii_text_stays_valid() {
        assert_eq!(scrub("Café № 4111111111111111 ✓"), "Café № [Filtered] ✓");
    }

    #[test]
    fn keys_that_name_a_secret() {
        for key in [
            "password",
            "X-Auth-Token",
            "data-api-key",
            "Cookie",
            "client_secret",
            "private_key",
        ] {
            assert!(is_secret_key(key), "{key}");
        }
        for key in [
            "textContent",
            "tagName",
            "attributes",
            "href",
            "type",
            "id",
            "value",
            "autocomplete",
        ] {
            assert!(!is_secret_key(key), "{key}");
        }
    }
}
