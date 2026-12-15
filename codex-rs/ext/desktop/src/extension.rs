use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use codex_agent_tools::lane::DesktopLane;
use codex_core::DisplayScreenshot;
use codex_core::ScreenContext;
use codex_core::ToolStepContext;
use codex_core::ToolStepContextSource;
use codex_core::config::Config;
use codex_extension_api::ExtensionData;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::FunctionCallError;
use codex_extension_api::JsonToolOutput;
use codex_extension_api::ThreadLifecycleContributor;
use codex_extension_api::ThreadStartInput;
use codex_extension_api::ThreadStopInput;
use codex_extension_api::ToolCall;
use codex_extension_api::ToolContributor;
use codex_extension_api::ToolExecutor;
use codex_extension_api::ToolExecutorFuture;
use codex_extension_api::ToolName;
use codex_extension_api::ToolOutput;
use codex_extension_api::ToolSpec;
use codex_protocol::protocol::InternalSessionSource;
use codex_protocol::protocol::SessionSource;
use serde_json::json;

use crate::helper;
use crate::helper::DesktopHelper;
use crate::helper::HelperSource;
use crate::tools::DEFINITIONS;
use crate::tools::DesktopTool;
use crate::tools::NAMES;
use crate::tools::NoteProposals;

/// How long a step waits for the desktop context, or for the displays' screenshots, before going
/// without them.
const CONTEXT_TIMEOUT: Duration = Duration::from_secs(3);

/// Installs JT's desktop tools: `open_app`, `close_window`, `browser_action`, `open_file`,
/// `find_files`, `media_control`, `reminders`, `notes` and `look_at_screen`, served by the desktop
/// helper, with their context for each step offering them. The four that act on the user's apps
/// are quick actions: while a `computer_use` task holds the desktop they are refused at once; the
/// others never wait for it.
pub fn install(builder: &mut ExtensionRegistryBuilder<Config>) {
    let extension = Arc::new(DesktopExtension::default());
    builder.thread_lifecycle_contributor(extension.clone());
    builder.tool_contributor(extension);
}

/// One helper per source for the whole backend, shared by its threads; each thread has a key of
/// its own, so the helper keeps the app catalog each thread's model was shown.
struct DesktopExtension {
    helpers: Mutex<HashMap<HelperSource, Arc<DesktopHelper>>>,
    next_thread: AtomicU64,
    /// The gatekeeper in front of the desktop, which `computer_use` tasks hold.
    lane: DesktopLane,
}

impl Default for DesktopExtension {
    fn default() -> Self {
        Self {
            helpers: Mutex::default(),
            next_thread: AtomicU64::default(),
            lane: DesktopLane::process(),
        }
    }
}

/// The quick actions that act on the user's apps; a read-only tool never waits for the desktop.
const ACTS_ON_THE_DESKTOP: [&str; 4] = ["open_app", "close_window", "browser_action", "open_file"];

/// Marks a `computer_use` task's thread: it holds the desktop while it acts, so its own quick
/// actions go ahead.
struct DesktopTaskThread;

/// Whether a thread is a task that takes the desktop before it acts.
fn takes_the_desktop(source: &SessionSource) -> bool {
    matches!(
        source,
        SessionSource::Internal(InternalSessionSource::ComputerUse)
    )
}

/// The thread's helper and its key there.
struct ThreadDesktop {
    helper: Arc<DesktopHelper>,
    thread: Arc<str>,
}

impl ThreadLifecycleContributor<Config> for DesktopExtension {
    fn on_thread_start<'a>(
        &'a self,
        input: ThreadStartInput<'a, Config>,
    ) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            let Some(source) = helper::location(input.config.codex_self_exe.as_deref()) else {
                return;
            };
            let helper = Arc::clone(
                self.helpers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .entry(source.clone())
                    .or_insert_with(|| Arc::new(DesktopHelper::new(source))),
            );
            let thread: Arc<str> = format!(
                "thread-{}",
                self.next_thread.fetch_add(1, Ordering::Relaxed)
            )
            .into();
            input
                .thread_store
                .insert(ToolStepContextSource(Arc::new(StepContext {
                    helper: Arc::clone(&helper),
                    thread: Arc::clone(&thread),
                })));
            input.thread_store.insert(ThreadDesktop { helper, thread });
            if takes_the_desktop(input.session_source) {
                input.thread_store.insert(DesktopTaskThread);
            }
        })
    }

    fn on_thread_stop<'a>(&'a self, input: ThreadStopInput<'a>) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            if let Some(desktop) = input.thread_store.get::<ThreadDesktop>() {
                desktop.helper.forget(&desktop.thread).await;
            }
        })
    }
}

impl ToolContributor for DesktopExtension {
    fn tools(
        &self,
        _session_store: &ExtensionData,
        thread_store: &ExtensionData,
    ) -> Vec<Arc<dyn for<'call> ToolExecutor<ToolCall<'call>>>> {
        let Some(desktop) = thread_store.get::<ThreadDesktop>() else {
            return Vec::new();
        };
        let lane = thread_store
            .get::<DesktopTaskThread>()
            .is_none()
            .then(|| self.lane.clone());
        let note_proposals = NoteProposals::of(thread_store);
        DEFINITIONS
            .iter()
            .map(|definition| {
                Arc::new(QuickTool {
                    tool: DesktopTool {
                        definition,
                        helper: Arc::clone(&desktop.helper),
                        thread: Arc::clone(&desktop.thread),
                        note_proposals: note_proposals.clone(),
                    },
                    lane: lane
                        .clone()
                        .filter(|_| ACTS_ON_THE_DESKTOP.contains(&definition.name.as_str())),
                }) as Arc<dyn for<'call> ToolExecutor<ToolCall<'call>>>
            })
            .collect()
    }
}

/// A quick action that never waits for the desktop: while a task holds it, the action is
/// refused at once, naming the task and that it can be stopped. The task's own thread has no
/// lane to check.
struct QuickTool {
    tool: DesktopTool,
    lane: Option<DesktopLane>,
}

impl<'call> ToolExecutor<ToolCall<'call>> for QuickTool {
    fn tool_name(&self) -> ToolName {
        self.tool.tool_name()
    }

    fn spec(&self) -> ToolSpec {
        self.tool.spec()
    }

    fn handle<'a>(&'a self, call: ToolCall<'call>) -> ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        let Some(holder) = self.lane.as_ref().and_then(DesktopLane::holder) else {
            return self.tool.handle(call);
        };
        Box::pin(async move {
            let refused: Result<Box<dyn ToolOutput>, FunctionCallError> =
                Ok(Box::new(JsonToolOutput::with_success(
                    json!({
                        "state": "failed",
                        "message": format!(
                            "The desktop is in use: {holder} holds it. Quick actions don't wait \
                             for it. Tell the user, and offer to stop that task if they want this \
                             done now."
                        ),
                        "desktop_holder": {
                            "task_id": holder.task.0,
                            "caller": holder.caller,
                            "objective": holder.objective,
                        },
                    }),
                    Some(false),
                )));
            refused
        })
    }
}

/// The app catalog and the runtime context, and the displays' screenshots for the user's
/// turns while screen context is on.
struct StepContext {
    helper: Arc<DesktopHelper>,
    thread: Arc<str>,
}

impl ToolStepContext for StepContext {
    fn tools(&self) -> &[&str] {
        &NAMES
    }

    fn gather(&self, screens: ScreenContext) -> ExtensionFuture<'_, Option<String>> {
        Box::pin(async move {
            match tokio::time::timeout(CONTEXT_TIMEOUT, self.helper.context(&self.thread, screens))
                .await
            {
                Ok(Ok(response)) => response.context,
                Ok(Err(err)) => {
                    tracing::warn!("{err}");
                    None
                }
                Err(_) => {
                    tracing::warn!("the desktop helper gave no context in time");
                    None
                }
            }
        })
    }

    fn displays(&self) -> ExtensionFuture<'_, Vec<DisplayScreenshot>> {
        Box::pin(async move {
            match tokio::time::timeout(CONTEXT_TIMEOUT, self.helper.displays(&self.thread)).await {
                Ok(Ok(response)) => response
                    .displays
                    .unwrap_or_default()
                    .captured
                    .into_iter()
                    .map(|display| DisplayScreenshot {
                        monitor: display.monitor.number,
                        label: display.monitor.label,
                        image_url: format!(
                            "data:{};base64,{}",
                            display.image.mime_type, display.image.data
                        ),
                    })
                    .collect(),
                Ok(Err(err)) => {
                    tracing::warn!("{err}");
                    Vec::new()
                }
                Err(_) => {
                    tracing::warn!("the desktop helper captured no displays in time");
                    Vec::new()
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "extension_tests.rs"]
mod tests;
