#![cfg(unix)]

use ev_machine::runtime::{Config, Error, Runtime};
use tokio_util::sync::CancellationToken;

// this embedding caller must compile unchanged on unsupported Unix targets too.
async fn start_and_dial(config: Config) -> Result<(), Error> {
    let runtime = Runtime::start(config, CancellationToken::new()).await?;
    let _: tokio::net::UnixStream = runtime.dial(52, &CancellationToken::new()).await?;
    runtime.close().await
}

#[tokio::test]
async fn common_unix_embedding_api_compiles() {
    let config = Config {
        id: String::new(),
        executable: "".into(),
        kernel: "".into(),
        root_disk: "".into(),
        data_disk: "".into(),
        directory: "".into(),
        cpus: 1,
        memory_mib: 128,
        log: None,
    };
    let result = start_and_dial(config).await;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    assert!(matches!(result, Err(Error::Invalid(_))));
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    assert!(matches!(result, Err(Error::Unsupported)));
}
