use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::time::Duration;

use trk_core::repository::Checkout;
use trk_core::{Code, Error, Result, Store};

use super::Mode;
use super::auth::Pairing;
use super::socket::Socket;

pub(super) struct Console {
    repo: Option<String>,
    no_open: bool,
    pub mode: Mode,
}

impl Console {
    pub fn new(
        store: &Store,
        checkout: Option<&Checkout>,
        no_open: bool,
        mode: Mode,
    ) -> Result<Self> {
        let repo = match checkout {
            Some(checkout) => Some(
                store
                    .read(None, |c| c.repository_id(checkout))?
                    .unwrap_or_else(|| "unregistered".into()),
            ),
            None => None,
        };
        Ok(Self {
            repo,
            no_open,
            mode,
        })
    }

    pub fn reuse(self, home: &Path, tailnet_actor: Option<&str>) -> Result<()> {
        // One small, close-delimited HTTP/1.0 response on the validated home socket.
        // Never follow redirects or include response bytes in diagnostics.
        let mut socket = Socket::connect(home, self.mode)?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.write_all(
            b"POST /api/v1/bootstrap HTTP/1.0\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n",
        )?;
        let mut response = String::new();
        socket.take(4096).read_to_string(&mut response)?;
        let pairing = response
            .split_once("\r\n\r\n")
            .filter(|(headers, _)| headers.starts_with("HTTP/1.0 200 "))
            .and_then(|(_, body)| serde_json::from_str::<Pairing>(body).ok())
            .filter(|p| p.console == self.mode.console_version() && p.tailnet_actor.as_deref() == tailnet_actor)
            .ok_or_else(|| Error::new(Code::InvalidState, "incompatible dashboard service or changed user; stop the foreground server and run trk dashboard again"))?;
        self.open(pairing)
    }

    pub fn open(self, pairing: Pairing) -> Result<()> {
        let valid = match self.mode {
            Mode::Local => pairing
                .origin
                .strip_prefix("http://127.0.0.1:")
                .and_then(|s| s.parse::<u16>().ok())
                .is_some_and(|port| port != 0),
            Mode::Tailscale => super::tailscale::valid_origin(&pairing.origin),
        };
        if !valid
            || pairing.code.len() != 32
            || !pairing.code.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::new(
                Code::InvalidState,
                "invalid browser pairing response",
            ));
        }
        let mut url = format!("{}/", pairing.origin);
        if let Some(id) = self.repo {
            url.push_str("#repo=");
            url.push_str(&id);
        }
        writeln!(std::io::stdout(), "{url}")?;
        if let Some(actor) = pairing.tailnet_actor {
            eprintln!(
                "WARNING: Full dashboard access as {actor}. Pairing can authorize code execution on this host. Pair trusted devices only."
            );
        } else if self.mode == Mode::Tailscale {
            eprintln!("Tailnet: read only (no home user email configured).");
        }
        if std::io::stderr().is_terminal() {
            eprintln!("One-use pairing code (60s): {}", pairing.code);
        } else {
            let flag = match self.mode {
                Mode::Local => "",
                Mode::Tailscale => " --tailscale",
            };
            eprintln!(
                "Run trk dashboard{flag} --no-open in a private terminal for a pairing code."
            );
        }
        if !self.no_open {
            match crate::dashboard::open_url(&url) {
                Ok(mut child) => {
                    // Some desktop openers wait for the browser. Don't block HTTP startup.
                    std::thread::spawn(move || {
                        if !child.wait().is_ok_and(|status| status.success()) {
                            eprintln!("Could not open browser; open the URL above manually.");
                        }
                    });
                }
                Err(e) => eprintln!("Could not open browser ({e}); open the URL above manually."),
            }
        }
        Ok(())
    }
}
