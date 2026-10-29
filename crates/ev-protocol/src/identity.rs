//! Stable installation/account identity, not a filesystem permission grant.
use serde::{Deserialize, Deserializer, Serialize, de};

/// An opaque 16-byte identifier encoded as lowercase hexadecimal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct OwnerId(String);

impl OwnerId {
    pub fn new(value: String) -> Result<Self, &'static str> {
        if value.len() != 32
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("owner ID must be exactly 32 lowercase hexadecimal characters");
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for OwnerId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// The installation and OS-account domain shared by all admitted owner clients.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerDomain {
    pub server_id: OwnerId,
    pub account_id: OwnerId,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owner_ids_are_validated() {
        for value in [
            "",
            "a",
            &"A".repeat(32),
            &"g".repeat(32),
            &"a".repeat(31),
            &"a".repeat(33),
        ] {
            assert!(serde_json::from_value::<OwnerId>(serde_json::json!(value)).is_err());
        }
        let domain = OwnerDomain {
            server_id: OwnerId::new("a".repeat(32)).unwrap(),
            account_id: OwnerId::new("0".repeat(32)).unwrap(),
        };
        assert_eq!(
            serde_json::from_value::<OwnerDomain>(serde_json::to_value(&domain).unwrap()).unwrap(),
            domain
        );
        assert!(
            serde_json::from_value::<OwnerDomain>(serde_json::json!({"server_id":"a".repeat(32)}))
                .is_err()
        );
    }
}
