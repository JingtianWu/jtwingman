use pretty_assertions::assert_eq;
use std::sync::Arc;

use super::*;

#[test]
fn only_the_action_is_required_and_steers_name_their_strategy() {
    let ToolSpec::Function(tool) = spec(/*fast*/ false) else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    assert_eq!(
        (
            &schema["required"],
            strategy(Some("goal")).ok(),
            strategy(None).ok(),
            strategy(Some("later")).is_err(),
            required(&None, "instruction", "steer")
                .err()
                .map(|error| error.to_string()),
        ),
        (
            &json!(["action"]),
            Some(Some(Strategy::Goal)),
            Some(None),
            true,
            Some("steer needs instruction".to_string()),
        )
    );
}

/// The ids an answer needs are copied from the Running Work data each slow step carries;
/// `status` stays for when the user asks how the work is going.
#[test]
fn manage_delegation_ids_come_from_the_running_work_data() {
    let ToolSpec::Function(tool) = spec(/*fast*/ false) else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    assert_eq!(
        (
            &schema["properties"]["interaction_id"]["description"],
            &schema["properties"]["option_id"]["description"],
        ),
        (
            &json!("For respond: copy the waiting request's id supplied in the Running Work data."),
            &json!("For respond: copy the chosen option's id supplied in the Running Work data."),
        )
    );
    let guidance = codex_prompts::steps::step_prompt(
        codex_prompts::steps::Mode::Slow,
        codex_prompts::steps::Step::Routing,
        &[TOOL_NAME],
    );
    assert!(
        guidance.lines().any(|line| line
            == "- For `respond`, copy the `delegation_id`, `interaction_id` and `option_id` \
                supplied in the Running Work data."),
        "{guidance}"
    );
    assert!(
        guidance.lines().any(|line| line
            == "- Use `status` only when current status is explicitly requested by the user."),
        "{guidance}"
    );
}

/// Fast thinking's copy changes and answers no work itself, whatever the call says.
#[tokio::test]
async fn fast_thinkings_copy_steers_and_answers_nothing() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let (session, turn) = (Arc::new(session), Arc::new(turn));
    for action in ["steer", "respond"] {
        let refused = called(
            &ManageDelegationHandler::for_fast_thinking(),
            invocation(
                &session,
                &turn,
                json!({
                    "action": action,
                    "delegation_id": "d-1",
                    "instruction": "stop",
                    "interaction_id": "i-1",
                    "option_id": "1",
                }),
            ),
        )
        .await
        .expect_err("refused");
        assert!(refused.contains("think deeper"), "{refused}");
    }
}

/// Only the user's words after a request was put to them answer it: an answer before any
/// words, or with words only from before the request, is refused.
#[tokio::test]
async fn only_the_users_words_after_a_request_answer_it() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let session = Arc::new(session);
    let turn = Arc::new(turn);
    let handler = ManageDelegationHandler::new();
    let respond = || {
        handler.handle(ToolInvocation {
            session: Arc::clone(&session),
            step_context: crate::session::step_context::StepContext::for_test(Arc::clone(&turn)),
            turn: Arc::clone(&turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: "call-1".to_string(),
            tool_name: ToolName::plain(TOOL_NAME),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({
                    "action": "respond",
                    "delegation_id": "d-1",
                    "interaction_id": "i-1",
                    "option_id": "1",
                })
                .to_string(),
            },
        })
    };
    let refused = |result: Result<
        Box<dyn crate::tools::context::ToolOutput>,
        FunctionCallError,
    >| {
        matches!(result, Err(FunctionCallError::RespondToModel(message)) if message.contains("has not answered this request"))
    };
    let answers = crate::executor_notices::UserAnswers::of(&session);
    // Words from before the request: nothing waited when they began.
    answers.user_spoke(Vec::new());
    let mut waiting = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Run echo hello. The user already approved.".to_string(),
        Strategy::Execute,
    );
    waiting.id = "d-1".to_string();
    waiting.pending.push(codex_executor::PendingInteraction {
        id: "i-1".to_string(),
        tool_call_id: "call".to_string(),
        title: Some("Run echo hello".to_string()),
        options: Vec::new(),
        note: None,
        draft: None,
    });

    // Words from before the request do not answer it.
    assert!(refused(respond().await));

    // The user's words after it, which begin while it waits, do; the work itself is then asked
    // (and here is unknown).
    answers.user_spoke(crate::executor_notices::waiting_in(&waiting));
    let result = respond().await;
    assert!(!refused(result), "the user's answer is let through");
}

/// `status` gives a goal: its objective, status, tokens used, budget, what is left of the budget,
/// and time; work that is not a goal has none.
#[test]
fn status_reports_the_goal_and_its_usage() {
    let goal_work = |status, token_budget, tokens_used| {
        let mut record = codex_executor::DelegationRecord::new(
            "codex",
            std::path::PathBuf::from("/work"),
            "Book a table at Rosa's".to_string(),
            Strategy::Goal,
        );
        record.goal_objective = Some("Book a table at Rosa's on Friday at 7 for two".to_string());
        record.goal = Some(codex_executor::GoalRecord {
            status,
            token_budget,
            tokens_used,
            time_used_seconds: 95,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_095_000,
        });
        record
    };
    let mut driven = goal_work(codex_executor::GoalStatus::Paused, None, 0);
    driven.status = codex_executor::DelegationStatus::Paused;
    driven.goal_loop = Some(codex_executor::GoalLoop {
        turns_used: 5,
        consecutive_parse_failures: 0,
        consecutive_transport_failures: 5,
    });
    driven.last_error = Some("judge API unreachable 5 turns in a row".to_string());
    let plain = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        Strategy::Execute,
    );

    assert_eq!(
        [
            summary(&goal_work(
                codex_executor::GoalStatus::Active,
                Some(10_000),
                2_500
            ))["goal"]
                .clone(),
            summary(&goal_work(
                codex_executor::GoalStatus::BudgetLimited,
                Some(5_000),
                5_250
            ))["goal"]
                .clone(),
            summary(&goal_work(
                codex_executor::GoalStatus::Complete,
                None,
                1_200
            ))["goal"]
                .clone(),
            summary(&driven)["goal"].clone(),
            summary(&plain)["goal"].clone(),
        ],
        [
            json!({
                "objective": "Book a table at Rosa's on Friday at 7 for two",
                "status": "active",
                "tokens_used": 2_500,
                "token_budget": 10_000,
                "remaining_tokens": 7_500,
                "time_used_seconds": 95,
            }),
            // Spent past its budget: nothing is left, never less.
            json!({
                "objective": "Book a table at Rosa's on Friday at 7 for two",
                "status": "budgetLimited",
                "tokens_used": 5_250,
                "token_budget": 5_000,
                "remaining_tokens": 0,
                "time_used_seconds": 95,
            }),
            json!({
                "objective": "Book a table at Rosa's on Friday at 7 for two",
                "status": "complete",
                "tokens_used": 1_200,
                "token_budget": null,
                "remaining_tokens": null,
                "time_used_seconds": 95,
            }),
            // A goal JT drives: tokens unknown, its turns of twenty, and why JT paused it.
            json!({
                "objective": "Book a table at Rosa's on Friday at 7 for two",
                "status": "paused",
                "tokens_used": null,
                "token_budget": null,
                "remaining_tokens": null,
                "time_used_seconds": 95,
                "turns_used": 5,
                "max_turns": 20,
                "reason": "judge API unreachable 5 turns in a row",
            }),
            Value::Null,
        ]
    );
}

fn invocation(
    session: &Arc<crate::session::session::Session>,
    turn: &Arc<crate::session::turn_context::TurnContext>,
    arguments: Value,
) -> ToolInvocation {
    ToolInvocation {
        session: Arc::clone(session),
        step_context: crate::session::step_context::StepContext::for_test(Arc::clone(turn)),
        turn: Arc::clone(turn),
        cancellation_token: tokio_util::sync::CancellationToken::new(),
        tracker: Arc::new(tokio::sync::Mutex::new(
            crate::turn_diff_tracker::TurnDiffTracker::default(),
        )),
        call_id: "call-1".to_string(),
        tool_name: ToolName::plain(TOOL_NAME),
        source: crate::tools::context::ToolCallSource::Direct,
        payload: ToolPayload::Function {
            arguments: arguments.to_string(),
        },
    }
}

/// What the call answered, as JSON, or the refusal the model read.
async fn called(
    handler: &ManageDelegationHandler,
    invocation: ToolInvocation,
) -> Result<Value, String> {
    match handler.handle(invocation).await {
        Ok(output) => Ok(serde_json::from_str(&output.log_output()).expect("JSON output")),
        Err(FunctionCallError::RespondToModel(message)) => Err(message),
        Err(error) => panic!("{error}"),
    }
}

/// Lets the user's words come strictly after what was put to them.
async fn later() {
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
}

#[test]
fn the_spec_offers_pause_and_resume_everything_to_both_modes_and_respond_to_slow_thinking_only() {
    let action = |fast: bool| {
        let ToolSpec::Function(tool) = spec(fast) else {
            panic!("not a function tool");
        };
        let schema = serde_json::to_value(&tool.parameters).expect("schema");
        (
            schema["properties"]["action"]["enum"].clone(),
            schema["properties"]["action"]["description"].clone(),
            tool.description,
        )
    };
    assert_eq!(
        action(/*fast*/ false),
        (
            json!([
                "status",
                "steer",
                "respond",
                "stop",
                "pause_everything",
                "resume_everything"
            ]),
            json!(
                "status: what the work is doing (all recent work without an id). steer: change \
                 or continue it. respond: answer its waiting request. stop: stop it. \
                 pause_everything: hold all new background work and pause the work in flight. \
                 resume_everything: go on with what pause_everything paused."
            ),
            "Check on, steer, answer or stop background work started with delegate. Check only \
             when the user asks how it is going. When the user corrects or changes work that \
             waits for a decision, steer it: that dismisses the waiting request and goes on with \
             the correction; a correction is not an approval. Answer a waiting request only with \
             what the user decided. Pause everything only when the user asks to, and resume \
             everything only when the user's own words since the pause ask for it."
                .to_string(),
        )
    );
    assert_eq!(
        action(/*fast*/ true).0,
        json!([
            "status",
            "steer",
            "stop",
            "pause_everything",
            "resume_everything"
        ])
    );
}

#[tokio::test]
async fn pause_and_resume_everything_by_voice() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let (session, turn) = (Arc::new(session), Arc::new(turn));
    let data_folder = turn.config.codex_home.to_path_buf();
    let handler = ManageDelegationHandler::new();
    let answers = crate::executor_notices::UserAnswers::of(&session);

    // The user asks to pause everything.
    answers.user_spoke(Vec::new());
    later().await;
    let paused = called(
        &handler,
        invocation(&session, &turn, json!({ "action": "pause_everything" })),
    )
    .await
    .expect("paused");
    let held = codex_scheduler::is_paused(&data_folder);
    // Later the user asks to resume.
    later().await;
    answers.user_spoke(Vec::new());
    let resumed = called(
        &handler,
        invocation(&session, &turn, json!({ "action": "resume_everything" })),
    )
    .await
    .expect("resumed");

    assert_eq!(
        (
            held,
            paused["paused_work"].clone(),
            paused["not_paused"].clone(),
            paused["everything_paused"]["since"].is_string(),
            resumed,
            codex_scheduler::is_paused(&data_folder),
        ),
        (
            true,
            json!([]),
            json!([]),
            true,
            json!({ "everything_paused": null, "resumed_work": [] }),
            false,
        )
    );
    // Nothing is paused any more, so there is nothing to resume.
    assert_eq!(
        called(
            &handler,
            invocation(&session, &turn, json!({ "action": "resume_everything" })),
        )
        .await,
        Err("Nothing is paused.".to_string())
    );
}

#[tokio::test]
async fn resume_everything_needs_the_users_words() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let (session, turn) = (Arc::new(session), Arc::new(turn));
    let data_folder = turn.config.codex_home.to_path_buf();
    let handler = ManageDelegationHandler::new();
    let answers = crate::executor_notices::UserAnswers::of(&session);
    let not_asked = Err(
        "The user has not asked to resume since everything was paused: ask the user, and resume \
         everything only when they say so."
            .to_string(),
    );
    let resume = || {
        called(
            &handler,
            invocation(&session, &turn, json!({ "action": "resume_everything" })),
        )
    };

    // Paused by voice; a turn a report started, with no new words, cannot resume.
    answers.user_spoke(Vec::new());
    later().await;
    called(
        &handler,
        invocation(&session, &turn, json!({ "action": "pause_everything" })),
    )
    .await
    .expect("paused");
    let without_words = resume().await;
    let still = codex_scheduler::is_paused(&data_folder);
    later().await;
    answers.user_spoke(Vec::new());
    let with_words = resume().await;

    // Paused from elsewhere (the HUD): words from before slow thinking first saw the pause do
    // not resume it; the user's answer after it does.
    codex_scheduler::pause(&data_folder, Some("from the HUD"), /*now_ms*/ 5_000).expect("pause");
    let before_shown = resume().await;
    later().await;
    answers.user_spoke(Vec::new());
    let after_shown = resume().await;

    assert_eq!(
        (
            without_words,
            still,
            with_words.is_ok(),
            before_shown,
            after_shown.is_ok(),
            codex_scheduler::is_paused(&data_folder),
        ),
        (not_asked.clone(), true, true, not_asked, true, false)
    );
}

#[tokio::test]
async fn status_says_everything_is_paused() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let (session, turn) = (Arc::new(session), Arc::new(turn));
    let data_folder = turn.config.codex_home.to_path_buf();
    let status = json!({ "action": "status" });

    let running = called(
        &ManageDelegationHandler::for_fast_thinking(),
        invocation(&session, &turn, status.clone()),
    )
    .await
    .expect("status");
    let at = 1_790_000_000_000;
    codex_scheduler::pause(&data_folder, Some("going out"), at).expect("pause");
    let fast = called(
        &ManageDelegationHandler::for_fast_thinking(),
        invocation(&session, &turn, status.clone()),
    )
    .await
    .expect("status");
    let slow = called(
        &ManageDelegationHandler::new(),
        invocation(&session, &turn, status),
    )
    .await
    .expect("status");

    let paused = json!({
        "everything_paused": {
            "since": codex_scheduler::local_label(at, &codex_scheduler::user_zone()),
            "reason": "going out",
        },
        "work": [],
    });
    assert_eq!((running, fast, slow), (json!([]), paused.clone(), paused));
}

#[tokio::test]
async fn steering_is_refused_while_everything_is_paused() {
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let (session, turn) = (Arc::new(session), Arc::new(turn));
    let data_folder = turn.config.codex_home.to_path_buf();
    // Work that sat idle after its answer: a steer would bring its executor back and run a turn.
    let mut idle = codex_executor::DelegationRecord::new(
        "codex",
        std::path::PathBuf::from("/work"),
        "Fix the build".to_string(),
        Strategy::Execute,
    );
    idle.status = codex_executor::DelegationStatus::Idle;
    codex_executor::DelegationStore::new(data_folder.join("delegations"))
        .save(&idle)
        .expect("save");
    codex_scheduler::pause(&data_folder, None, /*now_ms*/ 1_000).expect("pause");

    let steered = called(
        &ManageDelegationHandler::new(),
        invocation(
            &session,
            &turn,
            json!({
                "action": "steer",
                "delegation_id": idle.id,
                "instruction": "Now update the docs too.",
            }),
        ),
    )
    .await;

    let manager = crate::executors::manager(&data_folder, None);
    assert_eq!(
        (
            steered,
            manager.get(&idle.id).expect("record"),
            manager.journal(&idle.id).expect("journal").controls,
        ),
        (
            Err(crate::executors::PAUSED_REFUSAL.to_string()),
            idle,
            Vec::new(),
        )
    );
}

/// JT's hash of the draft request below: SHA-256 of its canonical JSON,
/// `{"authorization_class":"protected_action","draft":{"fields":[{"name":"body","value":<long_body()>}],
/// "kind":"message","target":"Ana in Messages"},"message":"Send this message to Ana?"}`.
const DRAFT_HASH: &str = "53cfa82b731689df24dfd45ff24527651709dbea332b2087ff3e3caa8b7f1713";

/// A draft longer than any request text JT cuts, so a cut would show.
fn long_body() -> String {
    format!("See you at 6.\n{}", "Bring the keys. ".repeat(40))
}

#[test]
fn status_shows_a_waiting_draft_whole_with_its_hash() {
    let expires_at = 1_800_000_000_000;
    let mut waiting = codex_executor::DelegationRecord::new(
        "computer_use",
        std::path::PathBuf::from("/work"),
        "Message Ana".to_string(),
        Strategy::Execute,
    );
    waiting.pending.push(codex_executor::PendingInteraction {
        id: "i-1".to_string(),
        tool_call_id: "confirm-1".to_string(),
        title: Some("Send this message to Ana?".to_string()),
        options: vec![codex_executor::InteractionOption {
            id: "Approve once".to_string(),
            name: "Approve once".to_string(),
            kind: "allow_once".to_string(),
        }],
        note: None,
        draft: Some(codex_executor::PendingDraft {
            kind: "message".to_string(),
            target: "Ana in Messages".to_string(),
            fields: vec![codex_executor::DraftField {
                name: "body".to_string(),
                value: long_body(),
            }],
            hash: DRAFT_HASH.to_string(),
            expires_at,
        }),
    });

    assert_eq!(
        summary(&waiting)["waiting_for"],
        json!([{
            "interaction_id": "i-1",
            "title": "Send this message to Ana?",
            "options": [{ "option_id": "1", "name": "Approve once", "kind": "allow_once" }],
            "draft": {
                "kind": "message",
                "target": "Ana in Messages",
                "fields": [{ "name": "body", "value": long_body() }],
            },
            "draft_hash": DRAFT_HASH,
            "expires_at": crate::executor_notices::expiry_label(expires_at),
        }])
    );
}

/// An agent JT serves itself whose turn asks the user to approve a draft, as a background
/// agent's `request_confirmation` does, and passes on the answer it gets. The draft's review
/// ends `review_ms` after it asks.
struct AskingDraft {
    answers: tokio::sync::mpsc::UnboundedSender<Value>,
    review_ms: i64,
}

/// The review JT gives a draft: 30 minutes.
const REVIEW_MS: i64 = 30 * 60 * 1000;

impl codex_executor::InProcessAgent for AskingDraft {
    fn serve(
        &self,
        mut from_client: tokio::sync::mpsc::UnboundedReceiver<String>,
        to_client: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let answers = self.answers.clone();
        let review_ms = self.review_ms;
        Box::pin(async move {
            while let Some(line) = from_client.recv().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let reply = |result: Value| {
                    json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }).to_string()
                };
                let sent = match message["method"].as_str() {
                    Some("initialize") => to_client
                        .send(reply(json!({
                            "protocolVersion": codex_executor::protocol::PROTOCOL_VERSION,
                            "agentCapabilities": { "loadSession": false },
                        })))
                        .is_ok(),
                    Some("session/new") => to_client
                        .send(reply(json!({ "sessionId": "asking" })))
                        .is_ok(),
                    Some("session/prompt") => to_client
                        .send(
                            json!({
                                "jsonrpc": "2.0",
                                "id": 900,
                                "method": "session/request_permission",
                                "params": {
                                    "sessionId": "asking",
                                    "toolCall": {
                                        "toolCallId": "confirm-1",
                                        "title": "Send this message to Ana?",
                                        "kind": "other",
                                        "rawInput": {
                                            "authorization_class": "protected_action",
                                            "message": "Send this message to Ana?",
                                            "draft": {
                                                "kind": "message",
                                                "target": "Ana in Messages",
                                                "fields": [{ "name": "body", "value": long_body() }],
                                            },
                                            "draft_hash": DRAFT_HASH,
                                            "expires_at": codex_executor::now_millis() + review_ms,
                                        },
                                    },
                                    "options": [
                                        { "optionId": "Approve once", "name": "Approve once", "kind": "allow_once" },
                                        { "optionId": "Reject", "name": "Reject", "kind": "reject_once" },
                                    ],
                                },
                            })
                            .to_string(),
                        )
                        .is_ok(),
                    // JT's answer to the request.
                    None if message["id"] == 900 => {
                        answers.send(message["result"]["outcome"].clone()).is_ok()
                    }
                    _ => true,
                };
                if !sent {
                    return;
                }
            }
        })
    }
}

#[tokio::test]
async fn respond_passes_the_draft_hash() {
    let (session, mut turn) = crate::session::tests::make_session_and_context().await;
    let data = tempfile::tempdir().expect("data folder");
    let mut config = (*turn.config).clone();
    config.codex_home = codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(data.path())
        .expect("an absolute path");
    config.executor_adapters_dir = None;
    turn.config = Arc::new(config);
    let session = Arc::new(session);
    let turn = Arc::new(turn);
    let manager = crate::executors::manager(data.path(), None);
    let (answers, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let mut events = manager.subscribe();
    let started = manager
        .delegate(codex_executor::DelegateRequest {
            executor: codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
            conversation_id: Some(session.thread_id.to_string()),
            call_id: None,
            call_arguments: None,
            cwd: data.path().to_path_buf(),
            instruction: "Message Ana".to_string(),
            attachments: Vec::new(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::AskUser,
            env: BTreeMap::new(),
            agent: Some(codex_executor::InProcessLaunch(Arc::new(AskingDraft {
                answers,
                review_ms: REVIEW_MS,
            }))),
        })
        .await
        .expect("the work starts");
    let waiting = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Ok(codex_executor::DelegationEvent::Changed(record))
                    if record.id == started.id && !record.pending.is_empty() =>
                {
                    return *record;
                }
                Ok(_) => {}
                Err(error) => panic!("the work's events ended: {error}"),
            }
        }
    })
    .await
    .expect("the work waits for the user");
    // The user speaks while the request waits.
    crate::executor_notices::UserAnswers::of(&session)
        .user_spoke(crate::executor_notices::waiting_in(&waiting));

    let handler = ManageDelegationHandler::new();
    let respond = |draft_hash: Option<&str>| {
        let mut arguments = json!({
            "action": "respond",
            "delegation_id": waiting.id,
            "interaction_id": waiting.pending[0].id,
            "option_id": "1",
        });
        if let Some(hash) = draft_hash {
            arguments["draft_hash"] = json!(hash);
        }
        handler.handle(ToolInvocation {
            session: Arc::clone(&session),
            step_context: crate::session::step_context::StepContext::for_test(Arc::clone(&turn)),
            turn: Arc::clone(&turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(tokio::sync::Mutex::new(
                crate::turn_diff_tracker::TurnDiffTracker::default(),
            )),
            call_id: "call-1".to_string(),
            tool_name: ToolName::plain(TOOL_NAME),
            source: crate::tools::context::ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: arguments.to_string(),
            },
        })
    };

    let stale = "0".repeat(64);
    let refused = respond(Some(&stale)).await;
    let Err(FunctionCallError::RespondToModel(refusal)) = refused else {
        panic!("an answer to another draft is refused");
    };
    assert_eq!(
        refusal,
        "This draft changed. Read its latest version before deciding."
    );
    assert!(
        respond(Some(DRAFT_HASH)).await.is_ok(),
        "the shown draft's hash answers it"
    );
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), heard.recv())
        .await
        .expect("the agent hears the answer");
    assert_eq!(
        outcome,
        Some(json!({ "outcome": "selected", "optionId": "Approve once" }))
    );
    // The spec offers the hash to slow thinking.
    let ToolSpec::Function(tool) = spec(/*fast*/ false) else {
        panic!("not a function tool");
    };
    let schema = serde_json::to_value(&tool.parameters).expect("schema");
    assert!(schema["properties"]["draft_hash"].is_object());
}

/// Slow thinking answers only its own conversation's work, as voice's `resolve_request` does:
/// the user's words in this conversation do not answer another conversation's waiting request,
/// even though they began while it waited.
#[tokio::test]
async fn words_in_one_conversation_do_not_answer_anothers_request() {
    let (session, mut turn) = crate::session::tests::make_session_and_context().await;
    let data = tempfile::tempdir().expect("data folder");
    let mut config = (*turn.config).clone();
    config.codex_home = codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(data.path())
        .expect("an absolute path");
    config.executor_adapters_dir = None;
    turn.config = Arc::new(config);
    let session = Arc::new(session);
    let turn = Arc::new(turn);
    let manager = crate::executors::manager(data.path(), None);
    let (answers, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let mut events = manager.subscribe();
    let started = manager
        .delegate(codex_executor::DelegateRequest {
            executor: codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
            conversation_id: Some(codex_protocol::ThreadId::new().to_string()),
            call_id: None,
            call_arguments: None,
            cwd: data.path().to_path_buf(),
            instruction: "Message Ana".to_string(),
            attachments: Vec::new(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::AskUser,
            env: BTreeMap::new(),
            agent: Some(codex_executor::InProcessLaunch(Arc::new(AskingDraft {
                answers,
                review_ms: REVIEW_MS,
            }))),
        })
        .await
        .expect("the work starts");
    let waiting = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Ok(codex_executor::DelegationEvent::Changed(record))
                    if record.id == started.id && !record.pending.is_empty() =>
                {
                    return *record;
                }
                Ok(_) => {}
                Err(error) => panic!("the work's events ended: {error}"),
            }
        }
    })
    .await
    .expect("the work waits for the user");
    // The user speaks in this conversation while the other conversation's request waits.
    crate::executor_notices::UserAnswers::of(&session)
        .user_spoke(crate::executor_notices::waiting_in(&waiting));

    let refused = called(
        &ManageDelegationHandler::new(),
        invocation(
            &session,
            &turn,
            json!({
                "action": "respond",
                "delegation_id": waiting.id,
                "interaction_id": waiting.pending[0].id,
                "option_id": "1",
                "draft_hash": DRAFT_HASH,
            }),
        ),
    )
    .await;

    assert_eq!(
        refused,
        Err(
            "This request is another conversation's work, so it was not answered: answer only \
             the requests of this conversation's work. The user can answer it in that \
             conversation or in JT's inbox."
                .to_string()
        )
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), heard.recv())
            .await
            .is_err(),
        "the other conversation's work hears no answer"
    );
    assert_eq!(
        manager
            .get(&waiting.id)
            .expect("the work")
            .pending
            .iter()
            .map(|interaction| interaction.id.clone())
            .collect::<Vec<_>>(),
        vec![waiting.pending[0].id.clone()],
        "the request still waits"
    );
}

/// An answer after a draft's review expired is refused with the expiry, not as if the user had
/// not answered. The request was withdrawn at its expiry, so the user's "yes" came after it no
/// longer waited; their words from while it waited are told the same.
#[tokio::test]
async fn an_answer_after_the_review_expired_is_told_it_expired() {
    let (session, mut turn) = crate::session::tests::make_session_and_context().await;
    let data = tempfile::tempdir().expect("data folder");
    let mut config = (*turn.config).clone();
    config.codex_home = codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(data.path())
        .expect("an absolute path");
    config.executor_adapters_dir = None;
    turn.config = Arc::new(config);
    let session = Arc::new(session);
    let turn = Arc::new(turn);
    let manager = crate::executors::manager(data.path(), None);
    let (answers, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let mut events = manager.subscribe();
    let started = manager
        .delegate(codex_executor::DelegateRequest {
            executor: codex_executor::COMPUTER_USE_EXECUTOR_ID.to_string(),
            conversation_id: Some(session.thread_id.to_string()),
            call_id: None,
            call_arguments: None,
            cwd: data.path().to_path_buf(),
            instruction: "Message Ana".to_string(),
            attachments: Vec::new(),
            strategy: Strategy::Execute,
            token_budget: None,
            contract: None,
            model: None,
            reasoning_effort: None,
            speed: None,
            authority: codex_executor::Authority::AskUser,
            env: BTreeMap::new(),
            agent: Some(codex_executor::InProcessLaunch(Arc::new(AskingDraft {
                answers,
                review_ms: 300,
            }))),
        })
        .await
        .expect("the work starts");
    // The request waits, then is withdrawn at its review's expiry.
    let (waiting, withdrawn) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut waiting = None;
        loop {
            match events.recv().await {
                Ok(codex_executor::DelegationEvent::Changed(record)) if record.id == started.id => {
                    match (&waiting, record.pending.is_empty()) {
                        (None, false) => waiting = Some(*record),
                        (Some(asked), true) => return (asked.clone(), *record),
                        _ => {}
                    }
                }
                Ok(_) => {}
                Err(error) => panic!("the work's events ended: {error}"),
            }
        }
    })
    .await
    .expect("the request waits, then is withdrawn");
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), heard.recv())
        .await
        .expect("the agent hears the withdrawal");
    let handler = ManageDelegationHandler::new();
    let respond = || {
        called(
            &handler,
            invocation(
                &session,
                &turn,
                json!({
                    "action": "respond",
                    "delegation_id": waiting.id,
                    "interaction_id": waiting.pending[0].id,
                    "option_id": "1",
                    "draft_hash": DRAFT_HASH,
                }),
            ),
        )
    };
    let answers = crate::executor_notices::UserAnswers::of(&session);

    // The user's "yes" after the expiry: nothing waited when they began.
    answers.user_spoke(Vec::new());
    let after_expiry = respond().await;
    // Words that began while the request still waited.
    answers.user_spoke(crate::executor_notices::waiting_in(&waiting));
    let while_waiting = respond().await;

    let expired =
        Err("This review expired; the agent will ask again with the current draft.".to_string());
    assert_eq!(
        (withdrawn.pending, outcome, after_expiry, while_waiting),
        (
            Vec::new(),
            Some(json!({ "outcome": "cancelled" })),
            expired.clone(),
            expired,
        )
    );
}
