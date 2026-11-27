use std::io::{self, IsTerminal, Write};

use ev_client::pairing::{AddressError, Target, matrix};
use ev_client::remotes::Profiles;

use crate::{Error, Result, app::App, args::Args};

pub fn run(input: &[String]) -> Result<()> {
    let args = Args::plain(input, &["remote", "address"], &["allow-redirected-qr"])?;
    let app = App::find()?;
    crate::app::no_words(&args)?;
    let address = args.has("address").then(|| args.get("address"));
    if args.has("remote") && address.is_some() {
        return Err(Error::Usage(
            "--address cannot be used with --remote".into(),
        ));
    }
    let target = if args.has("remote") {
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
        Target {
            address: remote.url.clone(),
            token: remote.token.clone(),
        }
    } else {
        local_target(&app, address)?
    };
    let parsed = target.url().map_err(|error| {
        let message = match (args.has("remote"), error) {
            (false, AddressError::Loopback) => "the server listens on loopback only; run ev stop, then ev serve --listen IP:PORT with an IP your phone can reach",
            (false, AddressError::Wildcard) => "the server listens on all interfaces; pass --address HOST:PORT with an address your phone can reach",
            _ => "the pairing destination must be a reachable HTTP or HTTPS address, not loopback or wildcard",
        };
        Error::Message(message.into())
    })?;
    let url = parsed.as_str().trim_end_matches('/');
    let token = &target.token;
    let mut out = io::stdout().lock();
    if !out.is_terminal() && !args.flag("allow-redirected-qr") {
        return Err(Error::Message(
            "stdout is not a terminal; pass --allow-redirected-qr only if you intend to export the pairing code".into(),
        ));
    }
    let code = matrix(url, token).map_err(|_| {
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

fn local_target(app: &App, address: Option<&str>) -> Result<Target> {
    let client = app.paths.client(&app.client_id);
    let destination = address.map(override_target).transpose()?;
    // inspect the running server without starting or replacing it.
    let local = if destination.is_some() {
        client.local_pairing_for_override()
    } else {
        client.local_pairing()
    }?;
    let local = local.ok_or_else(|| {
        Error::Message("the server has no network listener; enable one with ev stop, then ev serve --listen IP:PORT".into())
    })?;
    if let Some(mut destination) = destination {
        destination.token = local.token;
        Ok(destination)
    } else {
        Ok(local)
    }
}

fn override_target(address: &str) -> Result<Target> {
    if address.contains(['/', '\\', '@', '?', '#', '%'])
        || address.chars().any(|c| c.is_whitespace() || c.is_control())
        || !address.rsplit_once(':').is_some_and(|(_, port)| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0)
        })
    {
        return Err(Error::Usage(
            "--address must be HOST:PORT (use brackets for IPv6)".into(),
        ));
    }
    let target = Target {
        address: format!("http://{address}"),
        token: String::new(),
    };
    target.url().map_err(|error| {
        Error::Usage(
            match error {
                AddressError::Invalid => "--address must be HOST:PORT (use brackets for IPv6)",
                AddressError::Loopback => {
                    "--address cannot be loopback; use an address your phone can reach"
                }
                AddressError::Wildcard => {
                    "--address cannot be a wildcard; use an address your phone can reach"
                }
            }
            .into(),
        )
    })?;
    Ok(target)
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
    fn address_override_rejects_loopback_and_wildcard() {
        for (address, reason) in [
            ("localhost.:7448", "loopback"),
            ("127.0.0.1:7448", "loopback"),
            ("[::ffff:127.0.0.1]:7448", "loopback"),
            ("0.0.0.0:7448", "wildcard"),
            ("[::]:7448", "wildcard"),
        ] {
            let Err(error) = override_target(address) else {
                panic!("accepted {address}")
            };
            assert!(error.to_string().contains(reason));
        }
    }

    #[test]
    fn address_override_requires_an_authority() {
        assert_eq!(
            override_target("phone.test:7448").unwrap().address,
            "http://phone.test:7448"
        );
        assert_eq!(
            override_target("[fd00::1]:7448").unwrap().address,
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
            assert!(override_target(address).is_err(), "{address}");
        }
    }
}
