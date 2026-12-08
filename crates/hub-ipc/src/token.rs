//! The per-run bridge token (SECURITY.md §3, ADR-0025).

use std::fmt;

/// 256 bits from the OS random source, carried as 64 lowercase hex characters.
///
/// `Debug` and `Display` never print the value: a token that ends up in a log
/// line is a token anyone with the log can use.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    pub const HEX_LEN: usize = 64;

    /// A fresh token for this hub run.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)?;
        let mut hex = String::with_capacity(Self::HEX_LEN);
        for byte in bytes {
            hex.push(char::from(b"0123456789abcdef"[usize::from(byte >> 4)]));
            hex.push(char::from(b"0123456789abcdef"[usize::from(byte & 0x0f)]));
        }
        Ok(Self(hex))
    }

    /// Accept a token read from the descriptor or a hello. Only the shape is
    /// checked here; whether it is the *right* token is [`Token::matches`].
    pub fn parse(value: &str) -> Option<Self> {
        let well_formed = value.len() == Self::HEX_LEN
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        well_formed.then(|| Self(value.to_owned()))
    }

    /// The raw value, for the two places that must write it: the descriptor and
    /// the hello. Nothing else should call this.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Constant-time comparison against an untrusted candidate. The length is
    /// public (it is fixed), so only the content comparison has to avoid an
    /// early exit.
    pub fn matches(&self, candidate: &str) -> bool {
        let (a, b) = (self.0.as_bytes(), candidate.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_are_well_formed_and_distinct() {
        let a = Token::generate().unwrap();
        let b = Token::generate().unwrap();
        assert!(Token::parse(a.expose()).is_some());
        assert_ne!(a, b);
    }

    #[test]
    fn matching_is_exact() {
        let t = Token::generate().unwrap();
        assert!(t.matches(t.expose()));
        assert!(!t.matches(""));
        assert!(!t.matches(&t.expose()[1..]));
        let mut flipped = t.expose().to_owned();
        let last = if flipped.ends_with('0') { "1" } else { "0" };
        flipped.replace_range(63.., last);
        assert!(!t.matches(&flipped));
    }

    #[test]
    fn never_printed() {
        let t = Token::generate().unwrap();
        assert!(!format!("{t:?}").contains(t.expose()));
        assert!(!format!("{t}").contains(t.expose()));
    }

    #[test]
    fn parse_rejects_wrong_shapes() {
        assert!(Token::parse("").is_none());
        assert!(Token::parse(&"A".repeat(64)).is_none(), "upper case");
        assert!(Token::parse(&"a".repeat(63)).is_none());
        assert!(Token::parse(&"g".repeat(64)).is_none());
    }
}
