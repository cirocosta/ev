//! Creation provenance, not a cleanup authorization or a cleanliness check.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeWitness {
    pub version: u8,
    pub incarnation: String,
    pub handle: String,
    pub generation: String,
    pub input: String,
    pub source: String,
    pub commit: String,
    pub tree: String,
    pub baseline: String,
}

impl VolumeWitness {
    /// Version one uses the sha256 staged-tree baseline and sha1 Git IDs.
    pub fn valid_for(&self, incarnation: &str, handle: &str) -> bool {
        self.version == 1
            && self.incarnation == incarnation
            && self.handle == handle
            && hex(incarnation, 32)
            && hex(handle, 32)
            && hex(&self.generation, 32)
            && self.generation != handle
            && !matches!(self.input.as_str(), "" | "..")
            && self.input.len() <= 64
            && self
                .input
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && canonical_source(&self.source).as_deref() == Some(self.source.as_str())
            && hex(&self.commit, 40)
            && hex(&self.tree, 40)
            && hex(&self.baseline, 64)
    }
}

/// V1 deliberately accepts only ordinary HTTPS repository endpoints.
pub fn canonical_source(input: &str) -> Option<String> {
    let rest = input.strip_prefix("https://")?;
    if input.len() > 2048
        || !rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
    {
        return None;
    }
    let url = url::Url::parse(input).ok()?;
    if rest.starts_with('/')
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() == "/"
    {
        return None;
    }
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::canonical_source;

    #[test]
    fn only_ordinary_https_sources_are_witnessed() {
        for bad in [
            "https://token:secret",
            "https://user:secret@example.com/r",
            "https:///r",
            "https://example.com:65536/r",
            "https://example.com/r?token=abc",
        ] {
            assert_eq!(canonical_source(bad), None, "{bad}");
        }
        assert_eq!(
            canonical_source("https://EXAMPLE.com:443/r").as_deref(),
            Some("https://example.com/r")
        );
    }
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
