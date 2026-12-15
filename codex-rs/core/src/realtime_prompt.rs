use codex_prompts::BACKEND_PROMPT;
use codex_prompts::IDENTITY_PROMPT;
use codex_prompts::personality_prompt;
use codex_protocol::config_types::Personality;
const IDENTITY_PLACEHOLDER: &str = "{{ identity }}";
const PERSONALITY_PLACEHOLDER: &str = "{{ personality }}";
const SHARED_PLACEHOLDER: &str = "{{ shared }}";

pub(crate) fn prepare_realtime_backend_prompt(
    prompt: Option<Option<String>>,
    config_prompt: Option<String>,
    personality: Personality,
) -> String {
    if let Some(config_prompt) = config_prompt
        && !config_prompt.trim().is_empty()
    {
        return config_prompt;
    }

    match prompt {
        Some(Some(prompt)) => return prompt,
        Some(None) => return String::new(),
        None => {}
    }

    BACKEND_PROMPT
        .trim_end()
        .replace(IDENTITY_PLACEHOLDER, IDENTITY_PROMPT.trim_end())
        .replace(PERSONALITY_PLACEHOLDER, personality_prompt(personality))
        .replace(
            SHARED_PLACEHOLDER,
            &codex_prompts::steps::fast_session_sections(),
        )
}

#[cfg(test)]
mod tests {
    use super::prepare_realtime_backend_prompt;
    use codex_protocol::config_types::Personality;

    #[test]
    fn prepare_realtime_backend_prompt_prefers_config_override() {
        assert_eq!(
            prepare_realtime_backend_prompt(
                Some(Some("prompt from request".to_string())),
                Some("prompt from config".to_string()),
                Personality::Friendly,
            ),
            "prompt from config"
        );
    }

    #[test]
    fn prepare_realtime_backend_prompt_uses_request_prompt() {
        assert_eq!(
            prepare_realtime_backend_prompt(
                Some(Some("prompt from request".to_string())),
                /*config_prompt*/ None,
                Personality::Friendly,
            ),
            "prompt from request"
        );
    }

    #[test]
    fn prepare_realtime_backend_prompt_preserves_empty_request_prompt() {
        assert_eq!(
            prepare_realtime_backend_prompt(
                Some(Some(String::new())),
                /*config_prompt*/ None,
                Personality::Friendly
            ),
            ""
        );
        assert_eq!(
            prepare_realtime_backend_prompt(
                Some(None),
                /*config_prompt*/ None,
                Personality::Friendly
            ),
            ""
        );
    }

    #[test]
    fn prepare_realtime_backend_prompt_renders_jts_identity_and_personality() {
        for personality in [
            Personality::Default,
            Personality::Friendly,
            Personality::Pragmatic,
        ] {
            let prompt = prepare_realtime_backend_prompt(
                /*prompt*/ None,
                /*config_prompt*/ None,
                personality,
            );

            assert!(prompt.starts_with(&format!(
                "## Identity, tone, and role\n\n{}\n\n{}\n\n## Speech output and user inputs",
                codex_prompts::IDENTITY_PROMPT.trim_end(),
                codex_prompts::personality_prompt(personality)
            )));
            assert!(!prompt.contains("{{"));
            assert!(!prompt.contains("Codex"));
        }
    }
}
