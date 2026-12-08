//! ADR-0007: how downstream capability names are republished.
//!
//! `{alias}_{original}`, clamped to the protocol's length limit, and never
//! recovered by splitting: the aggregator keeps a map from exposed name back to
//! the original, built at discovery.

/// Longest tool name the MCP specification allows.
pub const MAX_NAME_LEN: usize = 128;

/// Prefix reserved for the hub's own meta tools (ADR-0007).
pub const HUB_PREFIX: &str = "hub_";

/// Alias values a user may not take, because they would collide with the hub's
/// own tools once prefixed.
pub const RESERVED_ALIASES: &[&str] = &["hub"];

/// Why an alias was rejected. The messages are user-facing: they are what the
/// UI shows next to the field, so they say what to do, not what went wrong
/// internally (`.agents/FRONTEND.md`).
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AliasError {
    #[error("an alias cannot be empty")]
    Empty,
    #[error("an alias can be at most 31 characters long")]
    TooLong,
    #[error("this alias is reserved for the hub's own tools")]
    Reserved,
    #[error("an alias can only contain a-z, 0-9 and '-'; found {0:?}")]
    InvalidCharacter(char),
    #[error("an alias must start with a letter or a digit; found {0:?}")]
    InvalidStart(char),
}

/// Validate a server alias against the rule in `.agents/DATA-MODEL.md` §7:
/// `^[a-z0-9][a-z0-9-]{0,30}$`, and not a reserved word.
pub fn validate_alias(alias: &str) -> Result<(), AliasError> {
    if alias.is_empty() {
        return Err(AliasError::Empty);
    }
    if alias.len() > 31 {
        return Err(AliasError::TooLong);
    }
    if RESERVED_ALIASES.contains(&alias) {
        return Err(AliasError::Reserved);
    }

    let mut chars = alias.chars();
    let first = chars.next().expect("checked non-empty above");
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(AliasError::InvalidStart(first));
    }
    for c in chars {
        if !c.is_ascii_lowercase() && !c.is_ascii_digit() && c != '-' {
            return Err(AliasError::InvalidCharacter(c));
        }
    }
    Ok(())
}

/// Build the name a downstream capability is republished under (ADR-0007):
/// `{alias}_{original}`, clamped to [`MAX_NAME_LEN`].
///
/// On overflow the middle of the original is elided and a short hash of the
/// *full* original is appended, so the result stays stable across restarts and
/// cannot collide with a different original that happens to share a prefix.
pub fn exposed_name(alias: &str, original: &str) -> String {
    let candidate = format!("{alias}_{original}");
    if candidate.len() <= MAX_NAME_LEN {
        return candidate;
    }

    let suffix = short_hash(original);
    // alias + '_' + kept + '_' + 4-char hash
    let budget = MAX_NAME_LEN
        .saturating_sub(alias.len())
        .saturating_sub(2)
        .saturating_sub(suffix.len());
    // The budget is in bytes, the protocol's limit is in bytes, so keep whole
    // characters while they fit — counting chars would overshoot on non-ASCII.
    let mut kept = String::with_capacity(budget);
    for c in original.chars() {
        if kept.len() + c.len_utf8() > budget {
            break;
        }
        kept.push(c);
    }
    format!("{alias}_{kept}_{suffix}")
}

/// Whether a name a downstream server reported is one the hub will republish.
///
/// The MCP specification allows 1–128 characters from `A–Z a–z 0–9 _ - .`.
/// Downstream is untrusted (AGENTS.md §3): a name outside that set could carry
/// control characters or look-alikes into the client's tool list, so such a
/// tool is not exposed at all rather than "cleaned up" into something else.
pub fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Four lowercase hex characters derived from the whole input. Not a security
/// primitive: it only has to be stable and well spread for de-duplication.
fn short_hash(input: &str) -> String {
    // FNV-1a, 32-bit.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in input.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{:04x}", hash & 0xffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_aliases() {
        assert!(validate_alias("sap-dev").is_ok());
        assert!(validate_alias("a").is_ok());
        assert!(validate_alias("0").is_ok());
    }

    #[test]
    fn rejects_the_reserved_hub_alias() {
        // Would produce hub_* names colliding with the hub's own meta tools.
        assert_eq!(validate_alias("hub"), Err(AliasError::Reserved));
    }

    #[test]
    fn rejects_bad_shapes() {
        assert_eq!(validate_alias(""), Err(AliasError::Empty));
        assert_eq!(validate_alias("-lead"), Err(AliasError::InvalidStart('-')));
        assert_eq!(validate_alias("Upper"), Err(AliasError::InvalidStart('U')));
        assert_eq!(
            validate_alias("has_underscore"),
            Err(AliasError::InvalidCharacter('_'))
        );
        assert_eq!(validate_alias(&"a".repeat(32)), Err(AliasError::TooLong));
    }

    #[test]
    fn short_names_pass_through_unchanged() {
        assert_eq!(exposed_name("sap-dev", "GetTable"), "sap-dev_GetTable");
    }

    #[test]
    fn original_names_may_contain_underscores() {
        // Routing must not recover the original by splitting on '_'.
        assert_eq!(exposed_name("x", "a_b_c"), "x_a_b_c");
    }

    #[test]
    fn long_names_are_clamped_within_the_limit() {
        let long = "T".repeat(200);
        let name = exposed_name("sap-dev", &long);
        assert!(name.len() <= MAX_NAME_LEN, "got {} chars", name.len());
        assert!(name.starts_with("sap-dev_"));
    }

    #[test]
    fn clamping_counts_bytes_not_characters() {
        // 'ä' is two bytes: counting characters would land well over the limit.
        let name = exposed_name("sap-dev", &"ä".repeat(200));
        assert!(name.len() <= MAX_NAME_LEN, "got {} bytes", name.len());
    }

    #[test]
    fn tool_names_outside_the_protocol_set_are_refused() {
        assert!(is_valid_tool_name("GetTable"));
        assert!(is_valid_tool_name("a.b-c_d"));
        assert!(!is_valid_tool_name(""));
        assert!(!is_valid_tool_name("with space"));
        assert!(!is_valid_tool_name("bell\u{7}"));
        assert!(!is_valid_tool_name("Gеt")); // Cyrillic 'е'
        assert!(!is_valid_tool_name(&"a".repeat(MAX_NAME_LEN + 1)));
    }

    #[test]
    fn clamping_is_stable_and_distinguishes_shared_prefixes() {
        let a = format!("{}A", "T".repeat(200));
        let b = format!("{}B", "T".repeat(200));
        assert_eq!(
            exposed_name("s", &a),
            exposed_name("s", &a),
            "must be deterministic"
        );
        assert_ne!(
            exposed_name("s", &a),
            exposed_name("s", &b),
            "two originals sharing a prefix must not collapse to one exposed name"
        );
    }
}
