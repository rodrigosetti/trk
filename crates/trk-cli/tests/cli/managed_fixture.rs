//! Real supervisor -> pinned Node SDK -> native HTTP -> __inbox -> Store fixture.
use super::rex_launch::Rex;
use super::*;
use trk_core::inbox::{ExecutionGrant, HostBinding, HostQualification, InboxEffect};

pub(super) struct Managed {
    pub rex: Rex,
    provider: std::process::Child,
    pub issue: String,
    pub run: String,
    pub actor: String,
}

impl Managed {
    pub fn new(schema2: bool, nested: bool, worktree: bool, worker: bool) -> Self {
        let rex = Rex::new(schema2, nested, worktree);
        let root = rex.e.dir.path();
        std::fs::write(root.join("provider.py"), include_str!("inbox_provider.py")).unwrap();
        let output = std::fs::File::create(root.join("provider.log")).unwrap();
        let provider = StdCommand::new("python3")
            .arg(root.join("provider.py"))
            .arg(root)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        let mut fixture = Self {
            rex,
            provider,
            issue: String::new(),
            run: String::new(),
            actor: String::new(),
        };
        fixture.until("native HTTP fixture readiness", || {
            fixture.file("address.json").is_some()
        });
        let endpoint = fixture
            .file("address.json")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        fixture.rex.enable_runtime(&endpoint);
        if worker {
            fixture.rex.worker();
        }
        fixture.issue = fixture.rex.issue();
        let response = if worker {
            fixture.rex.ok(&["worker", "tick", "research"])
        } else {
            fixture
                .rex
                .ok(&["run", &fixture.issue, "--model", "openai/gpt-4.1"])
        };
        fixture.until("production host registration", || {
            let history = fixture.rex.history(&fixture.issue);
            let Some(run) = history["runs"].as_array().and_then(|runs| runs.first()) else {
                return false;
            };
            fixture
                .rex
                .store()
                .read(None, |c| c.host_binding(run["id"].as_str().unwrap()))
                .unwrap()
                .is_some()
        });
        let history = fixture.rex.history(&fixture.issue);
        fixture.run = history["runs"][0]["id"].as_str().unwrap().into();
        fixture.actor = history["runs"][0]["actor"].as_str().unwrap().into();
        assert_eq!(history["state"], "claimed", "{response:#}");
        fixture
    }

    pub fn until(&self, description: &str, mut ready: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        while !ready() {
            assert!(
                std::time::Instant::now() < deadline,
                "{description}: bootstrap={} provider={}",
                std::fs::read_to_string(self.rex.e.dir.path().join("bootstrap.log"))
                    .unwrap_or_default(),
                std::fs::read_to_string(self.rex.e.dir.path().join("provider.log"))
                    .unwrap_or_default()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub fn file(&self, name: &str) -> Option<Value> {
        std::fs::read(self.rex.e.dir.path().join(name))
            .ok()
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }

    pub fn request(&self, number: usize) -> Value {
        let name = format!("request-{number}.json");
        self.until("native provider request", || self.file(&name).is_some());
        self.file(&name).unwrap()
    }

    pub fn respond(&self, number: usize, response: Value) {
        let root = self.rex.e.dir.path();
        let temp = root.join(format!("response-{number}.tmp"));
        std::fs::write(&temp, serde_json::to_vec(&response).unwrap()).unwrap();
        std::fs::rename(temp, root.join(format!("response-{number}.json"))).unwrap();
    }

    pub fn completed(&self, index: usize) -> Value {
        self.until("durable inbox completion", || {
            self.ledger()["messages"][index]["state"] == "completed"
        });
        self.ledger()["messages"][index].clone()
    }

    pub fn finish_briefing(&self) {
        self.request(1);
        self.respond(1, json!({"text":"Initial briefing understood."}));
        self.completed(0);
    }

    pub fn ledger(&self) -> Value {
        self.rex.ok(&["inbox", &self.issue])
    }
    pub fn history(&self) -> Value {
        self.rex.history(&self.issue)
    }
    pub fn binding(&self) -> HostBinding {
        self.rex
            .store()
            .read(None, |c| c.host_binding(&self.run))
            .unwrap()
            .unwrap()
    }
    pub fn signal(&self, signal: &str) {
        assert!(check_signal(self.binding().pid, signal));
    }
    pub fn send(&self, text: &str) -> Value {
        self.rex.ok(&["send", &self.issue, text])
    }
    pub fn revoke(&self) {
        self.rex
            .store()
            .write("human:fixture@example.com", false, |c| {
                c.inbox_revoke(&self.run, "explicit human revocation")
            })
            .unwrap();
    }
    pub fn expire(&self) {
        let output = self
            .rex
            .cmd()
            .env("TRK_NOW", "2099-01-01T00:00:00Z")
            .args(["--json", "note", &self.issue, "Expire the current lease"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    pub fn owner_effect(
        &self,
        binding: &HostBinding,
        grant: &ExecutionGrant,
        action: &InboxEffect,
    ) -> trk_core::error::Result<Value> {
        // Deliberately a direct real-owner assertion, NOT a fake SDK/broker E2E.
        // The binding and immutable grant came from the real production process.
        let mut store = self.rex.store();
        store.opts.host_qualification = Some(HostQualification {
            adapter: binding.adapter.clone(),
            version: binding.version.clone(),
            capabilities: binding.capabilities.clone(),
        });
        store.opts.host_process = Some(trk_core::system::ProcessIdentity {
            pid: binding.pid,
            birth: binding.birth.clone(),
        });
        store.opts.host_instance = Some(binding.instance_id.clone());
        store.write(&self.actor, false, |c| c.inbox_effect(grant, action))
    }
    pub fn configure(&self, change: impl FnOnce(&mut toml::Value)) {
        let path = self.rex.project.join(".trk/config.toml");
        let mut config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        change(&mut config);
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    }
}

impl Drop for Managed {
    fn drop(&mut self) {
        let _ = self.provider.kill();
        let _ = self.provider.wait();
    }
}
