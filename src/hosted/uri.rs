//! T3 builds an identifier from its parts with `encodeURIComponent`. Compare
//! identifiers in exactly that form. A raw part can contain `%2F` itself.
fn plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b)
}

fn encode(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if plain(b) {
            out.push(char::from(b));
        } else {
            write!(out, "%{b:02X}").expect("write to a string");
        }
    }
    out
}

/// Accept only the canonical output of [`encode`].
pub(super) fn decode(value: &str) -> Option<String> {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        if plain(b) {
            decoded.push(b);
        } else if b == b'%' {
            let escaped = (hex(bytes.next()?)? << 4) | hex(bytes.next()?)?;
            if plain(escaped) {
                return None;
            }
            decoded.push(escaped);
        } else {
            return None;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The identifier T3 assigns to one launch on a thread.
pub(super) fn launch_id(thread: &str, ordinal: u64) -> String {
    format!("run:thread:{}:ordinal:{ordinal}", encode(thread))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_ids_match_the_host_for_raw_and_escape_like_threads() {
        for (thread, encoded) in [
            ("demo", "demo"),
            ("example-thread-01", "example-thread-01"),
            ("child:demo", "child%3Ademo"),
            ("child:demo%2F1", "child%3Ademo%252F1"),
            ("100%", "100%25"),
            ("a/b c", "a%2Fb%20c"),
            ("(it's)~*!_.-", "(it's)~*!_.-"),
            ("线程", "%E7%BA%BF%E7%A8%8B"),
        ] {
            assert_eq!(
                launch_id(thread, 1),
                format!("run:thread:{encoded}:ordinal:1")
            );
            assert_eq!(decode(encoded).as_deref(), Some(thread));
        }
        // A thread cannot imitate the ordinal of another thread.
        assert_ne!(launch_id("a:ordinal:1", 2), launch_id("a", 1));
        for bad in ["child:demo", "%3a", "%41", "%", "%E7"] {
            assert_eq!(decode(bad), None);
        }
    }
}
