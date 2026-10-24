use super::*;
use crate::testutil as t;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn import_verifies_preserves_offset_and_corrupt_winner() {
    let dir = t::private_dir();
    let source_dir = t::private_dir();
    let path = source_dir.path().join("input");
    t::write(&path, b"exact bytes");
    let mut source = File::open(path).unwrap();
    source.seek(SeekFrom::Start(3)).unwrap();
    let cache = Assets::open(dir.path()).unwrap();
    let content = Content::of_bytes(b"exact bytes");
    let file = cache
        .import(&content, &source, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(source.stream_position().unwrap(), 3);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o500);
    assert_eq!(
        cache
            .read(&content, &CancellationToken::new())
            .await
            .unwrap()
            .metadata()
            .unwrap()
            .len(),
        content.bytes
    );
    let canceled = CancellationToken::new();
    canceled.cancel();
    assert!(cache.read(&content, &canceled).await.is_err());
    std::fs::set_permissions(
        dir.path().join(&content.sha256),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(dir.path().join(&content.sha256), b"wrong bytes").unwrap();
    assert!(
        cache
            .import(&content, &source, &CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(dir.path().join(&content.sha256)).unwrap(),
        b"wrong bytes"
    );
}
#[tokio::test]
async fn retained_directory_and_returned_handles_survive_path_replacement() {
    let root = t::private_dir();
    let dir = root.path().join("assets");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let source = root.path().join("input");
    t::write(&source, b"exact bytes");
    let source = File::open(source).unwrap();
    let content = Content::of_bytes(b"exact bytes");
    let cache = Assets::open(&dir).unwrap();
    let mut retained = cache
        .import(&content, &source, &CancellationToken::new())
        .await
        .unwrap();
    std::fs::rename(&dir, root.path().join("retained")).unwrap();
    std::fs::create_dir(&dir).unwrap();
    let mut bytes = Vec::new();
    retained.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"exact bytes");
    assert!(
        cache
            .read(&content, &CancellationToken::new())
            .await
            .is_ok()
    );
    assert!(cache.check_path().is_err());
}
#[tokio::test]
async fn lock_wait_cancelable_and_singleflight_import() {
    let dir = t::private_dir();
    let source_dir = t::private_dir();
    let path = source_dir.path().join("input");
    t::write(&path, b"exact bytes");
    let source = File::open(path).unwrap();
    let content = Content::of_bytes(b"exact bytes");
    let cache = Assets::open(dir.path()).unwrap();
    let lock = cache
        .lock(&content, &CancellationToken::new())
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let c = content.clone();
    let a = cache.clone();
    let waiter = tokio::spawn(async move { a.lock(&c, &token).await });
    tokio::time::sleep(Duration::from_millis(40)).await;
    cancel.cancel();
    assert!(matches!(waiter.await.unwrap(), Err(Error::Canceled)));
    drop(lock);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let source = source.try_clone().unwrap();
        let content = content.clone();
        let cache = Assets::open(dir.path()).unwrap();
        tasks.push(tokio::spawn(async move {
            cache
                .import(&content, &source, &CancellationToken::new())
                .await
                .unwrap()
        }));
    }
    let mut inode = None;
    for task in tasks {
        let file = task.await.unwrap();
        let got = file.metadata().unwrap().ino();
        assert!(inode.is_none_or(|i| i == got));
        inode = Some(got);
    }
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".asset-")
    }));
}
struct Tls {
    url: String,
    cert: reqwest::Certificate,
    task: tokio::task::JoinHandle<()>,
    calls: Arc<AtomicUsize>,
}
async fn tls(response: String, stall: bool) -> Tls {
    use tokio_rustls::rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer};
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
        )
        .unwrap();
    let trust = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let task = tokio::spawn(async move {
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = acceptor.accept(stream).await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let b = stream.read_u8().await.unwrap();
                request.push(b);
            }
            count.fetch_add(1, Ordering::SeqCst);
            if stall {
                let mut bytes = Vec::new();
                let _ = stream.read_to_end(&mut bytes).await;
                continue;
            }
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    Tls {
        url: format!(
            "https://localhost:{}/private?secret=do-not-reflect",
            address.port()
        ),
        cert: trust,
        task,
        calls,
    }
}
impl Drop for Tls {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn trust(cache: &mut Assets, cert: reqwest::Certificate) {
    cache.client = client_builder()
        .no_proxy()
        .add_root_certificate(cert)
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
}
#[tokio::test]
async fn https_download_length_digest_bounds_cancellation_and_redaction() {
    for (response, good) in [
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            true,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nhello!",
            false,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nwrong",
            false,
        ),
        (
            "HTTP/1.1 400 Bad\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecret",
            false,
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n6\r\nhello!\r\n0\r\n\r\n",
            false,
        ),
    ] {
        let tls = tls(response.into(), false).await;
        let dir = t::private_dir();
        let mut cache = Assets::open(dir.path()).unwrap();
        trust(&mut cache, tls.cert.clone());
        let result = cache
            .download(
                &Content::of_bytes(b"hello"),
                &tls.url,
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(result.is_ok(), good, "{result:?}");
        if let Err(e) = result {
            assert!(!e.to_string().contains("secret"));
            assert!(!e.to_string().contains("localhost"));
        }
    }
    let tls = tls(String::new(), true).await;
    let dir = t::private_dir();
    let mut cache = Assets::open(dir.path()).unwrap();
    trust(&mut cache, tls.cert.clone());
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let url = tls.url.clone();
    let task = tokio::spawn(async move {
        cache
            .download(&Content::of_bytes(b"hello"), &url, &token)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while tls.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(Error::Canceled)));
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".asset-")
    }));
}
#[test]
fn restrictive_https_authorities() {
    for source in [
        "http://example.com",
        "https://user@example.com",
        "https://example.com/#private",
        "file:///tmp/asset",
    ] {
        assert!(!https(&Url::parse(source).unwrap()));
    }
    let original = Url::parse("https://github.com/foo").unwrap();
    assert!(authority_allowed(
        &original,
        &Url::parse("https://release-assets.githubusercontent.com/asset?token=x").unwrap()
    ));
    for target in [
        "https://evil.example",
        "https://github.com:444/foo",
        "https://release-assets.githubusercontent.com:444/asset",
    ] {
        assert!(!authority_allowed(&original, &Url::parse(target).unwrap()));
    }
}

#[tokio::test]
async fn redirect_policy_rejects_foreign_authorities_and_bounds_loops() {
    for (location, expected) in [
        ("http://localhost/unsafe", 1),
        ("https://foreign.invalid/private", 1),
        ("/loop", 5),
    ] {
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let tls = tls(response, false).await;
        let dir = t::private_dir();
        let mut cache = Assets::open(dir.path()).unwrap();
        trust(&mut cache, tls.cert.clone());
        let error = cache
            .download(
                &Content::of_bytes(b"hello"),
                &tls.url,
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("private"));
        assert_eq!(tls.calls.load(Ordering::SeqCst), expected);
    }
}
