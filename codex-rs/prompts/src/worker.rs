//! The instructions of JT's background agents. `computer_use` and `browser_use` do one bounded
//! task, verified step by step, with the user confirming consequential actions and completing what
//! only the user may. `briefing` writes the user's briefing from web search. `pdf_form` fills a PDF
//! form into a new copy with the user's values.

/// Which background agent the instructions are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    ComputerUse,
    BrowserUse,
    Briefing,
    PdfForm,
}

impl Agent {
    /// The tool that ends the agent's task with its result.
    pub fn result_tool(self) -> &'static str {
        match self {
            Self::ComputerUse => "computer_use_result",
            Self::BrowserUse => "browser_use_result",
            Self::Briefing => "briefing_result",
            Self::PdfForm => "pdf_form_result",
        }
    }
}

/// The agent's instructions for its whole task.
pub fn instructions(agent: Agent) -> String {
    let template = match agent {
        // `computer_use` has JT's browser actions among its tools.
        Agent::ComputerUse => include_str!("../templates/worker/instructions.md").replace(
            "{tool_guidance}",
            include_str!("../templates/worker/tool_browser_action.md"),
        ),
        Agent::BrowserUse => {
            include_str!("../templates/worker/instructions.md").replace("{tool_guidance}", "")
        }
        // It operates nothing: it searches the web and writes.
        Agent::Briefing => include_str!("../templates/worker/briefing.md").to_string(),
        // It operates no app: it reads the form and saves a filled copy.
        Agent::PdfForm => include_str!("../templates/worker/pdf_form.md").to_string(),
    };
    template
        .replace("{result}", agent.result_tool())
        .trim_end()
        .to_string()
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;
