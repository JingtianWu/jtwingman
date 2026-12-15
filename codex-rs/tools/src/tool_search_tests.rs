use super::*;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

#[test]
fn top_level_function_search_results_use_the_default_namespace() {
    let function_tool = FunctionTool {
        name: "lookup_order".to_string(),
        description: "Look up an order".to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            BTreeMap::new(),
            /*required*/ None,
            /*additional_properties*/ None,
        ),
        output_schema: Some(serde_json::json!({ "type": "object" })),
    };
    let search_info = ToolSearchInfo::from_tool_spec(
        ToolSpec::Function(function_tool.clone()),
        /*source_info*/ None,
    )
    .expect("top-level function should be searchable");

    assert_eq!(
        (search_info.entry.search_text, search_info.entry.output),
        (
            "lookup_order lookup order Look up an order".to_string(),
            LoadableToolSpec::Namespace(ToolNamespace {
                name: "functions".to_string(),
                description: String::new(),
                tools: vec![NamespaceTool::Function(FunctionTool {
                    deferred: true,
                    output_schema: None,
                    ..function_tool
                })],
            }),
        )
    );
}

#[test]
fn top_level_custom_tools_are_searchable() {
    let custom_tool = crate::FreeformTool {
        name: "apply_patch".to_string(),
        description: "Apply a patch".to_string(),
        deferred: false,
        grammar: crate::Grammar {
            syntax: "lark".to_string(),
            definition: "start: \"patch\"".to_string(),
        },
    };
    let search_info = ToolSearchInfo::from_tool_spec(
        ToolSpec::Freeform(custom_tool.clone()),
        /*source_info*/ None,
    )
    .expect("top-level custom tool should be searchable");

    assert_eq!(
        (search_info.entry.search_text, search_info.entry.output),
        (
            "apply_patch Apply a patch lark".to_string(),
            LoadableToolSpec::Namespace(ToolNamespace {
                name: "functions".to_string(),
                description: String::new(),
                tools: vec![NamespaceTool::Freeform(crate::FreeformTool {
                    deferred: true,
                    ..custom_tool
                })],
            }),
        )
    );
}

#[test]
fn default_search_text_uses_model_visible_namespace_metadata_once() {
    let mut schedule_schema = JsonSchema::object(
        BTreeMap::from([(
            "timezone".to_string(),
            JsonSchema::string(Some("IANA timezone.".to_string())),
        )]),
        /*required*/ None,
        /*additional_properties*/ None,
    );
    schedule_schema.description = Some("Schedule settings.".to_string());
    let mut parameters = JsonSchema::object(
        BTreeMap::from([
            (
                "mode".to_string(),
                JsonSchema::string(Some("Update mode.".to_string())),
            ),
            ("schedule".to_string(), schedule_schema),
        ]),
        /*required*/ None,
        /*additional_properties*/ None,
    );
    parameters.description = Some("Automation options.".to_string());
    let spec = ToolSpec::Namespace(crate::ToolNamespace {
        name: "codex_app".to_string(),
        description: "Manage Codex automations.".to_string(),
        tools: vec![NamespaceTool::Function(FunctionTool {
            name: "automation_update".to_string(),
            description: "Create or update automations.".to_string(),
            strict: false,
            deferred: false,
            parameters,
            output_schema: None,
        })],
    });

    let search_info = ToolSearchInfo::from_tool_spec(spec, /*source_info*/ None)
        .expect("namespace should be searchable");

    assert_eq!(
        search_info.entry.search_text,
        "codex_app Manage Codex automations. automation_update automation update Create or update automations. Automation options. mode Update mode. schedule Schedule settings. timezone IANA timezone."
    );
}

#[test]
fn mixed_namespaced_function_and_custom_tools_are_searchable() {
    let function_tool = FunctionTool {
        name: "lookup_order".to_string(),
        description: "Look up an order".to_string(),
        strict: false,
        deferred: false,
        parameters: JsonSchema::object(
            BTreeMap::new(),
            /*required*/ None,
            /*additional_properties*/ None,
        ),
        output_schema: Some(serde_json::json!({"type": "object"})),
    };
    let custom_tool = crate::FreeformTool {
        name: "apply_patch".to_string(),
        description: "Apply a patch".to_string(),
        deferred: false,
        grammar: crate::Grammar {
            syntax: "lark".to_string(),
            definition: "start: \"patch\"".to_string(),
        },
    };
    let spec = ToolSpec::Namespace(crate::ToolNamespace {
        name: "editor".to_string(),
        description: "Editing tools".to_string(),
        tools: vec![
            NamespaceTool::Function(function_tool.clone()),
            NamespaceTool::Freeform(custom_tool.clone()),
        ],
    });

    let search_info = ToolSearchInfo::from_tool_spec(spec, /*source_info*/ None)
        .expect("mixed namespace should be searchable");

    assert_eq!(
        search_info.entry.search_text,
        "editor Editing tools lookup_order lookup order Look up an order apply_patch Apply a patch lark"
    );
    assert_eq!(
        search_info.entry.output,
        LoadableToolSpec::Namespace(crate::ToolNamespace {
            name: "editor".to_string(),
            description: "Editing tools".to_string(),
            tools: vec![
                NamespaceTool::Function(FunctionTool {
                    deferred: true,
                    output_schema: None,
                    ..function_tool
                }),
                NamespaceTool::Freeform(crate::FreeformTool {
                    deferred: true,
                    ..custom_tool
                }),
            ],
        })
    );
}
