//! A delegation runtime whose `codex-acp` is the stand-in agent, for the crate's tests.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::time::timeout;

use crate::DelegateRequest;
use crate::DelegationEvent;
use crate::DelegationRecord;
use crate::DelegationStore;
use crate::ExecutorManager;
use crate::Strategy;

pub(crate) const WAIT: Duration = Duration::from_secs(10);

/// A folder whose `codex-acp` runs the stand-in agent.
pub(crate) struct Harness {
    _bin: tempfile::TempDir,
    pub(crate) data: tempfile::TempDir,
    pub(crate) log: tempfile::NamedTempFile,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) manager: ExecutorManager,
}

pub(crate) fn harness() -> Harness {
    let bin = tempfile::tempdir().expect("bin");
    let stand_in =
        codex_utils_cargo_bin::find_resource!("tests/stand_in_agent.py").expect("stand-in agent");
    // Each adapter runs the stand-in; with $STAND_IN_WIRE set, it also keeps what JT sent it.
    for name in ["codex-acp", "claude-agent-acp", "gemini"] {
        let adapter = bin.path().join(name);
        std::fs::write(
            &adapter,
            format!(
                "#!/bin/sh\nif [ -n \"$STAND_IN_WIRE\" ]; then\n  tee -a \"$STAND_IN_WIRE\" | \
                 python3 -I '{stand_in}' \"$@\"\nelse\n  exec python3 -I '{stand_in}' \"$@\"\nfi\n",
                stand_in = stand_in.display()
            ),
        )
        .expect("adapter");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755))
                .expect("mode");
        }
    }
    let log = tempfile::NamedTempFile::new().expect("log");
    let system_path = std::env::var("PATH").unwrap_or_default();
    let env = BTreeMap::from([
        (
            "PATH".to_string(),
            format!("{}:{system_path}", bin.path().display()),
        ),
        ("STAND_IN_LOG".to_string(), log.path().display().to_string()),
    ]);
    let data = tempfile::tempdir().expect("data");
    let manager = ExecutorManager::new(
        DelegationStore::new(data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    Harness {
        _bin: bin,
        data,
        log,
        env,
        manager,
    }
}

impl Harness {
    pub(crate) fn request(&self, instruction: &str, strategy: Strategy) -> DelegateRequest {
        DelegateRequest {
            call_id: None,
            call_arguments: None,
            executor: "codex".to_string(),
            conversation_id: Some("conversation-1".to_string()),
            cwd: self.data.path().to_path_buf(),
            instruction: instruction.to_string(),
            attachments: Vec::new(),
            strategy,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: crate::Authority::AskUser,
            env: self.env.clone(),
            agent: None,
        }
    }

    pub(crate) fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.log.path())
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

/// The params of each `method` request JT sent, as the adapters kept them in `wire`.
pub(crate) fn sent(wire: &Path, method: &str) -> Vec<serde_json::Value> {
    std::fs::read_to_string(wire)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["method"] == method)
        .map(|message| message["params"].clone())
        .collect()
}

/// JT's own MCP server as the stand-in provider gives it: one fresh grant per call, numbered,
/// with the records it was asked for.
pub(crate) fn tools_provider() -> (crate::ToolsProvider, Arc<std::sync::Mutex<Vec<String>>>) {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let provider: crate::ToolsProvider = Arc::new(move |record: &DelegationRecord| {
        let mut asked = seen.lock().expect("asked");
        asked.push(record.id.clone());
        Some(crate::JtServer {
            url: "http://127.0.0.1:9/mcp".to_string(),
            token: format!("grant-{}", asked.len()),
        })
    });
    (provider, asked)
}

/// An agent JT serves itself whose turn runs until JT's backend ends it, as a worker's does when
/// JT closes.
pub(crate) struct StandInWorker {
    pub(crate) ended: Arc<tokio::sync::Notify>,
    pub(crate) turns: tokio::sync::mpsc::UnboundedSender<(String, String)>,
}

impl crate::InProcessAgent for StandInWorker {
    fn serve(
        &self,
        mut from_client: tokio::sync::mpsc::UnboundedReceiver<String>,
        to_client: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let ended = Arc::clone(&self.ended);
        let turns = self.turns.clone();
        Box::pin(async move {
            loop {
                let line = tokio::select! {
                    _ = ended.notified() => return,
                    line = from_client.recv() => match line {
                        Some(line) => line,
                        None => return,
                    },
                };
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let result = match message["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocolVersion": crate::protocol::PROTOCOL_VERSION,
                        "agentCapabilities": { "loadSession": false },
                    }),
                    Some("session/new") => serde_json::json!({ "sessionId": "worker-session" }),
                    Some(method @ ("session/prompt" | "session/cancel")) => {
                        turns
                            .send((
                                method.to_string(),
                                message["params"]["sessionId"].as_str().unwrap().to_string(),
                            ))
                            .expect("observe the running turn and its cancellation");
                        continue;
                    }
                    // The turn runs on; notifications need no answer.
                    _ => continue,
                };
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": result,
                });
                if to_client.send(reply.to_string()).is_err() {
                    return;
                }
            }
        })
    }
}

/// The delegation's record once `done` holds for it.
pub(crate) async fn until(
    events: &mut broadcast::Receiver<DelegationEvent>,
    done: impl Fn(&DelegationRecord) -> bool,
) -> DelegationRecord {
    let mut last = None;
    let found = timeout(WAIT, async {
        loop {
            if let Ok(DelegationEvent::Changed(record)) = events.recv().await {
                if done(&record) {
                    return *record;
                }
                last = Some(record);
            }
        }
    })
    .await;
    match found {
        Ok(record) => record,
        Err(_) => panic!("the delegation never got there; last seen: {last:#?}"),
    }
}

/// Waits for the executor's first report of progress: its turn is running.
pub(crate) async fn until_working(events: &mut broadcast::Receiver<DelegationEvent>) {
    let reported = timeout(WAIT, async {
        loop {
            if let Ok(DelegationEvent::Update { .. }) = events.recv().await {
                return;
            }
        }
    })
    .await;
    assert!(reported.is_ok(), "the executor never reported progress");
}
