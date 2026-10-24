use super::{Config, Error, Runtime};
use crate::runtime::VERSION;
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const MAX_RESPONSE: usize = 64 << 10;
pub(super) struct Api(Client);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Info {
    id: String,
    state: String,
    vmm_version: String,
    app_name: String,
}
impl Api {
    pub fn new(socket: &Path) -> Result<Self, Error> {
        Ok(Self(
            Client::builder()
                .unix_socket(socket.to_owned())
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(2))
                .build()
                .map_err(|_| Error::Api("cannot build client"))?,
        ))
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        out: bool,
    ) -> Result<Vec<u8>, Error> {
        let mut request = self.0.request(method, format!("http://firecracker{path}"));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| Error::Api("request failed; inspect runtime log"))?;
        if response.status()
            != if out {
                StatusCode::OK
            } else {
                StatusCode::NO_CONTENT
            }
        {
            return Err(Error::Api("unexpected HTTP status; inspect runtime log"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Api("response read failed"))?
        {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(Error::Api("response exceeds 64 KiB"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
    async fn configure(&self, c: &Config) -> Result<(), Error> {
        for (path, body) in [
            (
                "/machine-config",
                json!({"vcpu_count":c.cpus,"mem_size_mib":c.memory_mib}),
            ),
            (
                "/boot-source",
                json!({"kernel_image_path":"/proc/self/fd/5","boot_args":"console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init"}),
            ),
            (
                "/drives/rootfs",
                json!({"drive_id":"rootfs","path_on_host":"/proc/self/fd/3","is_root_device":true,"is_read_only":false}),
            ),
            (
                "/drives/data",
                json!({"drive_id":"data","path_on_host":"/proc/self/fd/4","is_root_device":false,"is_read_only":false}),
            ),
            (
                "/vsock",
                json!({"guest_cid":3,"uds_path":c.directory.join("vsock")}),
            ),
            ("/actions", json!({"action_type":"InstanceStart"})),
        ] {
            self.request(Method::PUT, path, Some(body), false).await?;
        }
        Ok(())
    }
    pub async fn boot(
        &self,
        c: &Config,
        runtime: &Runtime,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let boot = async {
            loop {
                if let Ok(bytes) = self.request(Method::GET, "/", None, true).await {
                    let info: Info = serde_json::from_slice(&bytes)
                        .map_err(|_| Error::Api("malformed instance identity"))?;
                    if info.id != c.id
                        || info.state != "Not started"
                        || info.vmm_version != VERSION
                        || info.app_name != "Firecracker"
                    {
                        return Err(Error::Api("unexpected version, identity or state"));
                    }
                    break;
                }
                tokio::select! {
                    result = runtime.wait() => return Err(Error::Worker(format!("process exited before API readiness: {:?}", result?))),
                    () = tokio::time::sleep(Duration::from_millis(10)) => {},
                }
            }
            self.configure(c).await
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Error::Canceled),
            result = tokio::time::timeout(Duration::from_secs(10), boot) => result.map_err(|_| Error::Timeout)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn bounds_malformed_status_redirect_and_private_body() {
        for (status, body) in [
            (200, "x".repeat(MAX_RESPONSE + 1)),
            (307, "secret".into()),
            (400, "secret".into()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("api");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = [0; 4096];
                let _ = stream.read(&mut bytes).await;
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nLocation: http://must-not-contact.invalid/\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
            let error = Api::new(&socket)
                .unwrap()
                .request(Method::GET, "/", None, true)
                .await
                .unwrap_err();
            assert!(!error.to_string().contains("secret"));
            server.await.unwrap();
        }
        for body in [b"{".as_slice(), b"{} {}", b"{\"id\":\"a\",\"id\":\"b\"}"] {
            assert!(serde_json::from_slice::<Info>(body).is_err());
        }
    }
}
