//! Process-local native provider metrics transport.
use crate::{Client, Error, escape};
pub use ev_protocol::provider_metrics::{ProviderMetricBucket, ProviderMetricRow, ProviderMetrics};
impl Client {
    /// Rolling native logical calls. HTTP 404 means this server is unsupported.
    pub fn provider_metrics(&self, window: &str) -> Result<ProviderMetrics, Error> {
        self.provider_metrics_with_timeout(window, crate::HEAD_TIMEOUT)
    }

    fn provider_metrics_with_timeout(
        &self,
        window: &str,
        timeout: std::time::Duration,
    ) -> Result<ProviderMetrics, Error> {
        if !matches!(window, "15m" | "1h") {
            return Err(Error::Invalid(
                "provider metrics window must be 15m or 1h".into(),
            ));
        }
        // polling workers must retire even when the body keeps an idle socket alive.
        let path = format!("/v1/provider-metrics?window={}", escape(window));
        self.get_json_with_timeout(&path, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metrics_deadline_interrupts_trickling_chunk_framing() {
        use std::io::{BufRead, Write};
        use std::time::{Duration, Instant};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_nodelay(true).unwrap();
            let mut input = std::io::BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            while input.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1;ext=").unwrap();
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(10));
                if socket.write_all(b"a").is_err() {
                    return;
                }
            }
            let _ = socket.write_all(b"\r\nx\r\n0\r\n\r\n");
        });
        let start = Instant::now();
        let result = client.provider_metrics_with_timeout("15m", Duration::from_millis(100));
        let elapsed = start.elapsed();
        server.join().unwrap();
        assert!(
            matches!(result, Err(Error::Io(ref error)) if matches!(error.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)),
            "{result:?} after {elapsed:?}"
        );
        assert!(elapsed < Duration::from_millis(800), "{elapsed:?}");
    }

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
