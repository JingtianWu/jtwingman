//! A new session set up as a delegation asks: its options, its first prompt, and whether the
//! executor can hold a goal.

use crate::AcpClient;
use crate::Authority;
use crate::DelegateRequest;
use crate::DelegationError;
use crate::Speed;
use crate::Strategy;
use crate::protocol::ContentBlock;
use crate::protocol::NewSessionResponse;
use crate::protocol::SessionConfigOption;
use crate::protocol::SessionId;

type Result<T> = std::result::Result<T, DelegationError>;

/// The agent-side ids of the session options JT sets; where executors name one differently,
/// codex-acp's comes first, then claude-agent-acp's.
const MODEL_OPTIONS: [&str; 1] = ["model"];
const EFFORT_OPTIONS: [&str; 2] = ["reasoning_effort", "effort"];
const FAST_OPTIONS: [&str; 2] = ["fast-mode", "fast"];
/// The executor's own approval mode, chosen by the kind its `_meta` names: the first mode that
/// asks, or the one that needs no asking.
const MODE_OPTION: &str = "mode";
const ASK_KIND: &str = "standard";
const FULL_ACCESS_KIND: &str = "full_access";
/// A mode in which the executor's own reviewer decides its approvals.
const AUTO_REVIEW_KIND: &str = "auto_review";
const PLAN_KIND: &str = "plan";
/// The modes known to ask before any change, by the value and the description an executor
/// gives them as its `mode` setting: what the mode allows, not what it is called. Codex's
/// `read-only` mode writes in its working folder without asking ("Always ask to edit external
/// files"), so it is not one; Gemini CLI offers its modes only as session modes, not as a
/// setting.
const ASKS_BEFORE_ANY_CHANGE: [(&str, &str); 1] = [
    // Claude Code's Manual mode.
    ("default", "Always ask before making changes"),
];
/// Why a read-only conversation's work does not start at an executor without such a mode.
pub(crate) const NO_ASKING_MODE: &str = "In a Read Only conversation JT starts an executor only \
     in a mode that asks before any change, and this executor offers none. Ask the user to change \
     the conversation's permission mode to delegate this work.";
/// Codex keeps planning apart from its approval mode, as a collaboration mode.
const COLLABORATION_MODE_OPTION: &str = "collaboration_mode";
const PLAN_MODE: &str = "plan";
const DEFAULT_MODE: &str = "default";
/// The goal extension's control method and its advertisement in `initialize`'s `_meta`.
pub(crate) const GOAL_CONTROL_METHOD: &str = "_session/goal";
const GOAL_META: &str = "goal";

pub(crate) fn prompt_content(request: &DelegateRequest) -> Vec<ContentBlock> {
    let mut content = vec![ContentBlock::text(request.instruction.clone())];
    content.extend(request.attachments.iter().map(|path| {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        ContentBlock::ResourceLink {
            name,
            uri: format!("file://{}", path.display()),
        }
    }));
    content
}

fn offered<'a>(options: &[SessionConfigOption], ids: &[&'a str]) -> Option<&'a str> {
    ids.iter()
        .find(|id| options.iter().any(|offered| offered.id == **id))
        .copied()
}

/// The first value of the executor's mode option that is of `kind`.
fn mode_of_kind(options: &[SessionConfigOption], kind: &str) -> Option<String> {
    options
        .iter()
        .find(|offered| offered.id == MODE_OPTION)?
        .choices()
        .into_iter()
        .find(|(_, choice_kind)| choice_kind.as_deref() == Some(kind))
        .map(|(value, _)| value)
}

/// The executor's mode that asks before any change, judged by what the mode says it does.
fn mode_asking_before_any_change(options: &[SessionConfigOption]) -> Option<String> {
    fn entries(entry: &serde_json::Value) -> Vec<&serde_json::Value> {
        match entry.get("options").and_then(serde_json::Value::as_array) {
            Some(group) => group.iter().collect(),
            None => vec![entry],
        }
    }
    options
        .iter()
        .find(|offered| offered.id == MODE_OPTION)?
        .options
        .iter()
        .flat_map(entries)
        .find_map(|entry| {
            let value = entry.get("value")?.as_str()?;
            let description = entry.get("description")?.as_str()?;
            ASKS_BEFORE_ANY_CHANGE
                .contains(&(value, description))
                .then(|| value.to_string())
        })
}

/// The mode JT's authority takes at this executor, when it offers one that fits.
fn authority_mode(options: &[SessionConfigOption], authority: Authority) -> Option<String> {
    if authority == Authority::ReadOnly {
        return mode_asking_before_any_change(options);
    }
    if authority == Authority::FullAccess
        && let Some(mode) = mode_of_kind(options, FULL_ACCESS_KIND)
    {
        return Some(mode);
    }
    if authority == Authority::Reviewed
        && let Some(mode) = mode_of_kind(options, AUTO_REVIEW_KIND)
    {
        return Some(mode);
    }
    // Without a bypass mode, the executor asks and JT answers under its own authority.
    mode_of_kind(options, ASK_KIND)
}

/// Whether the executor's session is in a mode where its own reviewer decides approvals.
pub(crate) fn reviews_itself(options: &[SessionConfigOption]) -> bool {
    let Some(mode) = options.iter().find(|offered| offered.id == MODE_OPTION) else {
        return false;
    };
    let current = mode
        .current_value
        .as_ref()
        .and_then(serde_json::Value::as_str);
    mode.choices().into_iter().any(|(value, kind)| {
        Some(value.as_str()) == current && kind.as_deref() == Some(AUTO_REVIEW_KIND)
    })
}

/// The setting that turns planning on or off: Codex's collaboration mode, else a mode of the
/// plan kind, left for the mode JT's authority takes.
pub(crate) fn planning(
    options: &[SessionConfigOption],
    on: bool,
    authority: Authority,
) -> Result<(&'static str, String)> {
    if offered(options, &[COLLABORATION_MODE_OPTION]).is_some() {
        let mode = if on { PLAN_MODE } else { DEFAULT_MODE };
        return Ok((COLLABORATION_MODE_OPTION, mode.to_string()));
    }
    let mode = if on {
        mode_of_kind(options, PLAN_KIND)
    } else {
        authority_mode(options, authority)
    };
    mode.map(|mode| (MODE_OPTION, mode))
        .ok_or_else(|| DelegationError::Refused("this executor offers no plan setting".to_string()))
}

/// The first model the executor lists for the sign-in, when the session's current one is not
/// listed: codex-acp then still offers it first under its bare id, with no description. Codex
/// takes such a model from a project's `.codex/config.toml` (the user's own, when the work is
/// in the user's home folder), which the sign-in may not serve.
fn listed_model_instead(options: &[SessionConfigOption]) -> Option<String> {
    let option = options
        .iter()
        .find(|offered| offered.id == MODEL_OPTIONS[0])?;
    let current = option.current_value.as_ref()?.as_str()?;
    let entry = option
        .options
        .iter()
        .find(|entry| entry.get("value").and_then(serde_json::Value::as_str) == Some(current))?;
    let unlisted = entry.get("name").and_then(serde_json::Value::as_str) == Some(current)
        && entry
            .get("description")
            .is_none_or(serde_json::Value::is_null);
    if !unlisted {
        return None;
    }
    option
        .choices()
        .into_iter()
        .map(|(value, _)| value)
        .find(|value| value != current)
}

/// Sets what the request asks of the session and returns the options it then offers; a setting
/// the executor does not offer is refused rather than silently ignored.
pub(crate) async fn apply_options(
    client: &AcpClient,
    session: &NewSessionResponse,
    request: &DelegateRequest,
) -> Result<Vec<SessionConfigOption>> {
    let options = session.config_options.clone().unwrap_or_default();
    let mut options =
        apply_authority(client, &session.session_id, options, request.authority).await?;
    if request.model.is_none()
        && request.executor == crate::CODEX_EXECUTOR_ID
        && let Some(model) = listed_model_instead(&options)
    {
        let response = client
            .set_config_option(
                session.session_id.clone(),
                MODEL_OPTIONS[0].to_string(),
                model,
            )
            .await?;
        options = response.config_options;
    }
    let mut settings: Vec<(&[&str], &str, String)> = Vec::new();
    if let Some(model) = &request.model {
        settings.push((&MODEL_OPTIONS, "model", model.clone()));
    }
    if let Some(effort) = &request.reasoning_effort {
        settings.push((&EFFORT_OPTIONS, "reasoning effort", effort.clone()));
    }
    if let Some(speed) = request.speed {
        let value = if speed == Speed::Fast { "on" } else { "off" };
        settings.push((&FAST_OPTIONS, "speed", value.to_string()));
    }
    for (ids, setting, value) in settings {
        let Some(option) = offered(&options, ids) else {
            return Err(DelegationError::Refused(format!(
                "this executor offers no {setting} setting"
            )));
        };
        let response = client
            .set_config_option(session.session_id.clone(), option.to_string(), value)
            .await?;
        options = response.config_options;
    }
    if request.strategy == Strategy::Plan {
        let (option, value) = planning(&options, true, request.authority)?;
        let response = client
            .set_config_option(session.session_id.clone(), option.to_string(), value)
            .await?;
        options = response.config_options;
    }
    Ok(options)
}

/// The mode `authority` sets at an executor offering `options`: none when it offers none that
/// fits, and the executor asks as it does; refused for a read-only conversation's work at an
/// executor with no mode that asks before any change.
fn mode_for(options: &[SessionConfigOption], authority: Authority) -> Result<Option<String>> {
    let mode = authority_mode(options, authority);
    if authority == Authority::ReadOnly && mode.is_none() {
        return Err(DelegationError::Refused(NO_ASKING_MODE.to_string()));
    }
    Ok(mode)
}

/// Applies the delegation's authority on both new and loaded executor sessions.
pub(crate) async fn apply_authority(
    client: &AcpClient,
    session_id: &SessionId,
    mut options: Vec<SessionConfigOption>,
    authority: Authority,
) -> Result<Vec<SessionConfigOption>> {
    // JT's authority sets the executor's mode where it has one that fits, so every request
    // beyond JT's grant comes to JT; an executor without one asks as it does. A read-only
    // conversation's work needs a mode that asks before any change, or it does not start.
    if let Some(mode) = mode_for(&options, authority)? {
        let response = client
            .set_config_option(session_id.clone(), MODE_OPTION.to_string(), mode)
            .await?;
        options = response.config_options;
    }
    Ok(options)
}

pub(crate) fn supports_goal(client: &AcpClient) -> bool {
    goal_control(client.initialize_response().meta.as_ref()).is_some()
}

/// Whether the executor keeps a goal's token budget: its goal control says that `set` takes
/// one, which the executor itself enforces.
pub(crate) fn supports_goal_budget(client: &AcpClient) -> bool {
    offers_goal_budget(client.initialize_response().meta.as_ref())
}

/// The goal control an executor's `initialize` metadata advertises, if any.
fn goal_control(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<&serde_json::Value> {
    meta.and_then(|meta| meta.get(GOAL_META)).filter(|goal| {
        goal.get("controlMethod")
            .and_then(serde_json::Value::as_str)
            == Some(GOAL_CONTROL_METHOD)
    })
}

fn offers_goal_budget(meta: Option<&serde_json::Map<String, serde_json::Value>>) -> bool {
    goal_control(meta)
        .and_then(|goal| goal.get("tokenBudget"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}

#[cfg(test)]
#[path = "session_setup_tests.rs"]
mod tests;
