//! Trivial de-obfuscation for a handful of upstream endpoint hosts and a
//! package secret, so their plaintext does not surface in code search
//! (Google / GitHub). This is NOT security — the binary decodes at runtime and
//! the values are plainly visible in memory and on the wire. It only keeps the
//! literal strings out of the checked-in source.

use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};

/// Standard alphabet, padding optional, non-zero trailing bits accepted: the
/// lenient decode the obfuscated constants were written against.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Decode a standard-base64 `&str` (padding optional, ASCII whitespace
/// ignored) to a UTF-8 `String`. Panics on malformed input — every caller
/// passes a compile-time constant covered by a round-trip test.
pub fn reveal(b64: &str) -> String {
    let clean: Vec<u8> = b64
        .bytes()
        .filter(|&c| c != b'=' && !c.is_ascii_whitespace())
        .collect();
    let out = LENIENT
        .decode(clean)
        .unwrap_or_else(|e| panic!("obf: invalid base64: {e}"));
    String::from_utf8(out).expect("obf: decoded bytes are not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_round_trips() {
        // "hi" / "man" / "hello" cover the 2/3/4-char final-group cases.
        assert_eq!(reveal("aGk="), "hi");
        assert_eq!(reveal("bWFu"), "man");
        assert_eq!(reveal("aGVsbG8="), "hello");
        // Padding is optional and whitespace is ignored.
        assert_eq!(reveal("aGk"), "hi");
        assert_eq!(reveal("aGVs bG8="), "hello");
        // Non-zero trailing bits are dropped, not rejected.
        assert_eq!(reveal("aGl"), "hi");
    }
}
