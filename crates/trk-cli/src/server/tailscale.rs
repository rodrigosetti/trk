//! Tailscale owns TLS and the tailnet listener. Its foreground CLI owns a
//! `WatchIPNBus` session: closing that process removes just its own config.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};
use trk_core::{Code, Error, Result};

// Reserve a distinct browser origin, outside Funnel's 443/8443/10000 ports.
const PORT: u16 = 8444;
const STATUS: &str =
    "Cannot check Tailscale; start it, sign in and check `tailscale status` and CLI permissions";
const CONFIG: &str = "Cannot verify Tailscale Serve configuration; check `tailscale serve status --json`, permissions and CLI version";
const CONFLICT: &str = "Conflicting Tailscale Serve or Funnel on port 8444; inspect `tailscale serve status` and free that port first";
const STOPPED: &str = "Tailscale Serve stopped or failed to start; check Serve permissions, HTTPS certificates and `tailscale serve status`";

fn error(message: &'static str) -> Error {
    Error::new(Code::InvalidState, message)
}

fn command() -> Command {
    let mut cmd = Command::new("tailscale");
    // No interactive changes, child output (including authorization links), or
    // background configuration. Cancellation also tears down a partial start.
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

async fn query<T: serde::de::DeserializeOwned>(args: &[&str], failure: &'static str) -> Result<T> {
    let mut cmd = command();
    let child = cmd
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                error("Install the Tailscale CLI and put `tailscale` on PATH to use --tailscale")
            }
            std::io::ErrorKind::PermissionDenied => {
                error("Permission denied running `tailscale`; check CLI executable permissions")
            }
            _ => error(failure),
        })?;
    let out = timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .map_err(|_| error(failure))?
        .map_err(|_| error(failure))?;
    if !out.status.success() {
        return Err(error(failure));
    }
    serde_json::from_slice(&out.stdout).map_err(|_| error(failure))
}

fn valid_name(name: &str) -> bool {
    name.len() <= 253
        && name.ends_with(".ts.net")
        && name.split('.').count() >= 4
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

pub(super) fn valid_origin(origin: &str) -> bool {
    origin
        .strip_prefix("https://")
        .and_then(|s| s.strip_suffix(&format!(":{PORT}")))
        .is_some_and(valid_name)
}

async fn host() -> Result<String> {
    let status: Value = query(&["status", "--json", "--peers=false"], STATUS).await?;
    if status["BackendState"] != "Running" || status["Self"]["Online"] != true {
        return Err(error(STATUS));
    }
    let name = status["Self"]["DNSName"].as_str().unwrap_or_default();
    let name = name.strip_suffix('.').unwrap_or(name);
    if !valid_name(name)
        || status["CurrentTailnet"]["MagicDNSEnabled"] != true
        || !status["CertDomains"]
            .as_array()
            .is_some_and(|names| names.iter().any(|n| n == name))
    {
        return Err(error(
            "Enable MagicDNS and HTTPS certificates in the Tailscale admin console and check this device's .ts.net name",
        ));
    }
    Ok(format!("{name}:{PORT}"))
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
struct Config {
    #[serde(rename = "TCP")]
    tcp: HashMap<u16, Value>,
    web: HashMap<String, Value>,
    allow_funnel: HashMap<String, bool>,
    foreground: HashMap<String, Config>,
    // Services use separate virtual IP addresses, not the node's listener.
    #[serde(rename = "Services")]
    _services: HashMap<String, Value>,
}

impl Config {
    fn uses_port(&self) -> bool {
        self.tcp.contains_key(&PORT)
            || self.web.keys().chain(self.allow_funnel.keys()).any(|hp| {
                hp.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok()) == Some(PORT)
            })
    }

    // Before starting, the entire node port must be free. Afterwards the only
    // listener there must be a foreground HTTPS proxy to this exact socket.
    fn check(&self, expected: Option<(&str, &str)>) -> Result<bool> {
        if self.uses_port() {
            return Err(error(CONFLICT));
        }
        let mut found = false;
        for fg in self.foreground.values() {
            if !fg.foreground.is_empty() {
                return Err(error(CONFIG));
            }
            if !fg.uses_port() {
                continue;
            }
            let Some((host, target)) = expected else {
                return Err(error(CONFLICT));
            };
            if found
                || !fg.allow_funnel.is_empty()
                || fg.tcp.len() != 1
                || fg.web.len() != 1
                || fg.tcp.get(&PORT) != Some(&json!({"HTTPS":true}))
                || fg.web.get(host) != Some(&json!({"Handlers":{"/":{"Proxy":target}}}))
            {
                return Err(error(CONFLICT));
            }
            found = true;
        }
        Ok(found)
    }
}

async fn config() -> Result<Config> {
    query(&["serve", "status", "--json"], CONFIG).await
}

pub(super) struct Serve {
    pub host: String,
    target: String,
    child: Child,
}

impl Serve {
    pub(super) async fn start(addr: SocketAddr) -> Result<Self> {
        let host = host().await?;
        config().await?.check(None)?;
        let target = format!("http://{addr}");
        let mut child = command()
            .args(["serve", &format!("--https={PORT}"), &target])
            .process_group(0)
            .spawn()
            .map_err(|_| error(STOPPED))?;
        let ready = async {
            loop {
                if config().await?.check(Some((&host, &target)))? {
                    return Ok::<(), Error>(());
                }
                sleep(Duration::from_millis(150)).await;
            }
        };
        tokio::select! {
            biased;
            _ = child.wait() => return Err(error(STOPPED)),
            result = timeout(Duration::from_secs(8), ready) => result.map_err(|_| error(STOPPED))??,
        }
        Ok(Self {
            host,
            target,
            child,
        })
    }

    pub(super) async fn watch(&mut self) -> Error {
        let verify = async {
            loop {
                sleep(Duration::from_secs(30)).await;
                match config()
                    .await
                    .and_then(|c| c.check(Some((&self.host, &self.target))))
                {
                    Ok(true) => (),
                    Ok(false) => return error(STOPPED),
                    Err(e) => return e,
                }
            }
        };
        tokio::select! {
            _ = self.child.wait() => error(STOPPED),
            e = verify => e,
        }
    }
}
