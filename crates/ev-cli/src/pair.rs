use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use ev_client::remotes::{Profiles, Remote};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use qrcodegen::{QrCode, QrCodeEcc};

use crate::{Error, Result, app::App, args::Args};

pub fn run(app: &App, input: &[String]) -> Result<()> {
    let args = Args::plain(input, &["remote", "address"], &["allow-redirected-qr"])?;
    crate::app::no_words(&args)?;
    let address = args.has("address").then(|| args.get("address"));
    if args.has("remote") && address.is_some() {
        return Err(Error::Usage(
            "--address cannot be used with --remote".into(),
        ));
    }
    let Remote { url, token } = if args.has("remote") {
        let profiles = Profiles::load(&app.paths.state.join("remotes.json"))?;
        let name = match args.get("remote") {
            "" => return Err(Error::Usage("--remote requires a profile name".into())),
            "default" if profiles.default.is_empty() => {
                return Err(Error::Message("no default remote is configured".into()));
            }
            "default" => &profiles.default,
            name => name,
        };
        let remote = profiles.remotes.get(name).ok_or_else(|| {
            Error::Message(format!("no saved remote {name:?}; see ev remote list"))
        })?;
        // use the same normalized URL as the client, not raw terminal text.
        let parsed = url::Url::parse(&remote.url).expect("validated profile URL");
        Remote {
            url: parsed.as_str().trim_end_matches('/').to_owned(),
            token: remote.token.clone(),
        }
    } else {
        let url = if let Some(address) = address {
            override_url(address)?
        } else {
            // inspect the running server without starting or replacing it.
            let info = app.paths.client(&app.client_id).info().map_err(|error| {
                Error::Message(format!(
                    "cannot inspect the local server: {error}; start it with ev serve --listen IP:PORT"
                ))
            })?;
            local_url(info.listen)?
        };
        Remote {
            url,
            token: local_token(&app.paths.state.join("server-token"), address.is_some())?,
        }
    };
    let mut out = io::stdout().lock();
    if !out.is_terminal() && !args.flag("allow-redirected-qr") {
        return Err(Error::Message(
            "stdout is not a terminal; pass --allow-redirected-qr only if you intend to export the pairing code".into(),
        ));
    }
    let code = QrCode::encode_text(&link(&url, &token), QrCodeEcc::Medium).map_err(|_| {
        Error::Message("address and token are too long for a pairing QR code".into())
    })?;
    let size = code.size();
    let qr = render(size, 4, |x, y| code.get_module(x, y));
    let mut err = io::stderr().lock();
    if address.is_some() && !token.is_empty() {
        writeln!(
            err,
            "Scanning this code will send this server's token to {url}"
        )?;
    } else {
        writeln!(err, "Pairing destination: {url}")?;
    }
    if !token.is_empty() {
        writeln!(err, "Keep this code private: it carries the server token.")?;
    }
    writeln!(err, "Plain HTTP is unencrypted off a tailnet.")?;
    err.flush()?;

    // fix the contrast even in a terminal with a dark theme.
    for row in qr.lines() {
        writeln!(out, "\x1b[30;107m{row}\x1b[0m")?;
    }
    Ok(())
}

fn local_url(listen: Option<SocketAddr>) -> Result<String> {
    let message = match listen {
        None => {
            "the server has no --listen address; enable one with ev stop, then ev serve --listen IP:PORT"
        }
        Some(addr) if addr.ip().to_canonical().is_loopback() => {
            "the server listens on loopback only; run ev stop, then ev serve --listen IP:PORT with an IP your phone can reach"
        }
        Some(addr) if addr.ip().is_unspecified() => {
            "the server listens on all interfaces; pass --address HOST:PORT with an address your phone can reach"
        }
        Some(addr) => return Ok(format!("http://{addr}")),
    };
    Err(Error::Message(message.into()))
}

fn override_url(address: &str) -> Result<String> {
    let url = format!("http://{address}");
    if address.contains(['/', '\\', '@', '?', '#', '%'])
        || address.chars().any(|c| c.is_whitespace() || c.is_control())
        || !address.rsplit_once(':').is_some_and(|(_, port)| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0)
        })
        || !url::Url::parse(&url).is_ok_and(|parsed| parsed.has_host())
    {
        return Err(Error::Usage(
            "--address must be HOST:PORT (use brackets for IPv6)".into(),
        ));
    }
    Ok(url)
}

fn local_token(path: &Path, optional: bool) -> Result<String> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
    {
        Ok(file) => file,
        Err(error) if optional && error.kind() == io::ErrorKind::NotFound => {
            return Ok(String::new());
        }
        Err(error) => return Err(Error::at(path.display(), error)),
    };
    if !file.metadata()?.is_file() {
        return Err(Error::Message("server-token must be a regular file".into()));
    }
    let mut token = String::new();
    file.take(4096)
        .read_to_string(&mut token)
        .map_err(|error| Error::at(path.display(), error))?;
    if token.len() >= 4096 {
        return Err(Error::Message("server-token is too large".into()));
    }
    Ok(token.trim().to_owned())
}

fn link(url: &str, token: &str) -> String {
    const QUERY_VALUE: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    let mut link = format!("ev://connect?url={}", utf8_percent_encode(url, QUERY_VALUE));
    if !token.is_empty() {
        link.push_str("&token=");
        link.extend(utf8_percent_encode(token, QUERY_VALUE));
    }
    link
}

fn render(size: i32, quiet: i32, dark: impl Fn(i32, i32) -> bool) -> String {
    let module = |x, y| (0..size).contains(&x) && (0..size).contains(&y) && dark(x, y);
    let mut text = String::new();
    for y in (-quiet..size + quiet).step_by(2) {
        for x in -quiet..size + quiet {
            text.push(match (module(x, y), module(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encodes_both_query_values() {
        assert_eq!(
            link("http://[::1]:7448/?q=a+b&x=%20", "key &=+ café"),
            "ev://connect?url=http%3A%2F%2F%5B%3A%3A1%5D%3A7448%2F%3Fq%3Da%2Bb%26x%3D%2520&token=key%20%26%3D%2B%20caf%C3%A9"
        );
    }

    #[test]
    fn omits_an_empty_token() {
        assert_eq!(
            link("http://ev.test:7448", ""),
            "ev://connect?url=http%3A%2F%2Fev.test%3A7448"
        );
    }

    #[test]
    fn renders_half_blocks_and_pads_the_odd_row() {
        let rows = [
            [true, true, false],
            [true, false, true],
            [false, true, false],
        ];
        let dark = |x: i32, y: i32| rows[usize::try_from(y).unwrap()][usize::try_from(x).unwrap()];
        assert_eq!(render(3, 0, dark), "█▀▄\n ▀ \n");
        assert_eq!(render(3, 2, dark), "       \n  █▀▄  \n   ▀   \n       \n");
    }

    #[test]
    fn uses_bound_addresses_but_not_loopback_or_wildcards() {
        assert_eq!(
            local_url(Some("[fd00::1]:7448".parse().unwrap())).unwrap(),
            "http://[fd00::1]:7448"
        );
        for address in ["127.0.0.1:7448", "[::1]:7448", "[::ffff:127.0.0.1]:7448"] {
            let error = local_url(Some(address.parse().unwrap()))
                .unwrap_err()
                .to_string();
            assert!(error.contains("loopback only"));
            assert!(error.contains("ev serve --listen"));
        }
        assert!(local_url(Some("0.0.0.0:7448".parse().unwrap())).is_err());
        assert!(local_url(None).is_err());
    }

    #[test]
    fn address_override_requires_an_authority() {
        assert_eq!(
            override_url("phone.test:7448").unwrap(),
            "http://phone.test:7448"
        );
        assert_eq!(
            override_url("[fd00::1]:7448").unwrap(),
            "http://[fd00::1]:7448"
        );
        for address in [
            "",
            "host",
            "host:0",
            "host:65536",
            "user@host:7448",
            "host/path:7448",
            "http://host:7448",
            "[::1]",
        ] {
            assert!(override_url(address).is_err(), "{address}");
        }
    }
}
