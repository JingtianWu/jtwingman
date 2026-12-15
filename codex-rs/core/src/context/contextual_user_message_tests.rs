use super::*;
use crate::context::ContextualUserFragment;
use crate::context::InternalContextSource;
use crate::context::InternalModelContextFragment;
use crate::responses_records::is_contextual_user_fragment;
use crate::responses_records::parse_visible_hook_prompt_message;
use codex_protocol::items::HookPromptFragment;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use pretty_assertions::assert_eq;

#[test]
fn detects_environment_context_fragment() {
    assert!(is_contextual_user_fragment(&ContentItem::InputText {
        text: "<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>".to_string(),
    }));
}

#[test]
fn detects_skill_instructions_fragment_case_insensitively() {
    for text in [
        "<skill>\n<name>demo</name>\n</skill>",
        "  <SKILL>\n<name>demo</name>\n</SKILL>  ",
    ] {
        assert!(is_contextual_user_fragment(&ContentItem::InputText {
            text: text.to_string(),
        }));
    }
}

#[test]
fn detects_agents_instructions_fragment() {
    for text in [
        "# AGENTS.md instructions for /tmp\n\n<INSTRUCTIONS>\nbody\n</INSTRUCTIONS>",
        "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nbody\n</INSTRUCTIONS>",
    ] {
        assert!(is_contextual_user_fragment(&ContentItem::InputText {
            text: text.to_string(),
        }));
    }
}

#[test]
fn renders_agents_instructions_with_legacy_directory_header() {
    assert_eq!(
        UserInstructions {
            directory: Some("/tmp".to_string()),
            text: "body".to_string(),
        }
        .render(),
        "# AGENTS.md instructions for /tmp\n\n<INSTRUCTIONS>\nbody\n</INSTRUCTIONS>"
    );
}

#[test]
fn renders_agents_instructions_without_directory_header() {
    assert_eq!(
        UserInstructions {
            directory: None,
            text: "body".to_string(),
        }
        .render(),
        "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nbody\n</INSTRUCTIONS>"
    );
}

#[test]
fn detects_subagent_notification_fragment_case_insensitively() {
    assert!(is_contextual_user_fragment(&ContentItem::InputText {
        text: "<SUBAGENT_NOTIFICATION>{}</subagent_notification>".to_string()
    }));
}

#[test]
fn detects_internal_model_context_fragment() {
    let fragment = InternalModelContextFragment::new(
        InternalContextSource::from_static("extension"),
        "Internal steering.",
    );
    let text = fragment.render();

    assert_eq!(
        fragment.content_kind(),
        ContentItemKind("extension.internal_context".to_string())
    );
    assert_eq!(
        text,
        "<codex_internal_context source=\"extension\">\nInternal steering.\n</codex_internal_context>"
    );
    assert!(is_contextual_user_fragment(&ContentItem::InputText {
        text
    }));
}

#[test]
fn detects_recommended_plugins_fragment() {
    assert!(is_contextual_user_fragment(&ContentItem::InputText {
        text: "<recommended_plugins>\n- Google Drive (google-drive@openai-curated-remote)\n</recommended_plugins>"
            .to_string(),
    }));
}

#[test]
fn detects_legacy_goal_context_fragment() {
    assert!(is_contextual_user_fragment(&ContentItem::InputText {
        text: "<goal_context>\nContinue working toward the active thread goal.\n</goal_context>"
            .to_string(),
    }));
}

#[test]
fn does_not_hide_arbitrary_context_tags() {
    assert!(!is_contextual_user_fragment(&ContentItem::InputText {
        text: "<project_context>\nbody\n</project_context>".to_string(),
    }));
}

#[test]
fn rejects_invalid_internal_model_context_source() {
    assert!(!is_contextual_user_fragment(&ContentItem::InputText {
        text: "<codex_internal_context source=\"Extension\">\nbody\n</codex_internal_context>"
            .to_string(),
    }));
}

#[test]
fn contextual_user_fragment_is_dyn_compatible() {
    let fragment: Box<dyn ContextualUserFragment> = Box::new(InternalModelContextFragment::new(
        InternalContextSource::from_static("extension"),
        "Internal steering.",
    ));

    assert_eq!(
        fragment.render(),
        "<codex_internal_context source=\"extension\">\nInternal steering.\n</codex_internal_context>"
    );
}

#[test]
fn ignores_regular_user_text() {
    assert!(!is_contextual_user_fragment(&ContentItem::InputText {
        text: "hello".to_string(),
    }));
}

#[test]
fn detects_recorded_hook_prompt_fragment_and_decodes_escaping() {
    let content = vec![ContentItem::InputText {
        text: r#"<hook_prompt hook_run_id="hook-run-1">Retry with &quot;waves&quot; &amp; &lt;tides&gt;</hook_prompt>"#.to_string(),
    }];

    let [content_item] = content.as_slice() else {
        panic!("expected a single content item");
    };

    assert!(is_contextual_user_fragment(content_item));

    let parsed = parse_visible_hook_prompt_message(/*id*/ None, content.as_slice())
        .expect("visible hook prompt");
    assert_eq!(
        parsed.fragments,
        vec![HookPromptFragment {
            text: r#"Retry with "waves" & <tides>"#.to_string(),
            hook_run_id: "hook-run-1".to_string(),
        }],
    );
}
