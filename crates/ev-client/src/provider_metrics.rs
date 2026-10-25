//! Process-local native provider metrics transport.
use crate::{Client, Error, escape};
pub use ev_protocol::provider_metrics::{ProviderMetricBucket, ProviderMetricRow, ProviderMetrics};
impl Client {
    /// Rolling native logical calls. HTTP 404 means this server is unsupported.
    pub fn provider_metrics(&self, window: &str) -> Result<ProviderMetrics, Error> {
        if !matches!(window, "15m" | "1h") {
            return Err(Error::Invalid(
                "provider metrics window must be 15m or 1h".into(),
            ));
        }
        self.get_json(&format!("/v1/provider-metrics?window={}", escape(window)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_metrics_uses_typed_get_and_rejects_invalid_windows() {
        let snapshot = ProviderMetrics {
            coverage: "native-provider-calls".into(),
            window_seconds: 900,
            bucket_seconds: 60,
            ..ProviderMetrics::default()
        };
        let (client, task) =
            crate::general_tests::server(vec![serde_json::to_string(&snapshot).unwrap()]);
        assert!(client.provider_metrics("invalid").is_err());
        assert_eq!(client.provider_metrics("15m").unwrap(), snapshot);
        assert!(
            task.join().unwrap()[0]
                .0
                .starts_with("GET /v1/provider-metrics?window=15m ")
        );
    }
}
