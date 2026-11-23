//! Phone pairing links and their QR modules, shared by desktop and CLI.

use std::net::IpAddr;

use qrcodegen::{QrCode, QrCodeEcc};
use url::Url;

/// Builds the `ev://connect` link read by `EvKit`'s `Pairing`.
/// Keep spaces percent-encoded: Foundation query items do not decode `+` as space.
pub fn link(address: &str, token: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("url", address);
    if !token.is_empty() {
        query.append_pair("token", token);
    }
    format!("ev://connect?{}", query.finish().replace('+', "%20"))
}

/// Encodes the pairing link. Renderers must add a four-module quiet zone.
pub fn matrix(address: &str, token: &str) -> Result<QrCode, qrcodegen::DataTooLong> {
    QrCode::encode_text(&link(address, token), QrCodeEcc::Medium)
}

/// Why an address cannot be used as a phone destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressError {
    Invalid,
    Loopback,
    Wildcard,
}

/// Classifies a bound IP without DNS, including IPv4-mapped IPv6 addresses.
pub fn unusable_ip(ip: IpAddr) -> Option<AddressError> {
    let ip = ip.to_canonical();
    if ip.is_loopback() {
        Some(AddressError::Loopback)
    } else if ip.is_unspecified() {
        Some(AddressError::Wildcard)
    } else {
        None
    }
}

/// The network address and optional bearer token used by the phone.
/// Do not include this value in diagnostics.
#[derive(serde::Deserialize)]
pub struct Target {
    pub address: String,
    #[serde(default)]
    pub token: String,
}

impl Target {
    /// Turns the actual network route of a known peer into a phone target.
    pub fn from_endpoint(endpoint: &crate::Endpoint) -> Option<Self> {
        match endpoint {
            crate::Endpoint::Socket(_) => None,
            crate::Endpoint::Tcp(address) => Some(Self {
                address: format!("http://{address}"),
                token: String::new(),
            }),
            crate::Endpoint::Remote { url, token } => Some(Self {
                address: url.clone(),
                token: token.clone(),
            }),
        }
    }

    /// Validates the phone address without resolving DNS or connecting.
    pub fn url(&self) -> Result<Url, AddressError> {
        let url = Url::parse(&self.address).map_err(|_| AddressError::Invalid)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(AddressError::Invalid);
        }
        let refusal = match url.host().ok_or(AddressError::Invalid)? {
            url::Host::Ipv4(ip) => unusable_ip(ip.into()),
            url::Host::Ipv6(ip) => unusable_ip(ip.into()),
            url::Host::Domain(name)
                if name.trim_end_matches('.').eq_ignore_ascii_case("localhost") =>
            {
                Some(AddressError::Loopback)
            }
            url::Host::Domain(_) => None,
        };
        refusal.map_or(Ok(url), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_escapes_nested_url_and_token_for_foundation() {
        let address = "http://[fd00::1]:7000/path?q=a+b&none=%20#fragment";
        let token = "a+b &c=#🔑";
        let text = link(address, token);
        assert!(text.contains("token=a%2Bb%20%26c%3D%23%F0%9F%94%91"));
        let url = Url::parse(&text).unwrap();
        assert_eq!(url.scheme(), "ev");
        assert_eq!(url.host_str(), Some("connect"));
        let items: Vec<_> = url.query_pairs().collect();
        assert_eq!(
            items,
            [
                ("url".into(), address.into()),
                ("token".into(), token.into())
            ]
        );
        assert!(matrix(address, token).is_ok());
    }

    #[tokio::test]
    async fn local_pairing_refuses_non_socket_endpoints() {
        for client in [
            crate::Client::from_url("http://127.0.0.1:1", "test").unwrap(),
            crate::Client::remote("https://example.invalid", "test-token", "test").unwrap(),
        ] {
            let refusal = |result: Result<Option<Target>, crate::Error>| {
                assert!(
                    matches!(result, Err(crate::Error::Invalid(message)) if message == "phone pairing requires the local socket")
                );
            };
            refusal(client.local_pairing());
            refusal(client.local_pairing_async().await);
        }
    }

    #[test]
    fn an_empty_token_is_omitted() {
        assert_eq!(
            link("http://host:7000", ""),
            "ev://connect?url=http%3A%2F%2Fhost%3A7000"
        );
    }
}
