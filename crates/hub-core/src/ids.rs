//! Identifiers that are stored and must never change (DATA-MODEL.md §7).

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Crockford base32, the ULID alphabet: no I, L, O or U.
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const ULID_LEN: usize = 26;

/// A server's stable identity: `srv_` and a ULID. Generated once, never
/// changed by a rename, never reused after a delete. Secret references hang off
/// it (DATA-MODEL.md §3.2), which is why an alias rename keeps the secrets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServerId(String);

impl ServerId {
    pub const PREFIX: &'static str = "srv_";

    /// A new id: the current time in milliseconds and 80 random bits.
    pub fn generate() -> Result<Self, getrandom::Error> {
        Ok(Self(format!("{}{}", Self::PREFIX, fresh_ulid()?)))
    }

    pub fn parse(s: &str) -> Result<Self, IdError> {
        let ulid = s.strip_prefix(Self::PREFIX).ok_or(IdError::Prefix)?;
        check_ulid(ulid)?;
        Ok(Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ServerId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl From<ServerId> for String {
    fn from(id: ServerId) -> Self {
        id.0
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("a server id starts with \"srv_\"")]
    Prefix,
    #[error("a server id is \"srv_\" followed by 26 characters")]
    Length,
    #[error("a server id uses only 0-9 and A-Z without I, L, O and U; found {0:?}")]
    Character(char),
    #[error("a server id's first character after \"srv_\" is at most 7")]
    Overflow,
}

/// An account's stable identity (ADR-0061): `acc_` and a ULID. Its password
/// is kept in the secret store under `account/<id>/password`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountId(String);

impl AccountId {
    pub const PREFIX: &'static str = "acc_";

    pub fn generate() -> Result<Self, getrandom::Error> {
        Ok(Self(format!("{}{}", Self::PREFIX, fresh_ulid()?)))
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let ulid = s
            .strip_prefix(Self::PREFIX)
            .ok_or("an account id starts with \"acc_\"")?;
        check_ulid(ulid).map_err(|e| match e {
            IdError::Length => "an account id is \"acc_\" followed by 26 characters".to_owned(),
            other => other
                .to_string()
                .replace("a server id", "an account id")
                .replace("srv_", "acc_"),
        })?;
        Ok(Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for AccountId {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl From<AccountId> for String {
    fn from(id: AccountId) -> Self {
        id.0
    }
}

/// The part of an id after its prefix: 26 characters of Crockford base32.
fn check_ulid(ulid: &str) -> Result<(), IdError> {
    if ulid.len() != ULID_LEN {
        return Err(IdError::Length);
    }
    let bytes = ulid.as_bytes();
    if let Some(bad) = bytes.iter().find(|b| !CROCKFORD.contains(b)) {
        return Err(IdError::Character(char::from(*bad)));
    }
    // 26 characters carry 130 bits; a ULID has 128, so the first is at most 7.
    if bytes[0] > b'7' {
        return Err(IdError::Overflow);
    }
    Ok(())
}

/// A ULID for now: the time in milliseconds and 80 random bits.
pub(crate) fn fresh_ulid() -> Result<String, getrandom::Error> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
        & ((1u128 << 48) - 1);
    let mut random = [0u8; 10];
    getrandom::fill(&mut random)?;
    let mut value = millis << 80;
    for (i, byte) in random.iter().enumerate() {
        value |= u128::from(*byte) << (8 * (9 - i));
    }
    Ok(encode_ulid(value))
}

fn encode_ulid(value: u128) -> String {
    (0..ULID_LEN)
        .map(|i| {
            let shift = 5 * (ULID_LEN - 1 - i);
            char::from(CROCKFORD[((value >> shift) & 0x1f) as usize])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_parse_and_differ() {
        let a = ServerId::generate().unwrap();
        let b = ServerId::generate().unwrap();
        assert_ne!(a, b);
        assert_eq!(ServerId::parse(a.as_str()).unwrap(), a);
        assert_eq!(a.as_str().len(), 4 + ULID_LEN);
    }

    #[test]
    fn account_ids_have_their_own_prefix() {
        let id = AccountId::generate().unwrap();
        assert!(id.as_str().starts_with("acc_"));
        assert_eq!(AccountId::parse(id.as_str()).unwrap(), id);
        assert!(AccountId::parse(&id.as_str().replace("acc_", "srv_")).is_err());
        assert_eq!(
            AccountId::parse("acc_01HQ").unwrap_err(),
            "an account id is \"acc_\" followed by 26 characters"
        );
    }

    #[test]
    fn encoding_matches_the_ulid_spec() {
        assert_eq!(encode_ulid(0), "00000000000000000000000000");
        assert_eq!(encode_ulid(u128::MAX), "7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
        // The timestamp sits in the first ten characters.
        assert_eq!(&encode_ulid(1u128 << 80)[..10], "0000000001");
    }

    #[test]
    fn malformed_ids_are_refused() {
        assert_eq!(ServerId::parse("01HQ"), Err(IdError::Prefix));
        assert_eq!(ServerId::parse("srv_01HQ"), Err(IdError::Length));
        assert_eq!(
            ServerId::parse("srv_01HQZZZZZZZZZZZZZZZZZZZZZI"),
            Err(IdError::Character('I'))
        );
        assert_eq!(
            ServerId::parse("srv_01hqzzzzzzzzzzzzzzzzzzzzzz"),
            Err(IdError::Character('h'))
        );
        assert_eq!(
            ServerId::parse("srv_8ZZZZZZZZZZZZZZZZZZZZZZZZZ"),
            Err(IdError::Overflow)
        );
    }

    #[test]
    fn serde_goes_through_validation() {
        let id: ServerId = serde_json::from_str("\"srv_01HQ3ZZZZZZZZZZZZZZZZZZZZZ\"").unwrap();
        assert_eq!(id.as_str(), "srv_01HQ3ZZZZZZZZZZZZZZZZZZZZZ");
        assert!(serde_json::from_str::<ServerId>("\"srv_nope\"").is_err());
    }
}
