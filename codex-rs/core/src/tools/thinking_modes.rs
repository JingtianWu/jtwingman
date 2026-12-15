//! JT's two thinking modes, fast (voice) and slow (reasoning), and the fixed tool set each one
//! offers. The sets never change with settings or state; within fast thinking's, `resolve_request`
//! is offered only by its confirmation step, while something waits for the user. Tools in neither
//! set stay built and are offered again only with [`Feature::FullToolSet`].
//!
//! The background agents' tasks (`computer_use`, `browser_use`, `briefing`, `pdf_form`) think in a worker
//! mode of their own: each profile has its fixed tools and the bundled MCP server it drives, if
//! any.

use codex_features::Feature;
use codex_tools::ToolName;

use crate::session::turn_context::TurnContext;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;

/// Fast thinking's tools beside voice's own: none needs judgment, what is hard to call right goes
/// to slow thinking (`realtime_conversation::voice_calls`), and
/// resolving what waits for the user takes the user's own clear answer; its copy of `schedule`
/// keeps or changes a schedule only as slow thinking's does.
const FAST_TOOLS: &[&str] = &[
    "clock.curr_time",
    "functions.manage_delegation",
    "functions.resolve_request",
    "functions.schedule",
    "functions.open_app",
    "functions.close_window",
    "functions.browser_action",
    "functions.open_file",
    "functions.media_control",
    "functions.look_at_screen",
];

/// Slow thinking's tools: the fast set apart from thinking deeper, the read-only tools, the
/// tools that start or change background work, every action on the user's schedules, listing
/// and dismissing the user's inbox, the user's shortcuts, reminders and notes, and the answer
/// that is drawn as it is spoken.
const SLOW_TOOLS: &[&str] = &[
    "clock.curr_time",
    "functions.read_file",
    "functions.view_image",
    "functions.read_transcript",
    "web.run",
    "functions.web_search",
    "functions.delegate",
    "functions.manage_delegation",
    "functions.schedule",
    "functions.remain_silent",
    "functions.wait_for_user",
    "functions.open_app",
    "functions.close_window",
    "functions.browser_action",
    "functions.open_file",
    "functions.find_files",
    "functions.inbox",
    "functions.media_control",
    "functions.reminders",
    "functions.notes",
    "functions.run_shortcut",
    "functions.look_at_screen",
    "functions.explain_with_sketch",
];

/// The MCP server of JT's browser service, which only `browser_use` drives.
pub(crate) const BROWSER_SERVER: &str = "browser";
/// The MCP server of the bundled cua-driver, which only `computer_use` drives.
pub(crate) const CUA_DRIVER_SERVER: &str = "cua_driver";

/// MCP servers JT bundles whose tools neither thinking mode offers: the low-level browser and
/// the desktop driver, which the background agents drive.
const TURNED_OFF_SERVERS: &[&str] = &[BROWSER_SERVER, CUA_DRIVER_SERVER];

/// A `computer_use` task's tools beside cua-driver's: JT's quick tools, its result and asking
/// the user to confirm.
const COMPUTER_USE_TOOLS: &[&str] = &[
    "functions.open_app",
    "functions.close_window",
    "functions.browser_action",
    "functions.open_file",
    "functions.computer_use_result",
    "functions.request_confirmation",
];

/// JT's quick tools, which open or close any app, open any file and drive any browser: a coding
/// agent's `computer_use` task is held to its one app, which cua-driver serves, so it never gets
/// them.
const QUICK_TOOLS: &[&str] = &[
    "functions.open_app",
    "functions.close_window",
    "functions.browser_action",
    "functions.open_file",
];

/// A `browser_use` task's tools beside the browser service's: its result and asking the user to
/// confirm.
const BROWSER_USE_TOOLS: &[&str] = &[
    "functions.browser_use_result",
    "functions.request_confirmation",
];

/// A `briefing` task's tools: web search, by the search provider's `web.run` or Qwen's own
/// search, and its result. It operates nothing, so it has no MCP server and asks no
/// confirmation, and it reads none of JT's schedules or reminders.
const BRIEFING_TOOLS: &[&str] = &[
    "web.run",
    "functions.web_search",
    "functions.briefing_result",
];

/// A `pdf_form` task's tools: reading a PDF form's fields, saving a filled copy, and its result.
/// It operates no app, so it has no MCP server; a filled copy is a new file the user reviews, so
/// it asks no confirmation.
const PDF_FORM_TOOLS: &[&str] = &[
    "functions.inspect_pdf_form",
    "functions.fill_pdf_form",
    "functions.pdf_form_result",
];

/// Which background agent a worker thread is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerProfile {
    ComputerUse,
    BrowserUse,
    Briefing,
    PdfForm,
}

impl WorkerProfile {
    /// The profile of a thread started as a background agent's task.
    pub(crate) fn of(source: &SessionSource) -> Option<Self> {
        match source {
            SessionSource::Internal(InternalSessionSource::ComputerUse) => Some(Self::ComputerUse),
            SessionSource::Internal(InternalSessionSource::BrowserUse) => Some(Self::BrowserUse),
            SessionSource::Internal(InternalSessionSource::Briefing) => Some(Self::Briefing),
            SessionSource::Internal(InternalSessionSource::PdfForm) => Some(Self::PdfForm),
            _ => None,
        }
    }

    /// The agent's own instructions and names.
    pub(crate) fn agent(self) -> codex_prompts::worker::Agent {
        match self {
            Self::ComputerUse => codex_prompts::worker::Agent::ComputerUse,
            Self::BrowserUse => codex_prompts::worker::Agent::BrowserUse,
            Self::Briefing => codex_prompts::worker::Agent::Briefing,
            Self::PdfForm => codex_prompts::worker::Agent::PdfForm,
        }
    }

    /// The agent's name, as its delegations' executor.
    pub(crate) fn executor_id(self) -> &'static str {
        match self {
            Self::ComputerUse => codex_executor::COMPUTER_USE_EXECUTOR_ID,
            Self::BrowserUse => codex_executor::BROWSER_USE_EXECUTOR_ID,
            Self::Briefing => codex_executor::BRIEFING_EXECUTOR_ID,
            Self::PdfForm => codex_executor::PDF_FORM_EXECUTOR_ID,
        }
    }

    /// The tool that ends the task with its result.
    pub(crate) fn result_tool(self) -> &'static str {
        self.agent().result_tool()
    }

    /// The bundled MCP server the profile drives, if it drives one.
    fn server(self) -> Option<&'static str> {
        match self {
            Self::ComputerUse => Some(CUA_DRIVER_SERVER),
            Self::BrowserUse => Some(BROWSER_SERVER),
            Self::Briefing | Self::PdfForm => None,
        }
    }

    /// Whether the task acts on a target, so that its `completed` stands only on a look at the
    /// target after its last action: a `pdf_form` task's look is reading the filled copy back. A
    /// briefing acts on nothing.
    pub(crate) fn acts(self) -> bool {
        self != Self::Briefing
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThinkingMode {
    Fast,
    Slow,
    Worker(WorkerProfile),
}

impl ThinkingMode {
    /// The mode a turn thinks in: a background agent's for its task's thread, fast for voice,
    /// slow for any other turn of a conversation. Sub-agents and the full tool set keep their
    /// tools as they are; a background agent's task never takes the full tool set.
    pub(crate) fn of(turn: &TurnContext) -> Option<Self> {
        if let Some(profile) = WorkerProfile::of(&turn.session_source) {
            return Some(Self::Worker(profile));
        }
        if turn.config.features.enabled(Feature::FullToolSet) {
            return None;
        }
        if turn
            .extension_data
            .get::<crate::realtime_tools::RealtimeRuntime>()
            .is_some()
        {
            return Some(Self::Fast);
        }
        (!turn.session_source.is_non_root_agent()).then_some(Self::Slow)
    }

    /// Whether the mode offers the tool, served by `mcp_server` when it is an MCP tool. Slow
    /// thinking also has the user's own MCP servers' tools, those of plugins and apps among
    /// them; fast thinking never does.
    pub(crate) fn offers_tool(self, tool_name: &ToolName, mcp_server: Option<&str>) -> bool {
        match (self, mcp_server) {
            (Self::Worker(profile), Some(server)) => Some(server) == profile.server(),
            (_, Some(server)) => self == Self::Slow && !TURNED_OFF_SERVERS.contains(&server),
            (_, None) => self.offers(tool_name),
        }
    }

    /// Whether the mode offers the tool to a task for `caller`, as `offers_tool` does, except
    /// that a coding agent's task gets none of JT's quick tools.
    pub(crate) fn offers_tool_for(
        self,
        caller: Option<&crate::workers::Caller>,
        tool_name: &ToolName,
        mcp_server: Option<&str>,
    ) -> bool {
        self.offers_tool(tool_name, mcp_server)
            && !(matches!(caller, Some(crate::workers::Caller::CodingAgent { .. }))
                && mcp_server.is_none()
                && QUICK_TOOLS.contains(&canonical(tool_name).as_str()))
    }

    /// Whether the mode's model calls each tool directly, whatever tool mode it declares: slow
    /// thinking and the background agents run no model-written code.
    pub(crate) fn calls_tools_directly(self) -> bool {
        matches!(self, Self::Slow | Self::Worker(_))
    }

    /// Whether the mode offers the tool among its own fixed tools.
    fn offers(self, tool_name: &ToolName) -> bool {
        self.tools().contains(&canonical(tool_name).as_str())
    }

    /// Whether the mode searches the web, by the provider's hosted search where it has one.
    pub(crate) fn searches_the_web(self) -> bool {
        self == Self::Slow
    }

    fn tools(self) -> &'static [&'static str] {
        match self {
            Self::Fast => FAST_TOOLS,
            Self::Slow => SLOW_TOOLS,
            Self::Worker(WorkerProfile::ComputerUse) => COMPUTER_USE_TOOLS,
            Self::Worker(WorkerProfile::BrowserUse) => BROWSER_USE_TOOLS,
            Self::Worker(WorkerProfile::Briefing) => BRIEFING_TOOLS,
            Self::Worker(WorkerProfile::PdfForm) => PDF_FORM_TOOLS,
        }
    }
}

/// A tool's name as the fixed sets list it: `namespace.name`, `functions` by default.
fn canonical(tool_name: &ToolName) -> String {
    format!(
        "{}.{}",
        tool_name.namespace.as_deref().unwrap_or("functions"),
        tool_name.name
    )
}

/// A provider's own web search, which slow thinking uses when the reasoning provider has one and
/// no search provider is set; otherwise it searches with OpenAI's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderSearch {
    /// Anthropic's server tool, run inside the reply.
    Anthropic,
    /// Qwen's search, run by a request of its own that offers no tools.
    Qwen,
}

impl ProviderSearch {
    /// The own search of `provider_id`, unless `search_provider` names one for search.
    pub fn of(provider_id: &str, search_provider: Option<&str>) -> Option<Self> {
        if search_provider.is_some() {
            return None;
        }
        match provider_id {
            codex_model_provider_info::ANTHROPIC_PROVIDER_ID => Some(Self::Anthropic),
            "qwen" => Some(Self::Qwen),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "thinking_modes_tests.rs"]
mod tests;
