use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use pretty_assertions::assert_eq;
use tokio::sync::broadcast;

use super::*;
use crate::DelegationEvent;
use crate::DelegationStore;
use crate::GoalWait;
use crate::test_support::Harness;
use crate::test_support::harness;
use crate::test_support::sent;

/// What the stand-in judge does when asked.
enum Answer {
    Verdict(Judgement),
    Deferred(tokio::sync::oneshot::Receiver<Judgement>),
    /// It never answers, as a judge whose call hangs.
    Never,
}

/// A judge that answers as scripted, then "continue" once the script runs out, and keeps what it
/// was asked: the goal, the contract and the executor's reply.
#[derive(Default)]
struct StandInJudge {
    answers: Mutex<VecDeque<Answer>>,
    asked: Mutex<Vec<(String, GoalContract, String)>>,
}

impl StandInJudge {
    fn answering(answers: Vec<Answer>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            asked: Mutex::default(),
        })
    }

    fn asked(&self) -> Vec<(String, GoalContract, String)> {
        self.asked.lock().expect("asked").clone()
    }
}

impl GoalJudge for StandInJudge {
    fn judge<'a>(
        &'a self,
        _delegation_id: &'a str,
        goal: &'a str,
        contract: &'a GoalContract,
        last_response: &'a str,
    ) -> Pin<Box<dyn Future<Output = Judgement> + Send + 'a>> {
        self.asked.lock().expect("asked").push((
            goal.to_string(),
            contract.clone(),
            last_response.to_string(),
        ));
        let answer = self.answers.lock().expect("answers").pop_front();
        Box::pin(async move {
            match answer {
                Some(Answer::Verdict(judgement)) => judgement,
                Some(Answer::Deferred(answer)) => answer.await.expect("judge answer"),
                Some(Answer::Never) => std::future::pending().await,
                None => verdict(GoalVerdict::Continue, "Keep going"),
            }
        })
    }
}

fn verdict(verdict: GoalVerdict, reason: &str) -> Judgement {
    Judgement {
        verdict,
        reason: reason.to_string(),
        parse_failed: false,
        transport_failed: false,
    }
}

fn says(judgement: GoalVerdict, reason: &str) -> Answer {
    Answer::Verdict(verdict(judgement, reason))
}

/// An answer the judge's parse could not read: it leaves the goal open and says so.
fn unreadable() -> Answer {
    Answer::Verdict(Judgement {
        verdict: GoalVerdict::Continue,
        reason: "judge reply was not JSON: \"maybe\"".to_string(),
        parse_failed: true,
        transport_failed: false,
    })
}

/// A harness whose Gemini CLI, like the real one, offers no goal control, with the prompts JT
/// sends kept in `wire`.
fn gemini() -> (Harness, tempfile::NamedTempFile) {
    let mut harness = harness();
    harness.env.insert("STAND_IN_NO_GOAL".into(), "1".into());
    let wire = tempfile::NamedTempFile::new().expect("wire");
    harness
        .env
        .insert("STAND_IN_WIRE".into(), wire.path().display().to_string());
    (harness, wire)
}

fn goal_request(harness: &Harness, instruction: &str) -> crate::DelegateRequest {
    let mut request = harness.request(instruction, Strategy::Goal);
    request.executor = crate::GEMINI_CLI_EXECUTOR_ID.to_string();
    request
}

/// The text of each prompt JT sent the executor.
fn prompts(wire: &tempfile::NamedTempFile) -> Vec<String> {
    sent(wire.path(), "session/prompt")
        .iter()
        .map(|params| {
            params["prompt"][0]["text"]
                .as_str()
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

/// Every record the delegation announces until `done` holds for one, which comes last.
async fn records_until(
    events: &mut broadcast::Receiver<DelegationEvent>,
    done: impl Fn(&DelegationRecord) -> bool,
) -> Vec<DelegationRecord> {
    let mut seen = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await {
                Ok(DelegationEvent::Changed(record)) => {
                    let finished = done(&record);
                    seen.push(*record);
                    if finished {
                        return;
                    }
                }
                Ok(DelegationEvent::Update { .. })
                | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    })
    .await;
    assert!(found.is_ok(), "the delegation never got there: {seen:#?}");
    seen
}

/// The record once the work has stopped going on: ended idle, or paused.
async fn until_settled(events: &mut broadcast::Receiver<DelegationEvent>) -> Vec<DelegationRecord> {
    records_until(events, |record| {
        matches!(
            record.status,
            DelegationStatus::Idle | DelegationStatus::Paused
        )
    })
    .await
}

fn goal_status(record: &DelegationRecord) -> Option<GoalStatus> {
    record.goal.map(|goal| goal.status)
}

fn turns(record: &DelegationRecord) -> Option<u32> {
    record.goal_loop.map(|state| state.turns_used)
}

#[tokio::test]
async fn done_ends_the_goal_met() {
    let (harness, wire) = gemini();
    let judge = StandInJudge::answering(vec![says(GoalVerdict::Done, "The table is booked")]);
    harness.manager.set_judge("conversation-1", judge.clone());
    let mut events = harness.manager.subscribe();

    harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let mut seen = until_settled(&mut events).await;
    let ended = seen.pop().expect("the end");

    // It works until the end, which is its one finish.
    assert_eq!(
        (
            seen.iter().all(|record| record.status.is_working()),
            ended.status,
            goal_status(&ended),
            turns(&ended),
            ended.last_error,
            prompts(&wire),
            judge.asked(),
        ),
        (
            true,
            DelegationStatus::Idle,
            Some(GoalStatus::Complete),
            Some(1),
            None,
            vec!["Book a table at Rosa's".to_string()],
            vec![(
                "Book a table at Rosa's".to_string(),
                GoalContract::default(),
                "Working on: Book a table at Rosa's".to_string(),
            )],
        )
    );
}

#[tokio::test]
async fn blocked_ends_it_blocked_not_done() {
    let (harness, wire) = gemini();
    let judge = StandInJudge::answering(vec![
        says(GoalVerdict::Continue, "No table yet"),
        says(GoalVerdict::Blocked, "Rosa's takes bookings only by phone"),
    ]);
    harness.manager.set_judge("conversation-1", judge);
    let mut events = harness.manager.subscribe();

    let started = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let ended = until_settled(&mut events).await.pop().expect("the end");

    // It stays open with its session, for the user's answer as a steer.
    assert_eq!(
        (
            ended.status,
            goal_status(&ended),
            ended.last_error.as_deref(),
            prompts(&wire).len(),
            ended.session_id,
        ),
        (
            DelegationStatus::Idle,
            Some(GoalStatus::Blocked),
            Some("judged unachievable: Rosa's takes bookings only by phone"),
            2,
            started.session_id,
        )
    );
}

#[tokio::test]
async fn continue_sends_the_continuation_with_the_reason() {
    let (harness, wire) = gemini();
    let judge = StandInJudge::answering(vec![
        says(GoalVerdict::Continue, "No confirmation yet"),
        says(
            GoalVerdict::Wait(GoalWait::Seconds(60)),
            "Rosa's opens bookings at noon",
        ),
        says(GoalVerdict::Done, "Confirmation R-118"),
    ]);
    harness.manager.set_judge("conversation-1", judge.clone());
    let contract = GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7".to_string(),
        verification: "A confirmation number from Rosa's".to_string(),
        ..GoalContract::default()
    };
    // The objective as `delegate` writes it, with its contract below.
    let objective = format!(
        "Book a table at Rosa's{CONTRACT_HEADING}{}",
        contract.block()
    );
    let mut request = goal_request(&harness, &objective);
    request.contract = Some(contract.clone());
    let mut events = harness.manager.subscribe();

    harness.manager.delegate(request).await.expect("delegate");
    let ended = until_settled(&mut events).await.pop().expect("the end");

    // The executor is told each reason with the goal and its contract; a wait is one more turn.
    let sent = prompts(&wire);
    let block = contract.block();
    assert_eq!(
        (goal_status(&ended), turns(&ended), sent.clone()),
        (
            Some(GoalStatus::Complete),
            Some(3),
            vec![
                objective,
                codex_prompts::goal::continuation_contract(
                    "No confirmation yet",
                    "Book a table at Rosa's",
                    &block,
                ),
                codex_prompts::goal::continuation_contract(
                    "Rosa's opens bookings at noon",
                    "Book a table at Rosa's",
                    &block,
                ),
            ],
        )
    );
    // The judge reads the goal without its contract, the contract apart, and each reply.
    assert_eq!(
        judge.asked(),
        sent.iter()
            .map(|prompt| (
                "Book a table at Rosa's".to_string(),
                contract.clone(),
                format!("Working on: {prompt}"),
            ))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_goal_without_a_contract_gets_the_plain_continuation() {
    let (harness, wire) = gemini();
    let judge = StandInJudge::answering(vec![
        says(GoalVerdict::Continue, "No confirmation yet"),
        says(GoalVerdict::Done, "Confirmation R-118"),
    ]);
    harness.manager.set_judge("conversation-1", judge);
    let mut events = harness.manager.subscribe();

    harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    until_settled(&mut events).await;

    assert_eq!(
        prompts(&wire),
        vec![
            "Book a table at Rosa's".to_string(),
            codex_prompts::goal::continuation("No confirmation yet", "Book a table at Rosa's"),
        ]
    );
}

#[tokio::test]
async fn twenty_turns_end_it_blocked() {
    let (harness, wire) = gemini();
    // The judge never finds it done.
    let judge = StandInJudge::answering(Vec::new());
    harness.manager.set_judge("conversation-1", judge.clone());
    let mut events = harness.manager.subscribe();

    harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let ended = until_settled(&mut events).await.pop().expect("the end");

    assert_eq!(
        (
            ended.status,
            goal_status(&ended),
            ended.last_error.as_deref(),
            turns(&ended),
            prompts(&wire).len(),
            judge.asked().len(),
        ),
        (
            DelegationStatus::Idle,
            Some(GoalStatus::Blocked),
            Some("turn budget exhausted (20/20)"),
            Some(20),
            20,
            20,
        )
    );
}

#[tokio::test]
async fn three_unparseable_verdicts_pause_it() {
    let (harness, wire) = gemini();
    // A readable answer between them starts the count again.
    let judge = StandInJudge::answering(vec![
        unreadable(),
        unreadable(),
        says(GoalVerdict::Continue, "No table yet"),
        unreadable(),
        unreadable(),
        unreadable(),
    ]);
    harness.manager.set_judge("conversation-1", judge);
    let mut events = harness.manager.subscribe();

    harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let ended = until_settled(&mut events).await.pop().expect("the end");

    assert_eq!(
        (
            ended.status,
            goal_status(&ended),
            ended.last_error.as_deref(),
            ended.goal_loop,
            prompts(&wire).len(),
        ),
        (
            DelegationStatus::Paused,
            Some(GoalStatus::Paused),
            Some("judge model returned unparseable output 3 turns in a row"),
            Some(GoalLoop {
                turns_used: 6,
                consecutive_parse_failures: 3,
                consecutive_transport_failures: 0,
            }),
            6,
        )
    );
}

#[tokio::test]
async fn five_unreachable_judgements_pause_it() {
    let (harness, wire) = gemini();
    // No judge was supplied for the conversation: each turn's judgement fails, and the goal
    // stays open until it pauses.
    let mut events = harness.manager.subscribe();

    harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let ended = until_settled(&mut events).await.pop().expect("the end");

    assert_eq!(
        (
            ended.status,
            goal_status(&ended),
            ended.last_error.as_deref(),
            ended.goal_loop,
            prompts(&wire).len(),
        ),
        (
            DelegationStatus::Paused,
            Some(GoalStatus::Paused),
            Some("judge API unreachable 5 turns in a row"),
            Some(GoalLoop {
                turns_used: 5,
                consecutive_parse_failures: 0,
                consecutive_transport_failures: 5,
            }),
            5,
        )
    );
}

#[tokio::test]
async fn resume_resets_the_turn_count() {
    let (harness, wire) = gemini();
    // Two turns go on; JT stops while the third is judged.
    let judge = StandInJudge::answering(vec![
        says(GoalVerdict::Continue, "No table yet"),
        says(GoalVerdict::Continue, "Still no table"),
        Answer::Never,
    ]);
    harness.manager.set_judge("conversation-1", judge.clone());
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    records_until(&mut events, |record| turns(record) == Some(3)).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while judge.asked().len() < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the third turn is judged");
    harness.manager.shutdown();

    let restarted = ExecutorManager::new(
        DelegationStore::new(harness.data.path().join("delegations")),
        None,
        BTreeMap::new(),
        None,
    );
    let interrupted = restarted.get(&started.id).expect("get");
    let judge = StandInJudge::answering(vec![says(GoalVerdict::Done, "The table is booked")]);
    restarted.set_judge("conversation-1", judge.clone());
    let mut events = restarted.subscribe();
    restarted
        .control(
            &started.id,
            crate::UserControl::Resume,
            DelegationStatus::Interrupted,
            &harness.env,
        )
        .await
        .expect("resume");
    let ended = until_settled(&mut events).await.pop().expect("the end");

    // The resumed goal's first turn is its first again: it looks again, then is judged.
    let look_again = crate::control::look_again(/*interrupted*/ true, &[]);
    assert_eq!(
        (
            interrupted.status,
            turns(&interrupted),
            ended.status,
            goal_status(&ended),
            turns(&ended),
            prompts(&wire).last().cloned(),
            judge.asked().len(),
        ),
        (
            DelegationStatus::Interrupted,
            Some(3),
            DelegationStatus::Idle,
            Some(GoalStatus::Complete),
            Some(1),
            Some(look_again),
            1,
        )
    );
}

#[tokio::test]
async fn a_goal_jt_drives_is_steered_to_new_words() {
    let (harness, wire) = gemini();
    let judge = StandInJudge::answering(vec![
        says(GoalVerdict::Blocked, "Rosa's is full on Friday"),
        says(GoalVerdict::Done, "Booked at Luigi's"),
    ]);
    harness.manager.set_judge("conversation-1", judge.clone());
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    until_settled(&mut events).await;

    let outcome = harness
        .manager
        .steer(
            &started.id,
            "Book a table at Luigi's instead".to_string(),
            /*strategy*/ None,
            &harness.env,
        )
        .await
        .expect("steer");
    let ended = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle && goal_status(record) == Some(GoalStatus::Complete)
    })
    .await
    .pop()
    .expect("the end");

    assert_eq!(
        (
            outcome,
            ended.goal_objective.as_deref(),
            goal_status(&ended),
            turns(&ended),
            prompts(&wire),
            judge.asked().last().map(|(goal, _, _)| goal.clone()),
        ),
        (
            crate::SteerOutcome::GoalSet,
            Some("Book a table at Luigi's instead"),
            Some(GoalStatus::Complete),
            Some(1),
            vec![
                "Book a table at Rosa's".to_string(),
                "Book a table at Luigi's instead".to_string(),
            ],
            Some("Book a table at Luigi's instead".to_string()),
        )
    );
}

#[tokio::test]
async fn a_rejected_plan_keeps_the_goal_running() {
    let (mut harness, wire) = gemini();
    harness.env.insert("STAND_IN_NO_OPTIONS".into(), "1".into());
    let (answer, pending) = tokio::sync::oneshot::channel();
    let judge = StandInJudge::answering(vec![Answer::Deferred(pending)]);
    harness.manager.set_judge("conversation-1", judge);
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let before = records_until(&mut events, |record| turns(record) == Some(1))
        .await
        .pop()
        .expect("judging");

    let error = harness
        .manager
        .steer(
            &started.id,
            "Plan the booking".to_string(),
            Some(Strategy::Plan),
            &harness.env,
        )
        .await
        .expect_err("no plan setting");
    let after = harness.manager.get(&started.id).expect("record");
    assert_eq!(error.to_string(), "this executor offers no plan setting");
    assert_eq!(
        (after.status, after.goal, after.goal_loop),
        (before.status, before.goal, before.goal_loop)
    );

    // The judgement already in flight still applies after the rejected change.
    answer
        .send(verdict(GoalVerdict::Done, "The table is booked"))
        .expect("answer");
    let ended = until_settled(&mut events).await.pop().expect("ended");
    assert_eq!(
        (goal_status(&ended), prompts(&wire).len()),
        (Some(GoalStatus::Complete), 1)
    );
}

#[tokio::test]
async fn steering_counts_the_active_goals_elapsed_time() {
    let (harness, _wire) = gemini();
    let judge = StandInJudge::answering(vec![says(GoalVerdict::Done, "Booked")]);
    harness.manager.set_judge("conversation-1", judge);
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(goal_request(&harness, "wait for a table at Rosa's"))
        .await
        .expect("delegate");
    // Wait until the first prompt is with the executor, then represent two seconds of work
    // without a wall-clock sleep. The steer completes that running turn.
    tokio::time::timeout(Duration::from_secs(10), async {
        while harness
            .manager
            .get(&started.id)
            .expect("record")
            .last_message
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first prompt");
    harness.manager.inner.with_live(&started.id, |live| {
        live.goal_clock = Some(Instant::now() - Duration::from_secs(2));
    });
    harness
        .manager
        .steer(
            &started.id,
            "Book at Luigi's instead".to_string(),
            /*strategy*/ None,
            &harness.env,
        )
        .await
        .expect("steer");
    let ended = until_settled(&mut events).await.pop().expect("ended");
    assert_eq!(goal_status(&ended), Some(GoalStatus::Complete));
    assert!(ended.goal.expect("goal").time_used_seconds >= 2);
}

/// Waits until the judge has been asked `count` times.
async fn asked(judge: &StandInJudge, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while judge.asked().len() < count {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the judge is asked");
}

/// Waits for `notify`, as the judgement it marks gets there.
async fn reached(notify: &tokio::sync::Notify) {
    tokio::time::timeout(Duration::from_secs(10), notify.notified())
        .await
        .expect("the judgement gets there");
}

#[tokio::test]
async fn a_goal_jt_ended_blocked_resumes_as_the_same_goal() {
    let (harness, wire) = gemini();
    // The judge never finds it done in its twenty turns, then finds it done once it goes on.
    let mut answers = (0..MAX_TURNS)
        .map(|_| says(GoalVerdict::Continue, "No table yet"))
        .collect::<Vec<_>>();
    answers.push(says(GoalVerdict::Done, "The table is booked"));
    let judge = StandInJudge::answering(answers);
    harness.manager.set_judge("conversation-1", judge.clone());
    let contract = GoalContract {
        outcome: "A table for two at Rosa's on Friday at 7".to_string(),
        verification: "A confirmation number from Rosa's".to_string(),
        ..GoalContract::default()
    };
    let objective = format!(
        "Book a table at Rosa's{CONTRACT_HEADING}{}",
        contract.block()
    );
    let mut request = goal_request(&harness, &objective);
    request.contract = Some(contract.clone());
    let mut events = harness.manager.subscribe();
    let started = harness.manager.delegate(request).await.expect("delegate");
    let blocked = until_settled(&mut events).await.pop().expect("blocked");

    harness
        .manager
        .control(
            &started.id,
            crate::UserControl::Resume,
            DelegationStatus::Idle,
            &harness.env,
        )
        .await
        .expect("resume");
    let ended = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle && goal_status(record) == Some(GoalStatus::Complete)
    })
    .await
    .pop()
    .expect("the end");

    // The same goal goes on toward its objective and contract, told why it stopped, and its
    // first turn after the resume is its first again.
    let went_on = codex_prompts::goal::continuation_contract(
        "turn budget exhausted (20/20)",
        "Book a table at Rosa's",
        &contract.block(),
    );
    let sent = prompts(&wire);
    assert_eq!(
        (
            blocked.status,
            goal_status(&blocked),
            blocked.last_error.as_deref(),
            turns(&blocked),
            ended.goal_objective == blocked.goal_objective,
            ended.contract.clone(),
            turns(&ended),
            ended.last_error.clone(),
            sent.len(),
            sent.last().cloned(),
            judge.asked().last().cloned(),
        ),
        (
            DelegationStatus::Idle,
            Some(GoalStatus::Blocked),
            Some("turn budget exhausted (20/20)"),
            Some(MAX_TURNS),
            true,
            Some(contract.clone()),
            Some(1),
            None,
            21,
            Some(went_on.clone()),
            Some((
                "Book a table at Rosa's".to_string(),
                contract,
                format!("Working on: {went_on}"),
            )),
        )
    );
}

#[tokio::test]
async fn a_judgement_from_before_a_steer_does_not_apply() {
    let (harness, wire) = gemini();
    let (answer, pending) = tokio::sync::oneshot::channel();
    let judge = StandInJudge::answering(vec![
        Answer::Deferred(pending),
        says(GoalVerdict::Done, "Booked at Luigi's"),
    ]);
    harness.manager.set_judge("conversation-1", judge.clone());
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    asked(&judge, 1).await;

    // A steer sets the goal again under one lock and starts its turn under another; the first
    // turn's judgement lands between the two.
    let steered = "Book a table at Luigi's instead";
    harness.manager.inner.with_live(&started.id, |live| {
        live.record.goal_objective = Some(steered.to_string());
        set_again(live);
    });
    answer
        .send(verdict(GoalVerdict::Done, "The table at Rosa's is booked"))
        .expect("answer");
    reached(&harness.manager.inner.judgement_hold.finished).await;
    let between = harness.manager.get(&started.id).expect("record");
    harness
        .manager
        .spawn_turn(started.id.clone(), vec![ContentBlock::text(steered)]);
    let ended = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle && goal_status(record) == Some(GoalStatus::Complete)
    })
    .await
    .pop()
    .expect("the end");

    // The old reply's verdict neither ended the steered goal nor sent the old goal on.
    assert_eq!(
        (
            between.status,
            goal_status(&between),
            turns(&between),
            turns(&ended),
            prompts(&wire),
            judge.asked().last().map(|(goal, _, _)| goal.clone()),
        ),
        (
            DelegationStatus::Running,
            Some(GoalStatus::Active),
            Some(0),
            Some(1),
            vec!["Book a table at Rosa's".to_string(), steered.to_string()],
            Some(steered.to_string()),
        )
    );
}

#[tokio::test]
async fn a_turn_error_or_an_exit_blocks_the_goal() {
    // Gemini CLI without goal control, and without the wire's `tee`, which outlives the stand-in
    // and would hide its exit from JT.
    let mut harness = harness();
    harness.env.insert("STAND_IN_NO_GOAL".into(), "1".into());
    harness
        .manager
        .set_judge("conversation-1", StandInJudge::answering(Vec::new()));
    // One executor answers its turn with an error; the other exits during it.
    let mut erring = goal_request(&harness, "Book a table at Rosa's");
    erring
        .env
        .insert("STAND_IN_STARTUP".into(), "session/prompt-error".into());
    let erred = harness.manager.delegate(erring).await.expect("delegate");
    let exited = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's, then crash"))
        .await
        .expect("delegate");
    let failed = |id: &str| {
        harness
            .manager
            .get(id)
            .is_ok_and(|record| record.status == DelegationStatus::Failed)
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        while !(failed(&erred.id) && failed(&exited.id)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both fail");

    let ended = |id: &str| {
        let record = harness.manager.get(id).expect("record");
        (record.status, goal_status(&record))
    };
    assert_eq!(
        [ended(&erred.id), ended(&exited.id)],
        [
            (DelegationStatus::Failed, Some(GoalStatus::Blocked)),
            (DelegationStatus::Failed, Some(GoalStatus::Blocked)),
        ]
    );
}

#[tokio::test]
async fn a_pause_or_stop_after_a_continue_verdict_holds() {
    for (control, held) in [
        (crate::UserControl::Pause, DelegationStatus::Paused),
        (crate::UserControl::Stop, DelegationStatus::Stopped),
    ] {
        let (harness, wire) = gemini();
        let (answer, pending) = tokio::sync::oneshot::channel();
        let judge = StandInJudge::answering(vec![Answer::Deferred(pending)]);
        harness.manager.set_judge("conversation-1", judge.clone());
        let started = harness
            .manager
            .delegate(goal_request(&harness, "Book a table at Rosa's"))
            .await
            .expect("delegate");
        asked(&judge, 1).await;

        // The user's control comes once the judge said continue, before its turn goes out.
        let hold = &harness.manager.inner.judgement_hold;
        let gate = hold.gate.acquire().await.expect("gate");
        answer
            .send(verdict(GoalVerdict::Continue, "No table yet"))
            .expect("answer");
        reached(&hold.applied).await;
        harness
            .manager
            .control(
                &started.id,
                control,
                DelegationStatus::Running,
                &harness.env,
            )
            .await
            .expect("control");
        drop(gate);
        reached(&hold.finished).await;

        let after = harness.manager.get(&started.id).expect("record");
        assert_eq!(
            (after.status, goal_status(&after), prompts(&wire).len()),
            (held, Some(GoalStatus::Paused), 1),
            "{control:?}"
        );
    }
}

#[tokio::test]
async fn a_goal_jt_paused_can_be_steered() {
    let (harness, wire) = gemini();
    // No judge yet: five unjudged turns pause the goal.
    let mut events = harness.manager.subscribe();
    let started = harness
        .manager
        .delegate(goal_request(&harness, "Book a table at Rosa's"))
        .await
        .expect("delegate");
    let paused = until_settled(&mut events).await.pop().expect("paused");
    harness.manager.set_judge(
        "conversation-1",
        StandInJudge::answering(vec![says(GoalVerdict::Done, "Booked at Luigi's")]),
    );

    let steered = "Book a table at Luigi's instead";
    let outcome = harness
        .manager
        .steer(
            &started.id,
            steered.to_string(),
            /*strategy*/ None,
            &harness.env,
        )
        .await
        .expect("steer");
    let ended = records_until(&mut events, |record| {
        record.status == DelegationStatus::Idle && goal_status(record) == Some(GoalStatus::Complete)
    })
    .await
    .pop()
    .expect("the end");
    let last_sent = prompts(&wire).last().cloned();

    // The user's own pause still holds against a steer.
    let waiting = harness
        .manager
        .delegate(goal_request(&harness, "wait for a table at Rosa's"))
        .await
        .expect("delegate");
    harness
        .manager
        .control(
            &waiting.id,
            crate::UserControl::Pause,
            DelegationStatus::Running,
            &harness.env,
        )
        .await
        .expect("pause");
    let refused = harness
        .manager
        .steer(
            &waiting.id,
            steered.to_string(),
            /*strategy*/ None,
            &harness.env,
        )
        .await
        .map_err(|error| error.to_string());

    assert_eq!(
        (
            paused.status,
            paused.last_error.as_deref(),
            outcome,
            turns(&ended),
            last_sent,
            refused,
        ),
        (
            DelegationStatus::Paused,
            Some("judge API unreachable 5 turns in a row"),
            crate::SteerOutcome::GoalSet,
            Some(1),
            Some(steered.to_string()),
            Err("the user paused this work; it goes on when they resume it".to_string()),
        )
    );
}
