//! Resource reads retain the document's machine; the viewer never opens local paths.
use crate::markdown::Block;
use ev_client::Client;
use gpui::RenderImage;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) const MAX_IMAGES: usize = 8;
const MAX_BYTES: usize = 8 << 20;
pub(super) const MAX_TOTAL: usize = 32 << 20;

#[derive(Clone)]
pub(crate) struct Origin {
    pub client: Client,
    pub session: String,
    pub skill: Option<String>,
    pub path: String,
}

pub(super) fn sources(blocks: &[Block]) -> Vec<String> {
    fn walk(blocks: &[Block], seen: &mut HashSet<String>, out: &mut Vec<String>) {
        for block in blocks {
            match block {
                Block::Image { source, .. } if seen.insert(source.clone()) => {
                    out.push(source.clone());
                }
                Block::List { items, .. } => items.iter().for_each(|b| walk(b, seen, out)),
                Block::Quote(blocks) => walk(blocks, seen, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(blocks, &mut HashSet::new(), &mut out);
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Location {
    Web(String),
    Local(String),
}

fn resolve(source: &str, document: &str) -> Result<Location, String> {
    if source.is_empty()
        || source.chars().any(char::is_control)
        || source.starts_with("//")
        || source.contains('\\')
    {
        return Err("Invalid image path".into());
    }
    // only a colon before any `/`, `?`, or `#` ends a scheme.
    if source
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|head| head.contains(':'))
    {
        let url = reqwest::Url::parse(source).map_err(|_| "Invalid image URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Only HTTP(S) and document-relative images are supported".into());
        }
        return Ok(Location::Web(url.into()));
    }
    let decoded = decode_path(source.split(['?', '#']).next().unwrap_or_default())?;
    let source = decoded.as_str();
    if source.is_empty() || source.contains(['\\', ':']) || source.chars().any(char::is_control) {
        return Err("Invalid image path".into());
    }
    if source.starts_with('/') {
        return Err("Image paths must be document-relative".into());
    }
    let parent = document.rsplit_once('/').map_or("", |(parent, _)| parent);
    let mut parts: Vec<&str> = parent.split('/').filter(|p| !p.is_empty()).collect();
    for part in source.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or("Image escapes the document root")?;
            }
            _ => parts.push(part),
        }
    }
    Ok(Location::Local(parts.join("/")))
}

pub(super) fn load(
    source: &str,
    origin: Option<&Origin>,
    cancel: &AtomicBool,
    total: &mut usize,
) -> Result<Arc<RenderImage>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Image loading cancelled".into());
    }
    let location = resolve(source, origin.map_or("", |o| o.path.as_str()))?;
    let bytes = match location {
        Location::Web(url) => web(&url)?,
        Location::Local(path) => {
            let origin = origin.ok_or("No document origin for this image")?;
            match &origin.skill {
                Some(skill) => origin.client.skill_image(&origin.session, skill, &path),
                None => origin.client.image(&origin.session, &path),
            }
            .map_err(|err| err.to_string())?
        }
    };
    if bytes.len() > MAX_BYTES {
        return Err("Preview image byte limit exceeded".into());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Image loading cancelled".into());
    }
    retain(&bytes, total)
}

fn retain(bytes: &[u8], total: &mut usize) -> Result<Arc<RenderImage>, String> {
    let image = crate::images::decode_preview(bytes)?;
    let retained = image.as_bytes(0).ok_or("Missing image frame")?.len();
    let next = total
        .checked_add(retained)
        .ok_or("Preview image memory limit exceeded")?;
    if next > MAX_TOTAL {
        return Err("Preview image memory limit exceeded".into());
    }
    *total = next;
    Ok(image)
}

fn decode_path(source: &str) -> Result<String, String> {
    let mut bytes = source.bytes();
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes.next().and_then(|b| char::from(b).to_digit(16));
            let low = bytes.next().and_then(|b| char::from(b).to_digit(16));
            let (Some(high), Some(low)) = (high, low) else {
                return Err("Malformed image path encoding".into());
            };
            out.push(u8::try_from(high * 16 + low).map_err(|e| e.to_string())?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).map_err(|_| "Invalid image path UTF-8".into())
}

fn web(url: &str) -> Result<Vec<u8>, String> {
    super::web::fetch(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_paths_use_document_parent_and_refuse_schemes_and_escapes() {
        assert_eq!(
            resolve("../images/a.png", "docs/help/readme.md"),
            Ok(Location::Local("docs/images/a.png".into()))
        );
        assert_eq!(
            resolve("./a.png", "README.md"),
            Ok(Location::Local("a.png".into()))
        );
        assert!(matches!(
            resolve("HTTPS://example.com/a", ""),
            Ok(Location::Web(_))
        ));
        for path in [
            "../../../a",
            "file:///tmp/a",
            "data:image/png,a",
            "javascript:x",
            "//host/a",
            "/tmp/a",
            "a\\b",
            "https://user:pass@host/a",
        ] {
            assert!(resolve(path, "docs/readme.md").is_err(), "{path}");
        }
    }
    #[test]
    fn encoded_local_paths_are_decoded_once_and_confined() {
        assert_eq!(
            resolve("my%20photo.png?q#f", "docs/a.md"),
            Ok(Location::Local("docs/my photo.png".into()))
        );
        assert_eq!(
            resolve("%2520.png", "a.md"),
            Ok(Location::Local("%20.png".into()))
        );
        assert_eq!(
            resolve("%2e%2e%2fimages%2fa.png", "docs/a.md"),
            Ok(Location::Local("images/a.png".into()))
        );
        for path in ["%2e%2e%2fsecret", "%5csecret", "%00", "%zz", "%2"] {
            assert!(resolve(path, "a.md").is_err(), "{path}");
        }
    }
    #[test]
    fn a_colon_after_the_path_is_not_a_scheme() {
        for path in ["a.png?t=1:2", "a.png#x:y"] {
            assert_eq!(
                resolve(path, "docs/a.md"),
                Ok(Location::Local("docs/a.png".into())),
                "{path}"
            );
        }
        assert_eq!(
            resolve("img/a:b.png", "a.md"),
            Err("Invalid image path".into())
        );
    }
    #[test]
    fn private_web_literals_are_rejected() {
        for host in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "[::1]",
            "[::ffff:127.0.0.1]",
        ] {
            assert!(
                web(&format!("http://{host}:1/a"))
                    .unwrap_err()
                    .contains("public")
            );
        }
    }
    #[test]
    fn compressible_images_exhaust_retained_rgba_budget() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(2048, 2048))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let bytes = bytes.into_inner();
        assert!(bytes.len() < 100_000);
        let mut total = 0;
        let first = retain(&bytes, &mut total).unwrap();
        let second = retain(&bytes, &mut total).unwrap();
        assert_eq!(total, MAX_TOTAL);
        assert!(retain(&bytes, &mut total).is_err());
        assert_eq!(total, MAX_TOTAL);
        drop((first, second));
    }
    #[test]
    fn cancelled_load_never_reads() {
        assert!(
            load("https://example.com", None, &AtomicBool::new(true), &mut 0)
                .unwrap_err()
                .contains("cancelled")
        );
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        time::Duration,
    };
    fn fixture(
        status: &str,
        headers: &str,
        body: Vec<u8>,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let head = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
            body.len()
        );
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            socket.write_all(head.as_bytes()).unwrap();
            let _ = socket.write_all(&body);
            String::from_utf8(request).unwrap()
        });
        (address, worker)
    }
    fn png() -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(1, 1))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }
    #[test]
    fn local_images_keep_original_skill_client_and_parent() {
        let (address, server) = fixture("200 OK", "Content-Type: image/png\r\n", png());
        let origin = Origin {
            client: Client::new(ev_client::Endpoint::Tcp(address), "preview-test"),
            session: "original-session".into(),
            skill: Some("/skills/my/SKILL.md".into()),
            path: "docs/readme.md".into(),
        };
        assert!(
            load(
                "../images/a.png",
                Some(&origin),
                &AtomicBool::new(false),
                &mut 0
            )
            .is_ok()
        );
        assert!(server.join().unwrap().starts_with("GET /v1/sessions/original-session/skill/image?skill=%2Fskills%2Fmy%2FSKILL.md&path=images%2Fa.png HTTP/1.1"));
    }
}
