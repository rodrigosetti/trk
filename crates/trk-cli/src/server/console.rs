use std::io::{IsTerminal, Write};

use trk_core::repository::Checkout;
use trk_core::{Code, Error, Result, Store};

use super::Mode;
use super::auth::Pairing;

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

    pub fn open(self, pairing: Pairing) -> Result<()> {
        if !self.mode.valid_origin(&pairing.origin)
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
