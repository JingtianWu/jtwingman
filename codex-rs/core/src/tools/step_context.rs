//! Context a tool provider gives each step of JT's thinking modes that offers its tools, gathered
//! as the step starts.

use std::sync::Arc;

use codex_extension_api::ExtensionFuture;

/// Whether the step's context describes the screenshots of the displays: on while screen
/// context attaches them to the user's turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenContext {
    Off,
    On,
}

/// One display's screenshot, under the monitor number and label the step's context names it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayScreenshot {
    pub monitor: u32,
    pub label: String,
    /// The screenshot as a data URL.
    pub image_url: String,
}

/// A provider of step context for its tools.
pub trait ToolStepContext: Send + Sync {
    /// The tools, by their plain names, whose steps carry the context.
    fn tools(&self) -> &[&str];

    /// The context as of now; `None` when it cannot be gathered.
    fn gather(&self, screens: ScreenContext) -> ExtensionFuture<'_, Option<String>>;

    /// Every display's screenshot as of now, for a reply to the user's own turn while screen
    /// context is on; none when the provider cannot see the screen or nothing was captured.
    fn displays(&self) -> ExtensionFuture<'_, Vec<DisplayScreenshot>> {
        Box::pin(async { Vec::new() })
    }
}

/// The provider of step context, kept in a thread's extension data.
#[derive(Clone)]
pub struct ToolStepContextSource(pub Arc<dyn ToolStepContext>);

impl ToolStepContextSource {
    /// The context for a step offering `offered`, when the step offers any of the provider's
    /// tools.
    pub(crate) async fn for_step(
        &self,
        offered: &[&str],
        screens: ScreenContext,
    ) -> Option<String> {
        if !offered.iter().any(|tool| self.0.tools().contains(tool)) {
            return None;
        }
        self.0.gather(screens).await.map(|context| {
            crate::realtime_context::truncate_realtime_text_to_token_budget(
                &context, /*budget_tokens*/ 3_500,
            )
        })
    }
}

#[cfg(test)]
#[path = "step_context_tests.rs"]
mod tests;
