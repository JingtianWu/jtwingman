use codex_protocol::config_types::Personality;

/// Who JT is: the opening of every model's instructions and of voice's.
pub const IDENTITY_PROMPT: &str = include_str!("../templates/identity/identity.md");
/// The text of a personality: what fills every model's personality slot and voice's.
pub fn personality_prompt(personality: Personality) -> &'static str {
    match personality {
        Personality::Default => include_str!("../templates/identity/personality.md"),
        Personality::Friendly => include_str!("../templates/identity/personality_friendly.md"),
        Personality::Pragmatic => include_str!("../templates/identity/personality_pragmatic.md"),
    }
    .trim_end()
}
