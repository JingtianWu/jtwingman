use pretty_assertions::assert_eq;

use super::*;

const SECOND_MS: i64 = 1_000;
const MINUTE_MS: i64 = 60 * SECOND_MS;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
/// 2026-10-23 12:00:00 UTC.
const NOW_MS: i64 = 1_792_756_800_000;

fn utc(_at_ms: i64) -> i64 {
    0
}

fn query(source: Option<UsageSource>) -> ReportQuery<'static> {
    ReportQuery {
        days: 30,
        source,
        utc_offset_seconds: &utc,
    }
}

/// A conversation's model call with no price: `custom` is no provider pricing knows.
fn call(thread_id: &str, at_ms: i64, model: &str, input: u64, output: u64) -> ModelCall {
    ModelCall {
        occurred_at_ms: at_ms,
        thread_id: thread_id.to_string(),
        source: UsageSource::Conversation,
        delegation_id: None,
        model: model.to_string(),
        billing_provider: "custom".to_string(),
        billing_base_url: String::new(),
        tokens: Tokens {
            input,
            output,
            ..Tokens::default()
        },
        estimated_cost_nanos: None,
        cost_status: CostStatus::Unknown,
    }
}

fn priced(call: ModelCall, provider: &str, cost_nanos: u64) -> ModelCall {
    ModelCall {
        billing_provider: provider.to_string(),
        estimated_cost_nanos: Some(cost_nanos),
        cost_status: CostStatus::Estimated,
        ..call
    }
}

fn of(call: ModelCall, source: UsageSource, delegation_id: Option<&str>) -> ModelCall {
    ModelCall {
        source,
        delegation_id: delegation_id.map(str::to_string),
        ..call
    }
}

fn tool(thread_id: &str, at_ms: i64, source: UsageSource, name: &str) -> ToolCall {
    ToolCall {
        occurred_at_ms: at_ms,
        thread_id: thread_id.to_string(),
        source,
        name: name.to_string(),
    }
}

fn conversation(id: &str) -> RunId {
    RunId {
        kind: RunKind::Conversation,
        id: id.to_string(),
    }
}

fn tokens(input: u64, output: u64) -> Tokens {
    Tokens {
        input,
        output,
        ..Tokens::default()
    }
}

#[test]
fn an_empty_period_is_empty() {
    let empty = |source| UsageReport {
        days: 30,
        source,
        overview: None,
        models: Vec::new(),
        sources: Vec::new(),
        tools: Vec::new(),
        activity: None,
        notable: Vec::new(),
    };
    // Tool calls alone make no runs.
    let tools = [tool("t1", NOW_MS, UsageSource::Conversation, "shell")];
    assert_eq!(generate(&[], &tools, &query(None)), empty(None));

    // Usage of another source is left out.
    let voice = [of(
        call(
            "t1",
            NOW_MS,
            "gpt-realtime",
            /*input*/ 100,
            /*output*/ 50,
        ),
        UsageSource::Voice,
        /*delegation_id*/ None,
    )];
    assert_eq!(
        generate(&voice, &tools, &query(Some(UsageSource::Task))),
        empty(Some(UsageSource::Task))
    );
}

#[test]
fn overview_totals_match_the_model_table() {
    let calls = [
        priced(
            call(
                "s1",
                NOW_MS - 2 * DAY_MS,
                "anthropic/claude-sonnet-4-20250514",
                /*input*/ 50_000,
                /*output*/ 15_000,
            ),
            "anthropic",
            /*cost_nanos*/ 1_250_000_000,
        ),
        // An auxiliary call on another model (a compaction) counts in the totals.
        priced(
            call(
                "s1",
                NOW_MS - 2 * DAY_MS + HOUR_MS + 30 * MINUTE_MS,
                "gpt-4o-mini",
                /*input*/ 3_000,
                /*output*/ 500,
            ),
            "openai",
            /*cost_nanos*/ 2_500_000_000,
        ),
        call(
            "s2",
            NOW_MS - 5 * DAY_MS,
            "gpt-4o",
            /*input*/ 20_000,
            /*output*/ 8_000,
        ),
    ];
    let report = generate(&calls, &[], &query(None));

    let mut model_tokens = Tokens::default();
    for model in &report.models {
        model_tokens.add(&model.tokens);
    }
    let model_costs: u64 = report.models.iter().map(|model| model.cost_nanos).sum();
    let overview = report.overview.expect("an overview");
    assert_eq!(overview.tokens, model_tokens);
    assert_eq!(overview.estimated_cost_nanos, model_costs);
    assert_eq!(
        overview,
        Overview {
            runs: 2,
            api_calls: 3,
            tool_calls: 0,
            tokens: tokens(50_000 + 3_000 + 20_000, 15_000 + 500 + 8_000),
            average_tokens_per_run: 96_500.0 / 2.0,
            // 1.25 + 2.50 USD, stored with each call.
            estimated_cost_nanos: 3_750_000_000,
            estimated_cost_label: "~$3.75".to_string(),
            included_cost_runs: 0,
            subscription_cost_runs: 0,
            unknown_cost_runs: 1,
            models_with_pricing: vec!["claude-sonnet-4-20250514".to_string()],
            models_without_pricing: vec!["gpt-4o".to_string()],
            // s1 spans 1h 30m; s2 has one call and no span.
            active_seconds: 5_400,
            active_time_label: "1h 30m".to_string(),
            average_run_seconds: 5_400,
            average_run_label: "1h 30m".to_string(),
            first_used_at: (NOW_MS - 5 * DAY_MS) / SECOND_MS,
            last_used_at: (NOW_MS - 2 * DAY_MS + HOUR_MS + 30 * MINUTE_MS) / SECOND_MS,
        }
    );
}

#[test]
fn models_are_sorted_by_tokens_then_runs() {
    let start = NOW_MS - DAY_MS;
    let deepseek = |at_ms, input, output| {
        priced(
            call("sw", at_ms, "deepseek-v4-pro", input, output),
            "deepseek",
            /*cost_nanos*/ 1_000_000,
        )
    };
    let opus = |at_ms, input, output| call("sw", at_ms, "anthropic/claude-opus-4.8", input, output);
    let calls = [
        // One conversation switches from DeepSeek to Opus through OpenRouter.
        deepseek(start, 20_000, 4_000),
        deepseek(start + MINUTE_MS, 20_000, 4_000),
        opus(start + 2 * MINUTE_MS, 20_000, 1_000),
        opus(start + 3 * MINUTE_MS, 20_000, 1_000),
        opus(start + 4 * MINUTE_MS, 10_000, 2_000),
        // Equal tokens: the model of more runs first.
        call("a", start, "m-a", /*input*/ 900, /*output*/ 100),
        call("b1", start, "m-b", /*input*/ 400, /*output*/ 100),
        call("b2", start, "m-b", /*input*/ 400, /*output*/ 100),
    ];
    let report = generate(&calls, &[], &query(None));

    let unpriced = |model: &str, runs, api_calls, tokens| ModelUsage {
        model: model.to_string(),
        runs,
        api_calls,
        tool_calls: 0,
        tokens,
        cost_nanos: 0,
        cost_label: "$0.00".to_string(),
        cost_status: CostStatus::Unknown,
        has_pricing: false,
    };
    assert_eq!(
        report.models,
        vec![
            unpriced(
                "claude-opus-4.8",
                1,
                3,
                tokens(/*input*/ 50_000, /*output*/ 4_000)
            ),
            ModelUsage {
                model: "deepseek-v4-pro".to_string(),
                runs: 1,
                api_calls: 2,
                tool_calls: 0,
                tokens: tokens(/*input*/ 40_000, /*output*/ 8_000),
                cost_nanos: 2_000_000,
                cost_label: "~$0.0020".to_string(),
                cost_status: CostStatus::Estimated,
                has_pricing: true,
            },
            unpriced("m-b", 2, 2, tokens(/*input*/ 800, /*output*/ 200)),
            unpriced("m-a", 1, 1, tokens(/*input*/ 900, /*output*/ 100)),
        ]
    );
}

#[test]
fn sources_split_conversations_voice_tasks_and_scheduled_runs() {
    let calls = [
        call(
            "t-conv",
            NOW_MS - 3 * DAY_MS,
            "gpt-5.6",
            /*input*/ 1_000,
            /*output*/ 100,
        ),
        // Voice in the same conversation, and a conversation only spoken in.
        of(
            call(
                "t-conv",
                NOW_MS - 3 * DAY_MS + 10 * MINUTE_MS,
                "gpt-realtime",
                /*input*/ 400,
                /*output*/ 200,
            ),
            UsageSource::Voice,
            /*delegation_id*/ None,
        ),
        of(
            call(
                "t-voice",
                NOW_MS - DAY_MS,
                "gpt-realtime",
                /*input*/ 300,
                /*output*/ 100,
            ),
            UsageSource::Voice,
            /*delegation_id*/ None,
        ),
        // A task and its retry on a new thread are one run.
        of(
            call(
                "t-task",
                NOW_MS - 2 * DAY_MS,
                "gpt-5.6",
                /*input*/ 2_000,
                /*output*/ 300,
            ),
            UsageSource::Task,
            Some("dlg_a"),
        ),
        of(
            call(
                "t-retry",
                NOW_MS - 2 * DAY_MS + HOUR_MS,
                "gpt-5.6",
                /*input*/ 1_000,
                /*output*/ 100,
            ),
            UsageSource::Task,
            Some("dlg_a"),
        ),
        of(
            call(
                "t-sched",
                NOW_MS - 4 * DAY_MS,
                "gpt-5.6",
                /*input*/ 500,
                /*output*/ 50,
            ),
            UsageSource::ScheduledRun,
            Some("dlg_s"),
        ),
    ];
    let tools = [
        tool(
            "t-conv",
            NOW_MS - 3 * DAY_MS,
            UsageSource::Conversation,
            "shell",
        ),
        tool("t-voice", NOW_MS - DAY_MS, UsageSource::Voice, "web_search"),
        tool(
            "t-retry",
            NOW_MS - 2 * DAY_MS + HOUR_MS,
            UsageSource::Task,
            "click",
        ),
        tool(
            "t-retry",
            NOW_MS - 2 * DAY_MS + HOUR_MS,
            UsageSource::Task,
            "click",
        ),
        tool(
            "t-sched",
            NOW_MS - 4 * DAY_MS,
            UsageSource::ScheduledRun,
            "fetch",
        ),
    ];
    let source = |source, runs, api_calls, tool_calls, tokens| SourceUsage {
        source,
        runs,
        api_calls,
        tool_calls,
        tokens,
    };
    let task = source(
        UsageSource::Task,
        1,
        2,
        2,
        tokens(/*input*/ 3_000, /*output*/ 400),
    );

    let report = generate(&calls, &tools, &query(None));
    assert_eq!(report.overview.expect("an overview").runs, 4);
    // Most runs first; on a tie, the source of the latest-started run first.
    assert_eq!(
        report.sources,
        vec![
            source(
                UsageSource::Voice,
                2,
                2,
                1,
                tokens(/*input*/ 700, /*output*/ 300)
            ),
            task.clone(),
            source(
                UsageSource::Conversation,
                1,
                1,
                1,
                tokens(/*input*/ 1_000, /*output*/ 100)
            ),
            source(
                UsageSource::ScheduledRun,
                1,
                1,
                1,
                tokens(/*input*/ 500, /*output*/ 50)
            ),
        ]
    );

    // A report for one source holds only its usage.
    let tasks = generate(&calls, &tools, &query(Some(UsageSource::Task)));
    let overview = tasks.overview.expect("an overview");
    assert_eq!(
        (overview.runs, overview.tool_calls, tasks.sources),
        (1, 2, vec![task])
    );
}

#[test]
fn tools_are_ranked_with_percentages() {
    let calls = [
        call(
            "s3",
            NOW_MS - 10 * DAY_MS,
            "deepseek-chat",
            /*input*/ 100_000,
            /*output*/ 40_000,
        ),
        call(
            "s2",
            NOW_MS - 5 * DAY_MS,
            "gpt-4o",
            /*input*/ 20_000,
            /*output*/ 8_000,
        ),
        call(
            "s1",
            NOW_MS - 2 * DAY_MS,
            "claude-sonnet-4",
            /*input*/ 50_000,
            /*output*/ 15_000,
        ),
    ];
    let conversation_tool = |thread_id, days_ago, name| {
        tool(
            thread_id,
            NOW_MS - days_ago * DAY_MS,
            UsageSource::Conversation,
            name,
        )
    };
    let tools = [
        conversation_tool("s3", 10, "terminal"),
        conversation_tool("s3", 10, "terminal"),
        conversation_tool("s3", 10, "search_files"),
        conversation_tool("s2", 5, "web_search"),
        conversation_tool("s1", 2, "search_files"),
        conversation_tool("s1", 2, "read_file"),
        conversation_tool("s1", 2, "patch"),
    ];
    let report = generate(&calls, &tools, &query(None));

    let ranked = |name: &str, count: u64| ToolUsage {
        name: name.to_string(),
        count,
        percentage: count as f64 / 7.0 * 100.0,
    };
    // Most calls first; a tie keeps the order of first use.
    assert_eq!(
        report.tools,
        vec![
            ranked("terminal", 2),
            ranked("search_files", 2),
            ranked("web_search", 1),
            ranked("read_file", 1),
            ranked("patch", 1),
        ]
    );
    let total: f64 = report.tools.iter().map(|tool| tool.percentage).sum();
    assert!((total - 100.0).abs() < 0.1, "{total}");
    assert_eq!(report.overview.expect("an overview").tool_calls, 7);
}

#[test]
fn activity_counts_weekdays_hours_and_the_best_streak() {
    // New York in October, four hours behind UTC.
    let new_york = |_at_ms: i64| -4 * 3_600;
    let at = |seconds: i64| seconds * SECOND_MS;
    let calls = [
        // Monday 2026-10-19 09:30, and a later call that does not move the run's start.
        call(
            "mon",
            at(1_792_416_600),
            "m",
            /*input*/ 10,
            /*output*/ 1,
        ),
        call(
            "mon",
            at(1_792_416_600) + 2 * DAY_MS,
            "m",
            /*input*/ 10,
            /*output*/ 1,
        ),
        // Tuesday 09:10.
        call(
            "tue",
            at(1_792_501_800),
            "m",
            /*input*/ 10,
            /*output*/ 1,
        ),
        // Wednesday 23:30, Thursday 03:30 in UTC.
        call(
            "wed-late",
            at(1_792_639_800),
            "m",
            /*input*/ 10,
            /*output*/ 1,
        ),
        // Wednesday 14:00.
        call(
            "wed",
            at(1_792_605_600),
            "m",
            /*input*/ 10,
            /*output*/ 1,
        ),
        // Saturday 2026-10-24 09:45, after a gap.
        call(
            "sat",
            at(1_792_849_500),
            "m",
            /*input*/ 10,
            /*output*/ 1,
        ),
    ];
    let report = generate(
        &calls,
        &[],
        &ReportQuery {
            days: 30,
            source: None,
            utc_offset_seconds: &new_york,
        },
    );

    let mut by_hour = vec![0; 24];
    by_hour[9] = 3;
    by_hour[14] = 1;
    by_hour[23] = 1;
    assert_eq!(
        report.activity,
        Some(Activity {
            by_weekday: vec![1, 1, 2, 0, 0, 1, 0],
            by_hour,
            busiest_weekday: 2,
            busiest_hour: 9,
            // Oct 19, 20, 21 and 24.
            active_days: 4,
            best_streak: 3,
        })
    );
}

#[test]
fn notable_runs_are_the_longest_and_the_largest() {
    let run = |thread_id: &str, start_ms: i64, length_ms: i64, input: u64, output: u64| {
        [
            call(thread_id, start_ms, "m", input / 2, output / 2),
            call(thread_id, start_ms + length_ms, "m", input / 2, output / 2),
        ]
    };
    let s1 = NOW_MS - 2 * DAY_MS;
    let s2 = NOW_MS - 5 * DAY_MS;
    let s3 = NOW_MS - 10 * DAY_MS;
    let s4 = NOW_MS - DAY_MS;
    let calls: Vec<ModelCall> = [
        run("s1", s1, HOUR_MS, 50_000, 15_000),
        run("s2", s2, 30 * MINUTE_MS, 20_000, 8_000),
        run("s3", s3, 2 * HOUR_MS, 100_000, 40_000),
        run("s4", s4, 15 * MINUTE_MS, 10_000, 5_000),
    ]
    .concat();
    let conversation_tool =
        |thread_id, at_ms, name| tool(thread_id, at_ms, UsageSource::Conversation, name);
    // s1 and s3 both made three tool calls; s1 started later.
    let tools = [
        conversation_tool("s3", s3, "terminal"),
        conversation_tool("s3", s3, "terminal"),
        conversation_tool("s3", s3, "search_files"),
        conversation_tool("s2", s2, "web_search"),
        conversation_tool("s1", s1, "search_files"),
        conversation_tool("s1", s1, "read_file"),
        conversation_tool("s1", s1, "patch"),
    ];
    let report = generate(&calls, &tools, &query(None));

    assert_eq!(
        report.notable,
        vec![
            NotableRun {
                kind: NotableKind::LongestRun,
                run: conversation("s3"),
                value: 7_200,
                value_label: "2h".to_string(),
                started_at: s3 / SECOND_MS,
            },
            NotableRun {
                kind: NotableKind::MostTokens,
                run: conversation("s3"),
                value: 140_000,
                value_label: "140,000 tokens".to_string(),
                started_at: s3 / SECOND_MS,
            },
            NotableRun {
                kind: NotableKind::MostToolCalls,
                run: conversation("s1"),
                value: 3,
                value_label: "3 calls".to_string(),
                started_at: s1 / SECOND_MS,
            },
        ]
    );

    // A run lasts from its first to its last call; with no tool calls there is no "most tool
    // calls".
    let short = [
        call("q", NOW_MS, "m", /*input*/ 10, /*output*/ 5),
        call(
            "q",
            NOW_MS + 45 * SECOND_MS,
            "m",
            /*input*/ 10,
            /*output*/ 5,
        ),
    ];
    assert_eq!(
        generate(&short, &[], &query(None)).notable,
        vec![
            NotableRun {
                kind: NotableKind::LongestRun,
                run: conversation("q"),
                value: 45,
                value_label: "45s".to_string(),
                started_at: NOW_MS / SECOND_MS,
            },
            NotableRun {
                kind: NotableKind::MostTokens,
                run: conversation("q"),
                value: 30,
                value_label: "30 tokens".to_string(),
                started_at: NOW_MS / SECOND_MS,
            },
        ]
    );
}

#[test]
fn included_and_unknown_runs_are_counted_not_zeroed() {
    let day = NOW_MS - DAY_MS;
    let calls = [
        priced(
            call(
                "est",
                day,
                "claude-sonnet-4-20250514",
                /*input*/ 100,
                /*output*/ 0,
            ),
            "anthropic",
            /*cost_nanos*/ 1_500_000_000,
        ),
        ModelCall {
            billing_provider: "openai-codex".to_string(),
            estimated_cost_nanos: Some(0),
            cost_status: CostStatus::Included,
            ..call(
                "inc",
                day,
                "gpt-5.4-mini",
                /*input*/ 200,
                /*output*/ 0,
            )
        },
        // A run counts by its main model, even beside a small priced call.
        call(
            "unk",
            day,
            "my-custom-model",
            /*input*/ 1_000,
            /*output*/ 500,
        ),
        priced(
            call(
                "unk",
                day,
                "gpt-4o-mini",
                /*input*/ 10,
                /*output*/ 0,
            ),
            "openai",
            /*cost_nanos*/ 1_500,
        ),
    ];
    let report = generate(&calls, &[], &query(None));

    let overview = report.overview.expect("an overview");
    assert_eq!(
        (
            overview.estimated_cost_label,
            overview.included_cost_runs,
            overview.unknown_cost_runs,
            overview.models_with_pricing,
            overview.models_without_pricing,
        ),
        (
            "~$1.50".to_string(),
            1,
            1,
            vec![
                "claude-sonnet-4-20250514".to_string(),
                "gpt-5.4-mini".to_string(),
            ],
            vec!["my-custom-model".to_string()],
        )
    );
    let custom = report
        .models
        .iter()
        .find(|model| model.model == "my-custom-model")
        .expect("the unpriced model is listed");
    assert_eq!(
        (custom.cost_status, custom.has_pricing),
        (CostStatus::Unknown, false)
    );

    // A sub-cent period reads at four decimals, not as $0.00.
    let cheap = [priced(
        call("est", day, "model-a", /*input*/ 100, /*output*/ 0),
        "custom",
        /*cost_nanos*/ 4_600_000,
    )];
    let overview = generate(&cheap, &[], &query(None))
        .overview
        .expect("an overview");
    assert_eq!(overview.estimated_cost_label, "~$0.0046");
}

#[test]
fn subscription_runs_are_counted_apart_from_included_and_unknown() {
    let day = NOW_MS - DAY_MS;
    let on = |billing_provider: &str, cost_status, call: ModelCall| ModelCall {
        billing_provider: billing_provider.to_string(),
        estimated_cost_nanos: Some(0),
        cost_status,
        ..call
    };
    let calls = [
        on(
            "openai-codex",
            CostStatus::Included,
            call(
                "chatgpt",
                day,
                "gpt-5.4-mini",
                /*input*/ 200,
                /*output*/ 0,
            ),
        ),
        on(
            "anthropic-subscription",
            CostStatus::Subscription,
            call(
                "claude",
                day,
                "claude-sonnet-4-6",
                /*input*/ 2_000,
                /*output*/ 100,
            ),
        ),
        on(
            "github-copilot-subscription",
            CostStatus::Subscription,
            call(
                "copilot", day, "gpt-6", /*input*/ 1_000, /*output*/ 50,
            ),
        ),
    ];
    let report = generate(&calls, &[], &query(None));

    let overview = report.overview.expect("an overview");
    assert_eq!(
        (
            overview.estimated_cost_nanos,
            overview.included_cost_runs,
            overview.subscription_cost_runs,
            overview.unknown_cost_runs,
            overview.models_with_pricing,
            overview.models_without_pricing,
        ),
        (
            0,
            1,
            2,
            0,
            vec![
                "claude-sonnet-4-6".to_string(),
                "gpt-5.4-mini".to_string(),
                "gpt-6".to_string(),
            ],
            Vec::<String>::new(),
        )
    );
    let costs: Vec<(&str, &str, CostStatus, bool)> = report
        .models
        .iter()
        .map(|model| {
            (
                model.model.as_str(),
                model.cost_label.as_str(),
                model.cost_status,
                model.has_pricing,
            )
        })
        .collect();
    assert_eq!(
        costs,
        vec![
            (
                "claude-sonnet-4-6",
                "subscription, not billed per token",
                CostStatus::Subscription,
                true,
            ),
            (
                "gpt-6",
                "subscription, not billed per token",
                CostStatus::Subscription,
                true,
            ),
            ("gpt-5.4-mini", "$0.00", CostStatus::Included, true),
        ]
    );

    // A known cost from the model's key calls still shows beside a later subscription call.
    let mixed = [
        priced(
            call(
                "key",
                day,
                "claude-sonnet-4-6",
                /*input*/ 100,
                /*output*/ 0,
            ),
            "anthropic",
            /*cost_nanos*/ 300_000,
        ),
        on(
            "anthropic-subscription",
            CostStatus::Subscription,
            call(
                "token",
                day + MINUTE_MS,
                "claude-sonnet-4-6",
                /*input*/ 100,
                /*output*/ 0,
            ),
        ),
    ];
    let model = &generate(&mixed, &[], &query(None)).models[0];
    assert_eq!(
        (model.cost_label.as_str(), model.cost_status),
        ("~$0.0003", CostStatus::Subscription)
    );
}

#[test]
fn pricing_coverage_uses_each_runs_main_model_route() {
    let calls = [
        priced(
            call(
                "direct", NOW_MS, "gpt-4o", /*input*/ 100, /*output*/ 10,
            ),
            "openai",
            /*cost_nanos*/ 1_000_000,
        ),
        call(
            "custom", NOW_MS, "gpt-4o", /*input*/ 100, /*output*/ 10,
        ),
    ];
    let report = generate(&calls, &[], &query(None));
    let overview = report.overview.expect("an overview");
    // A price on the direct route does not cover the other run's custom route.
    assert_eq!(
        (
            overview.models_with_pricing,
            overview.models_without_pricing,
            overview.unknown_cost_runs,
        ),
        (vec!["gpt-4o".to_string()], vec!["gpt-4o".to_string()], 1)
    );
    // The combined model table still reports whether any route has pricing.
    assert!(report.models[0].has_pricing);

    // A route switch in one run follows its main model's latest call too.
    let switched = [
        calls[0].clone(),
        ModelCall {
            thread_id: "direct".to_string(),
            occurred_at_ms: NOW_MS + SECOND_MS,
            ..calls[1].clone()
        },
    ];
    let overview = generate(&switched, &[], &query(None))
        .overview
        .expect("an overview");
    assert_eq!(
        (
            overview.models_with_pricing,
            overview.models_without_pricing,
            overview.unknown_cost_runs,
        ),
        (vec![], vec!["gpt-4o".to_string()], 1)
    );
}
