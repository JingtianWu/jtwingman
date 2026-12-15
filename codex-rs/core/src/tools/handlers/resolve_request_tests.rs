use std::sync::Arc;
use std::time::Duration;

use codex_executor::DelegationRecord;
use codex_executor::DelegationStatus;
use codex_executor::Strategy;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use serde_json::Value;
use tokio::sync::mpsc;

use super::*;
use crate::executor_notices;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::tools::context::ToolOutput;
use crate::tools::handlers::request_confirmation;

const WAIT: Duration = Duration::from_secs(10);

/// An agent JT serves itself whose turn asks the user once, under its call `tool_call_id`,
/// offering `options` (id and kind), and reports the option id the answer selects; the turn then
/// ends as usual.
struct AsksPermission {
    tool_call_id: &'static str,
    options: Vec<(&'static str, &'static str)>,
    /// The request's tool input; null for none.
    raw_input: Value,
    chosen: mpsc::UnboundedSender<String>,
}

impl codex_executor::InProcessAgent for AsksPermission {
    fn serve(
        &self,
        mut from_client: mpsc::UnboundedReceiver<String>,
        to_client: mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let options = self
            .options
            .iter()
            .map(|(id, kind)| json!({ "optionId": id, "name": id, "kind": kind }))
            .collect::<Vec<_>>();
        let chosen = self.chosen.clone();
        let tool_call_id = self.tool_call_id;
        let raw_input = self.raw_input.clone();
        Box::pin(async move {
            let reply = |id: &Value, result: Value| {
                json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
            };
            let mut prompt = None;
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let sent = match message["method"].as_str() {
                    Some("initialize") => reply(
                        &message["id"],
                        json!({
                            "protocolVersion": codex_executor::protocol::PROTOCOL_VERSION,
                            "agentCapabilities": { "loadSession": false },
                        }),
                    ),
                    Some("session/new") => {
                        reply(&message["id"], json!({ "sessionId": "asking-session" }))
                    }
                    Some("session/prompt") => {
                        prompt = Some(message["id"].clone());
                        json!({
                            "jsonrpc": "2.0",
                            "id": 900,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": "asking-session",
                                "toolCall": {
                                    "toolCallId": tool_call_id,
                                    "title": "Send the report",
                                    "rawInput": raw_input,
                                },
                                "options": options,
                            },
                        })
                        .to_string()
                    }
                    None if message["id"] == json!(900) => {
                        let option = message["result"]["outcome"]["optionId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let _ = chosen.send(option);
                        let Some(prompt) = prompt.take() else {
                            continue;
                        };
                        reply(&prompt, json!({ "stopReason": "end_turn" }))
                    }
                    _ => continue,
                };
                if to_client.send(sent).is_err() {
                    return;
                }
            }
        })
    }
}

/// A conversation whose data folder is a folder of the test's own, with its executor manager.
struct Conversation {
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    manager: ExecutorManager,
    home: tempfile::TempDir,
}

/// Background work that waits on the user.
struct Asking {
    delegation_id: String,
    interaction_id: String,
    /// The option ids the work is answered with.
    heard: mpsc::UnboundedReceiver<String>,
}

impl Conversation {
    async fn new() -> Self {
        let (session, mut turn) = crate::session::tests::make_session_and_context().await;
        let home = tempfile::tempdir().expect("data folder");
        let mut config = (*turn.config).clone();
        config.codex_home =
            AbsolutePathBuf::from_absolute_path(home.path()).expect("an absolute path");
        // The manager the tool reaches, by the same data folder.
        let manager = crate::executors::manager(config.codex_home.as_path(), None);
        turn.config = Arc::new(config);
        Self {
            session: Arc::new(session),
            turn: Arc::new(turn),
            manager,
            home,
        }
    }

    /// Background work of `conversation` whose request offers `options`, once it waits.
    async fn work_asking_in(
        &self,
        conversation: &str,
        options: Vec<(&'static str, &'static str)>,
    ) -> Asking {
        self.work_asking_under(conversation, "call-1", options)
            .await
    }

    /// Background work of `conversation` whose request, under its call `tool_call_id`, offers
    /// `options`, once it waits.
    async fn work_asking_under(
        &self,
        conversation: &str,
        tool_call_id: &'static str,
        options: Vec<(&'static str, &'static str)>,
    ) -> Asking {
        self.work_asking_with(conversation, tool_call_id, options, Value::Null)
            .await
    }

    /// Background work of `conversation` whose request, under its call `tool_call_id` and with
    /// the tool input `raw_input`, offers `options`, once it waits.
    async fn work_asking_with(
        &self,
        conversation: &str,
        tool_call_id: &'static str,
        options: Vec<(&'static str, &'static str)>,
        raw_input: Value,
    ) -> Asking {
        let (chosen, heard) = mpsc::unbounded_channel();
        let record = self
            .manager
            .delegate(codex_executor::DelegateRequest {
                executor: codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
                conversation_id: Some(conversation.to_string()),
                call_id: None,
                call_arguments: None,
                cwd: self.home.path().to_path_buf(),
                instruction: "Email Sam the report".to_string(),
                attachments: Vec::new(),
                strategy: Strategy::Execute,
                token_budget: None,
                contract: None,
                model: None,
                reasoning_effort: None,
                speed: None,
                authority: codex_executor::Authority::AskUser,
                env: Default::default(),
                agent: Some(codex_executor::InProcessLaunch(Arc::new(AsksPermission {
                    tool_call_id,
                    options,
                    raw_input,
                    chosen,
                }))),
            })
            .await
            .expect("delegate");
        let waiting = self
            .until(&record.id, |record| !record.pending.is_empty())
            .await;
        Asking {
            delegation_id: record.id,
            interaction_id: waiting.pending[0].id.clone(),
            heard,
        }
    }

    /// This conversation's background work whose request offers `options`, once it waits.
    async fn work_asking(&self, options: Vec<(&'static str, &'static str)>) -> Asking {
        self.work_asking_in(&self.session.thread_id.to_string(), options)
            .await
    }

    /// Delegation `id`'s record once `done` holds of it.
    async fn until(&self, id: &str, done: impl Fn(&DelegationRecord) -> bool) -> DelegationRecord {
        tokio::time::timeout(WAIT, async {
            loop {
                let record = self.manager.get(id).expect("record");
                if done(&record) {
                    return record;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the work gets there")
    }

    /// The user begins saying something now: it answers what waits now.
    fn user_speaks(&self) {
        UserAnswers::of(&self.session)
            .user_spoke(executor_notices::waiting_requests(&self.manager));
    }

    /// Calls the tool with `arguments`: its output, or why it was refused.
    async fn resolve(&self, arguments: Value) -> Result<Value, String> {
        ResolveRequestHandler
            .handle(ToolInvocation {
                session: Arc::clone(&self.session),
                step_context: crate::session::step_context::StepContext::for_test(Arc::clone(
                    &self.turn,
                )),
                turn: Arc::clone(&self.turn),
                cancellation_token: tokio_util::sync::CancellationToken::new(),
                tracker: Arc::new(tokio::sync::Mutex::new(
                    crate::turn_diff_tracker::TurnDiffTracker::default(),
                )),
                call_id: "call-resolve".to_string(),
                tool_name: ToolName::plain(TOOL_NAME),
                source: crate::tools::context::ToolCallSource::Direct,
                payload: ToolPayload::Function {
                    arguments: arguments.to_string(),
                },
            })
            .await
            .map(|output| serde_json::from_str(&output.log_output()).expect("JSON output"))
            .map_err(|error| error.to_string())
    }

    /// Resolves `asking`'s request with `decision`.
    async fn decide(&self, asking: &Asking, decision: &str) -> Result<Value, String> {
        self.resolve(json!({
            "decision": decision,
            "delegation_id": asking.delegation_id,
            "interaction_id": asking.interaction_id,
        }))
        .await
    }

    /// Whether `asking`'s request still waits.
    fn still_waits(&self, asking: &Asking) -> bool {
        self.manager
            .get(&asking.delegation_id)
            .expect("record")
            .pending
            .iter()
            .any(|interaction| interaction.id == asking.interaction_id)
    }
}

impl Asking {
    /// The option id the work was answered with.
    async fn answer(&mut self) -> String {
        tokio::time::timeout(WAIT, self.heard.recv())
            .await
            .expect("the work hears the answer")
            .expect("an answer")
    }

    /// Whether the work has heard no answer.
    fn unanswered(&mut self) -> bool {
        self.heard.try_recv().is_err()
    }
}

/// Codex's choices for a command: once, for the session, decline and cancel.
fn command_options() -> Vec<(&'static str, &'static str)> {
    vec![
        ("allow_once", "allow_once"),
        ("allow_for_session", "allow_always"),
        ("decline", "reject_once"),
        ("cancel", "reject_once"),
    ]
}

/// A background agent's choices for a routine action (`request_confirmation`).
fn routine_options() -> Vec<(&'static str, &'static str)> {
    vec![
        (request_confirmation::APPROVE_ONCE, "allow_once"),
        (request_confirmation::APPROVE_FOR_TASK, "allow_always"),
        (request_confirmation::REJECT, "reject_once"),
    ]
}

fn spec_schema() -> Value {
    let ToolSpec::Function(tool) = spec() else {
        panic!("not a function tool");
    };
    serde_json::to_value(&tool.parameters).expect("schema")
}

/// The call names one request by its kind's ids, with a known decision and nothing else.
#[test]
fn a_call_names_one_request_with_a_known_decision() {
    let target = |arguments: Value| {
        parse_arguments::<ResolveArgs>(&arguments.to_string())
            .and_then(|args| Target::of(&args))
            .map_err(|error| error.to_string())
    };
    assert_eq!(
        target(json!({ "decision": "reject", "delegation_id": "d-1", "interaction_id": "1" })),
        Ok(Target::TaskRequest {
            delegation_id: "d-1".to_string(),
            interaction_id: "1".to_string(),
        })
    );
    assert_eq!(
        target(json!({ "decision": "reject", "proposal_id": "p-1" })),
        Ok(Target::ScheduleProposal {
            proposal_id: "p-1".to_string(),
        })
    );
    for refused in [
        json!({ "decision": "approve_once" }),
        json!({ "decision": "approve_once", "delegation_id": "d-1" }),
        json!({ "decision": "approve_once", "delegation_id": "d-1", "interaction_id": " " }),
        json!({ "decision": "reject", "delegation_id": "d-1", "interaction_id": "1", "proposal_id": "p-1" }),
        json!({ "decision": "always_allow", "delegation_id": "d-1", "interaction_id": "1" }),
        json!({ "decision": "reject", "proposal_id": "p-1", "option_id": "1" }),
        json!({ "decision": "reject", "proposal_id": "p-1", "post_confirmation_request": "yes" }),
    ] {
        let result = target(refused.clone());
        assert!(
            matches!(&result, Err(message) if message.starts_with(crate::tools::handlers::INVALID_ARGUMENTS)),
            "{refused}: {result:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_yes_approves_once() {
    let conversation = Conversation::new().await;
    let mut asking = conversation.work_asking(command_options()).await;
    conversation.user_speaks();

    let result = conversation.decide(&asking, "approve_once").await;

    assert_eq!(
        result,
        Ok(json!({
            "state": "accepted",
            "message": "The approval was accepted and the task will resume.",
            "delegation_id": asking.delegation_id,
            "post_confirmation_request": false,
        }))
    );
    assert_eq!(asking.answer().await, "allow_once");
    assert!(!conversation.still_waits(&asking));
    let decision = spec_schema()["properties"]["decision"]["description"]
        .as_str()
        .expect("described")
        .to_string();
    assert!(
        decision.contains("a plain yes means approve_once"),
        "{decision}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_scope_only_when_offered() {
    let conversation = Conversation::new().await;
    let mut routine = conversation.work_asking(routine_options()).await;
    // A protected action offers no task scope.
    let mut protected = conversation
        .work_asking(vec![
            (request_confirmation::APPROVE_ONCE, "allow_once"),
            (request_confirmation::REJECT, "reject_once"),
        ])
        .await;
    conversation.user_speaks();

    assert!(
        conversation
            .decide(&routine, "approve_for_session")
            .await
            .is_ok()
    );
    assert_eq!(
        routine.answer().await,
        request_confirmation::APPROVE_FOR_TASK
    );

    // Those words answered one request; the user's next words answer the other.
    conversation.user_speaks();
    assert_eq!(
        conversation.decide(&protected, "approve_for_session").await,
        Err(
            "This protected action can only be approved once. Please approve it once or cancel."
                .to_string()
        )
    );
    assert!(protected.unanswered());
    assert!(conversation.still_waits(&protected));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_always_option_is_never_chosen_by_voice() {
    let conversation = Conversation::new().await;
    // Codex's MCP tool call choices: allow, allow for this session, always allow, cancel.
    let mut mcp = conversation
        .work_asking(vec![
            ("allow_once", "allow_once"),
            ("allow_session", "allow_always"),
            ("allow_always", "allow_always"),
            ("cancel", "reject_once"),
        ])
        .await;
    // Only a lasting allow and a decline.
    let mut lasting = conversation
        .work_asking(vec![
            ("allow_always", "allow_always"),
            ("decline", "reject_once"),
        ])
        .await;
    conversation.user_speaks();

    assert!(
        conversation
            .decide(&mcp, "approve_for_session")
            .await
            .is_ok()
    );
    assert_eq!(mcp.answer().await, "allow_session");

    // Those words answered one request; the user's next words answer the other.
    conversation.user_speaks();
    assert_eq!(
        conversation.decide(&lasting, "approve_once").await,
        Err(
            "This request offers no way to approve it once: think deeper to answer it.".to_string()
        )
    );
    assert_eq!(
        conversation.decide(&lasting, "approve_for_session").await,
        Err(
            "This protected action can only be approved once. Please approve it once or cancel."
                .to_string()
        )
    );
    assert!(lasting.unanswered());
    assert!(conversation.still_waits(&lasting));
    assert_eq!(
        spec_schema()["properties"]["decision"]["enum"],
        json!(["approve_once", "approve_for_session", "reject"])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_no_longer_pending_is_refused() {
    let conversation = Conversation::new().await;
    let mut asking = conversation.work_asking(routine_options()).await;
    // Another conversation's work waits too; it is not this conversation's to answer.
    let mut elsewhere = conversation
        .work_asking_in("another-conversation", routine_options())
        .await;
    conversation.user_speaks();
    assert!(conversation.decide(&asking, "approve_once").await.is_ok());
    assert_eq!(asking.answer().await, request_confirmation::APPROVE_ONCE);

    let no_match = Err("There is no matching pending approval.".to_string());
    assert_eq!(conversation.decide(&asking, "approve_once").await, no_match);
    assert_eq!(conversation.decide(&asking, "reject").await, no_match);
    assert_eq!(
        conversation
            .resolve(json!({
                "decision": "approve_once",
                "delegation_id": asking.delegation_id,
                "interaction_id": "no-such-request",
            }))
            .await,
        no_match
    );
    assert_eq!(
        conversation.decide(&elsewhere, "approve_once").await,
        no_match
    );
    assert!(elsewhere.unanswered());
    assert!(asking.unanswered(), "answered once only");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn words_before_the_request_do_not_answer_it() {
    let conversation = Conversation::new().await;
    // The user says something while nothing waits; then the work asks.
    conversation.user_speaks();
    let mut asking = conversation.work_asking(routine_options()).await;

    assert_eq!(
        conversation.decide(&asking, "approve_once").await,
        Err(
            "The user has not answered this request since it was put to them: ask the user, and \
             answer with what they say."
                .to_string()
        )
    );
    assert!(asking.unanswered());
    assert!(conversation.still_waits(&asking));

    // Words that begin while it waits answer it.
    conversation.user_speaks();
    assert!(conversation.decide(&asking, "approve_once").await.is_ok());
    assert_eq!(asking.answer().await, request_confirmation::APPROVE_ONCE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reject_declines_without_stopping_the_task() {
    let conversation = Conversation::new().await;
    // Codex's cancel comes first here: it stops Codex's turn, so a decline never picks it.
    let mut command = conversation
        .work_asking(vec![
            ("allow_once", "allow_once"),
            ("cancel", "reject_once"),
            ("decline", "reject_once"),
        ])
        .await;
    // A request whose only refusal is cancel.
    let mut cancel_only = conversation
        .work_asking(vec![
            ("allow_once", "allow_once"),
            ("cancel", "reject_once"),
        ])
        .await;
    conversation.user_speaks();

    assert_eq!(
        conversation.decide(&command, "reject").await,
        Ok(json!({
            "state": "accepted",
            "message": "The denial was accepted and the task will resume.",
            "delegation_id": command.delegation_id,
            "post_confirmation_request": false,
        }))
    );
    assert_eq!(command.answer().await, "decline");
    // Its turn goes on and ends by itself; nothing stopped it.
    let record = conversation
        .until(&command.delegation_id, |record| !record.status.is_working())
        .await;
    assert_eq!(record.status, DelegationStatus::Idle);

    // Those words answered one request; the user's next words answer the other.
    conversation.user_speaks();
    assert_eq!(
        conversation.decide(&cancel_only, "reject").await,
        Err(
            "This request offers no way to decline it and let its task go on: think deeper to \
             refuse or stop it."
                .to_string()
        )
    );
    assert!(cancel_only.unanswered());
    assert!(conversation.still_waits(&cancel_only));
}

/// A request to approve Ana's message, reviewed for half an hour; its hash is JT's (SHA-256 of
/// the canonical `{authorization_class, draft, message}`).
fn ana_draft() -> Value {
    json!({
        "authorization_class": "protected_action",
        "message": "Send this message to Ana?",
        "draft": {
            "kind": "message",
            "target": "Ana in Messages",
            "fields": [{ "name": "body", "value": "See you at 6.\nBring the keys." }],
        },
        "draft_hash": "784f8426f6044fa37baa6c787d1c71d0ccbbf05c3fbddd090ea55f04267f6f1b",
        "expires_at": codex_executor::now_millis() + 30 * 60 * 1000,
    })
}

/// Voice may decline a draft, which sends nothing and needs no hash, but approving one is slow
/// thinking's, which shows the draft and checks its version; the refusal says so, not that the
/// draft changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_declines_a_draft_and_leaves_approving_it_to_slow_thinking() {
    let conversation = Conversation::new().await;
    let options = vec![("Approve once", "allow_once"), ("Reject", "reject_once")];
    let thread = conversation.session.thread_id.to_string();
    let approving = conversation
        .work_asking_with(&thread, "confirm-1", options.clone(), ana_draft())
        .await;
    let mut declining = conversation
        .work_asking_with(&thread, "confirm-2", options, ana_draft())
        .await;
    conversation.user_speaks();

    assert_eq!(
        conversation.decide(&approving, "approve_once").await,
        Err(
            "This request asks the user to approve a draft, which only slow thinking shows and \
             checks: think deeper to approve it. Declining it needs no draft."
                .to_string()
        )
    );
    assert!(conversation.still_waits(&approving));
    assert_eq!(
        conversation.decide(&declining, "reject").await,
        Ok(json!({
            "state": "accepted",
            "message": "The denial was accepted and the task will resume.",
            "delegation_id": declining.delegation_id,
            "post_confirmation_request": false,
        }))
    );
    assert_eq!(declining.answer().await, "Reject");
}

/// The user's spoken "no" to a proposed schedule drops it; keeping one stays `schedule confirm`'s.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spoken_no_drops_a_schedule_proposal() {
    let conversation = Conversation::new().await;
    ScheduleHandler::new()
        .handle(ToolInvocation {
            session: Arc::clone(&conversation.session),
            step_context: crate::session::step_context::StepContext::for_test(Arc::clone(
                &conversation.turn,
            )),
            turn: Arc::clone(&conversation.turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: "create-1".to_string(),
            tool_name: ToolName::plain("schedule"),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({
                    "action": "create",
                    "name": "Stretch in an hour",
                    "when": { "kind": "in", "duration": "1h" },
                    "reminder": "Stretch",
                })
                .to_string(),
            },
        })
        .await
        .expect("a proposal");
    let open = |conversation: &Conversation| {
        ScheduleHandler::open_proposals(&conversation.session)
            .into_iter()
            .map(|proposal| proposal.proposal_id)
            .collect::<Vec<_>>()
    };
    let decline = json!({ "decision": "reject", "proposal_id": "create-1" });

    // No words since it was proposed.
    assert!(
        conversation
            .resolve(decline.clone())
            .await
            .is_err_and(|message| message.contains("has not answered this request"))
    );
    conversation.user_speaks();
    assert_eq!(
        conversation
            .resolve(json!({ "decision": "approve_once", "proposal_id": "create-1" }))
            .await,
        Err("A proposed schedule is kept with schedule confirm.".to_string())
    );
    assert_eq!(open(&conversation), vec!["create-1".to_string()]);

    assert_eq!(
        conversation.resolve(decline.clone()).await,
        Ok(json!({
            "state": "accepted",
            "message": "The denial was accepted and the schedule was not kept.",
            "proposal_id": "create-1",
            "post_confirmation_request": false,
        }))
    );
    assert_eq!(open(&conversation), Vec::<String>::new());
    assert_eq!(
        conversation.resolve(decline).await,
        Err("There is no matching pending approval.".to_string())
    );
    // Nothing was kept, and the user's next words no longer answer it.
    assert!(
        codex_scheduler::JobStore::new(conversation.home.path().join("schedules"))
            .list()
            .expect("the schedules can be read")
            .is_empty()
    );
    conversation.user_speaks();
    assert!(!UserAnswers::of(&conversation.session).answered_request("schedule:create-1"));
}

/// Slow thinking's call to an MCP tool its authority gate asks the user about.
struct GateAsking {
    question_id: String,
    /// What the gate decided once the question was answered.
    decision: tokio::task::JoinHandle<codex_protocol::protocol::ReviewDecision>,
}

impl Conversation {
    /// The active turn's gate asks about call `call-mcp` to the `mail` server's `send` tool, for
    /// `ask`'s reason; returns once the question waits.
    async fn gate_asks(&self, ask: crate::tools::authority::ToolCallAsk) -> GateAsking {
        *self.session.active_turn.lock().await = Some(crate::state::ActiveTurn::default());
        let decision = tokio::spawn({
            let session = Arc::clone(&self.session);
            let turn = Arc::clone(&self.turn);
            async move {
                crate::tools::authority::request_tool_call_user_approval(
                    &session,
                    &turn,
                    "call-mcp",
                    codex_protocol::protocol::AskForApproval::OnRequest,
                    &crate::tools::approvals::ApprovalAction::ToolCall {
                        id: "call-mcp".to_string(),
                        tool_name: "send".to_string(),
                        mcp_server: Some("mail".to_string()),
                        arguments: Some(json!({ "to": "sam" })),
                        ask,
                    },
                )
                .await
            }
        });
        GateAsking {
            question_id: self.turn_question_waiting().await,
            decision,
        }
    }

    /// The id of the active turn's question once one waits.
    async fn turn_question_waiting(&self) -> String {
        tokio::time::timeout(WAIT, async {
            loop {
                let waiting = crate::awaiting_user::awaiting_user_in(&self.session, &[]).await;
                if let Some(question_id) =
                    waiting.into_iter().find_map(|waiting| match waiting.ids {
                        RequestIds::TurnQuestion { question_id, .. } => Some(question_id),
                        RequestIds::ScheduleProposal { .. } | RequestIds::TaskRequest { .. } => {
                            None
                        }
                    })
                {
                    return question_id;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the question waits")
    }

    /// The user begins saying something while the active turn's question waits. The question
    /// opens its key just after it is kept, so this waits until the words bind to it.
    async fn user_speaks_to_the_question(&self) {
        let key = executor_notices::turn_question(&self.turn.sub_id, "call-mcp");
        tokio::time::timeout(WAIT, async {
            loop {
                self.user_speaks();
                if UserAnswers::of(&self.session).answered_request(&key) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the words answer the question");
    }

    /// Whether a question of the active turn still waits.
    async fn a_turn_question_waits(&self) -> bool {
        crate::awaiting_user::awaiting_user_in(&self.session, &[])
            .await
            .iter()
            .any(|waiting| matches!(waiting.ids, RequestIds::TurnQuestion { .. }))
    }

    /// Resolves the gate's question `question_id` of call `call-mcp` with `decision`.
    async fn decide_question(&self, question_id: &str, decision: &str) -> Result<Value, String> {
        self.resolve(json!({
            "decision": decision,
            "call_id": "call-mcp",
            "question_id": question_id,
        }))
        .await
    }
}

impl GateAsking {
    async fn decided(self) -> codex_protocol::protocol::ReviewDecision {
        tokio::time::timeout(WAIT, self.decision)
            .await
            .expect("the gate decides")
            .expect("the gate's task")
    }
}

/// An MCP server's per-call approval: the gate offers Allow and Deny only.
fn per_call() -> crate::tools::authority::ToolCallAsk {
    crate::tools::authority::ToolCallAsk::McpApprovalMode {
        approval_policy: codex_protocol::protocol::AskForApproval::OnRequest,
        session: false,
        always: false,
    }
}

/// An MCP server's approval that may be kept: the gate offers Allow, Allow for this session,
/// Always allow and Deny.
fn keepable() -> crate::tools::authority::ToolCallAsk {
    crate::tools::authority::ToolCallAsk::McpApprovalMode {
        approval_policy: codex_protocol::protocol::AskForApproval::OnRequest,
        session: true,
        always: true,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gate_question_is_answered_by_voice_once() {
    let conversation = Conversation::new().await;
    let asking = conversation.gate_asks(per_call()).await;
    let question_id = asking.question_id.clone();

    // No words since the gate asked.
    assert!(
        conversation
            .decide_question(&question_id, "approve_once")
            .await
            .is_err_and(|message| message.contains("has not answered this request"))
    );
    conversation.user_speaks_to_the_question().await;
    // This session's scope is not offered: the question still waits.
    assert_eq!(
        conversation
            .decide_question(&question_id, "approve_for_session")
            .await,
        Err(ONCE_ONLY.to_string())
    );
    assert!(conversation.a_turn_question_waits().await);

    assert_eq!(
        conversation
            .decide_question(&question_id, "approve_once")
            .await,
        Ok(json!({
            "state": "accepted",
            "message": "The approval was accepted and the task will resume.",
            "call_id": "call-mcp",
            "post_confirmation_request": false,
        }))
    );
    // The tool runs this time only.
    assert_eq!(
        asking.decided().await,
        codex_protocol::protocol::ReviewDecision::Approved
    );
    assert!(!conversation.a_turn_question_waits().await);
    assert_eq!(
        conversation
            .decide_question(&question_id, "approve_once")
            .await,
        Err(NO_MATCHING_REQUEST.to_string())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_allow_is_never_chosen_by_voice() {
    // The gate offers Always allow: this session's scope is the most voice approves.
    let conversation = Conversation::new().await;
    let asking = conversation.gate_asks(keepable()).await;
    conversation.user_speaks_to_the_question().await;
    let question_id = asking.question_id.clone();
    assert!(
        conversation
            .decide_question(&question_id, "approve_for_session")
            .await
            .is_ok()
    );
    assert_eq!(
        asking.decided().await,
        codex_protocol::protocol::ReviewDecision::ApprovedForSession
    );

    // A question whose only allow is lasting: voice can't approve it, only decline it.
    let conversation = Conversation::new().await;
    *conversation.session.active_turn.lock().await = Some(crate::state::ActiveTurn::default());
    let question_id = format!(
        "{}_call-mcp",
        crate::tools::authority::TOOL_CALL_APPROVAL_QUESTION_ID_PREFIX
    );
    let answered = tokio::spawn({
        let session = Arc::clone(&conversation.session);
        let turn = Arc::clone(&conversation.turn);
        let question_id = question_id.clone();
        async move {
            let option =
                |label: &str| codex_protocol::request_user_input::RequestUserInputQuestionOption {
                    label: label.to_string(),
                    description: String::new(),
                };
            session
                .request_user_input(
                    &turn,
                    "call-mcp".to_string(),
                    codex_protocol::request_user_input::RequestUserInputArgs {
                        questions: vec![
                            codex_protocol::request_user_input::RequestUserInputQuestion {
                                id: question_id,
                                header: "Approve tool call?".to_string(),
                                question: "Allow the mail MCP server to run tool \"send\"?"
                                    .to_string(),
                                is_other: false,
                                is_secret: false,
                                options: Some(vec![
                                    option(
                                        crate::tools::authority::TOOL_CALL_APPROVAL_ACCEPT_ALWAYS,
                                    ),
                                    option(crate::tools::authority::TOOL_CALL_APPROVAL_DENY),
                                ]),
                            },
                        ],
                        is_blocking: true,
                        auto_resolution_ms: None,
                    },
                )
                .await
                .map(|accepted| accepted.response)
        }
    });
    assert_eq!(conversation.turn_question_waiting().await, question_id);
    conversation.user_speaks_to_the_question().await;
    assert_eq!(
        conversation
            .decide_question(&question_id, "approve_once")
            .await,
        Err(
            "This request offers no way to approve it once: think deeper to answer it.".to_string()
        )
    );
    assert_eq!(
        conversation
            .decide_question(&question_id, "approve_for_session")
            .await,
        Err(ONCE_ONLY.to_string())
    );
    assert!(conversation.a_turn_question_waits().await);
    assert_eq!(
        conversation.decide_question(&question_id, "reject").await,
        Ok(json!({
            "state": "accepted",
            "message": "The denial was accepted and the task will resume.",
            "call_id": "call-mcp",
            "post_confirmation_request": false,
        }))
    );
    let response = tokio::time::timeout(WAIT, answered)
        .await
        .expect("the question is answered")
        .expect("the question's task");
    assert_eq!(
        response,
        Some(RequestUserInputResponse {
            answers: HashMap::from([(
                question_id,
                RequestUserInputAnswer {
                    answers: vec![crate::tools::authority::TOOL_CALL_APPROVAL_DENY.to_string()],
                },
            )]),
        })
    );
}

/// What a request the user's latest words don't answer gets.
const NOT_ANSWERED: &str = "The user has not answered this request since it was put to them: ask \
                            the user, and answer with what they say.";

impl Conversation {
    /// Calls `handler`, the tool `tool`, as call `call_id` with `arguments`: its output, or why
    /// it was refused.
    async fn call(
        &self,
        handler: &impl ToolExecutor<ToolInvocation>,
        tool: &str,
        call_id: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        handler
            .handle(ToolInvocation {
                session: Arc::clone(&self.session),
                step_context: crate::session::step_context::StepContext::for_test(Arc::clone(
                    &self.turn,
                )),
                turn: Arc::clone(&self.turn),
                cancellation_token: tokio_util::sync::CancellationToken::new(),
                tracker: Arc::new(tokio::sync::Mutex::new(
                    crate::turn_diff_tracker::TurnDiffTracker::default(),
                )),
                call_id: call_id.to_string(),
                tool_name: ToolName::plain(tool),
                source: crate::tools::context::ToolCallSource::Direct,
                payload: ToolPayload::Function {
                    arguments: arguments.to_string(),
                },
            })
            .await
            .map(|output| serde_json::from_str(&output.log_output()).expect("JSON output"))
            .map_err(|error| error.to_string())
    }

    /// Slow thinking proposes a reminder as call `call_id`, its proposal's id.
    async fn propose(&self, call_id: &str) {
        self.call(
            &ScheduleHandler::new(),
            "schedule",
            call_id,
            json!({
                "action": "create",
                "name": "Gym reminder",
                "when": { "kind": "in", "duration": "1h" },
                "reminder": "Go to the gym",
            }),
        )
        .await
        .expect("a proposal");
    }

    /// Keeps the proposal `proposal_id` with `handler`'s `schedule confirm`.
    async fn confirm(&self, handler: &ScheduleHandler, proposal_id: &str) -> Result<Value, String> {
        self.call(
            handler,
            "schedule",
            "call-confirm",
            json!({ "action": "confirm", "proposal_id": proposal_id }),
        )
        .await
    }

    /// The proposals still open, by id.
    fn open_proposals(&self) -> Vec<String> {
        ScheduleHandler::open_proposals(&self.session)
            .into_iter()
            .map(|proposal| proposal.proposal_id)
            .collect()
    }
}

/// A background agent's question asks for the user's own words. Voice never answers it as an
/// approval, so its continue never drops what the user said and its stop never ends the task
/// as a denial; slow thinking answers it. A stop any request offers is never a denial either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_not_resolved_as_an_approval() {
    let conversation = Conversation::new().await;
    let mut question = conversation
        .work_asking_under(
            &conversation.session.thread_id.to_string(),
            "needs_input",
            vec![("continue", "allow_once"), ("stop", "reject_once")],
        )
        .await;
    let mut stoppable = conversation
        .work_asking(vec![("allow_once", "allow_once"), ("stop", "reject_once")])
        .await;
    conversation.user_speaks();

    for decision in ["approve_once", "approve_for_session", "reject"] {
        assert_eq!(
            conversation.decide(&question, decision).await,
            Err(
                "This request is a question for the user, not an approval: think deeper to \
                 answer it with what the user said."
                    .to_string()
            ),
            "{decision}"
        );
    }
    assert!(question.unanswered());
    assert!(conversation.still_waits(&question));

    assert_eq!(
        conversation.decide(&stoppable, "reject").await,
        Err(
            "This request offers no way to decline it and let its task go on: think deeper to \
             refuse or stop it."
                .to_string()
        )
    );
    assert!(stoppable.unanswered());
    assert!(conversation.still_waits(&stoppable));
}

/// The user's words answer one request: once voice resolves one of two that waited, the same
/// words no longer answer the other, and the user's next words do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_answer_resolves_one_request_by_voice() {
    let conversation = Conversation::new().await;
    let mut first = conversation.work_asking(routine_options()).await;
    let mut second = conversation.work_asking(routine_options()).await;
    conversation.user_speaks();

    assert!(conversation.decide(&first, "approve_once").await.is_ok());
    assert_eq!(first.answer().await, request_confirmation::APPROVE_ONCE);
    assert_eq!(
        conversation.decide(&second, "approve_once").await,
        Err(NOT_ANSWERED.to_string())
    );
    assert!(second.unanswered());
    assert!(conversation.still_waits(&second));

    conversation.user_speaks();
    assert!(conversation.decide(&second, "approve_once").await.is_ok());
    assert_eq!(second.answer().await, request_confirmation::APPROVE_ONCE);
}

/// "Yes, and what's the weather?": voice resolves one request and hands the rest to slow
/// thinking. The "yes" was used, so slow thinking can neither answer another waiting request
/// nor keep its proposed schedule with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_used_answer_answers_nothing_for_slow_thinking() {
    let conversation = Conversation::new().await;
    conversation.propose("create-1").await;
    let mut order = conversation.work_asking(routine_options()).await;
    let mut other = conversation.work_asking(routine_options()).await;
    conversation.user_speaks();

    assert_eq!(
        conversation
            .resolve(json!({
                "decision": "approve_once",
                "delegation_id": order.delegation_id,
                "interaction_id": order.interaction_id,
                "post_confirmation_request": true,
            }))
            .await,
        Ok(json!({
            "state": "accepted",
            "message": "The approval was accepted and the task will resume.",
            "delegation_id": order.delegation_id,
            "post_confirmation_request": true,
        }))
    );
    assert_eq!(order.answer().await, request_confirmation::APPROVE_ONCE);

    // Slow thinking's turn for the rest of the words.
    assert_eq!(
        conversation
            .call(
                &crate::tools::handlers::ManageDelegationHandler::new(),
                "manage_delegation",
                "call-respond",
                json!({
                    "action": "respond",
                    "delegation_id": other.delegation_id,
                    "interaction_id": other.interaction_id,
                    "option_id": ExecutorManager::option_handle(0),
                }),
            )
            .await,
        Err(NOT_ANSWERED.to_string())
    );
    assert_eq!(
        conversation
            .confirm(&ScheduleHandler::new(), "create-1")
            .await,
        Err(
            "The user has not agreed since this was put to them: restate it, ask, and confirm \
             only after they agree."
                .to_string()
        )
    );
    assert!(other.unanswered());
    assert!(conversation.still_waits(&other));
    assert_eq!(conversation.open_proposals(), vec!["create-1".to_string()]);
}

/// Fast thinking's `schedule confirm` uses the words as a resolve does: they then answer no
/// request that waited with the proposal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fast_confirm_uses_the_answer() {
    let conversation = Conversation::new().await;
    conversation.propose("create-1").await;
    let mut asking = conversation.work_asking(routine_options()).await;
    conversation.user_speaks();

    let kept = conversation
        .confirm(&ScheduleHandler::for_fast_thinking(), "create-1")
        .await;
    assert!(
        kept.as_ref().is_ok_and(|kept| kept["kept"] == json!(true)),
        "{kept:?}"
    );
    assert_eq!(
        conversation.decide(&asking, "approve_once").await,
        Err(NOT_ANSWERED.to_string())
    );
    assert!(asking.unanswered());
    assert!(conversation.still_waits(&asking));
}

/// One resolution at a time: while one is under way, another is refused and its request still
/// waits; once it is done, the next one goes ahead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_resolution_under_way_is_refused() {
    let conversation = Conversation::new().await;
    let mut asking = conversation.work_asking(routine_options()).await;
    conversation.user_speaks();
    let resolving = conversation
        .session
        .services
        .thread_extension_data
        .get_or_init(Resolving::default);
    assert!(!resolving.0.swap(true, Ordering::SeqCst));
    let under_way = Resolution(resolving);

    assert_eq!(
        conversation.decide(&asking, "approve_once").await,
        Err("Another request is still being resolved.".to_string())
    );
    assert!(asking.unanswered());
    assert!(conversation.still_waits(&asking));

    drop(under_way);
    assert!(conversation.decide(&asking, "approve_once").await.is_ok());
    assert_eq!(asking.answer().await, request_confirmation::APPROVE_ONCE);
}
