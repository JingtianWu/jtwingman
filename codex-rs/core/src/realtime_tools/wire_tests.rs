use super::*;
use codex_tools::FreeformTool;
use codex_tools::Grammar;
use codex_tools::ToolNamespace;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn namespaced_and_freeform_tools_round_trip_through_function_calls() {
    let spec = ToolSpec::Namespace(ToolNamespace {
        name: "extension".to_string(),
        description: "An extension".to_string(),
        tools: vec![NamespaceTool::Freeform(FreeformTool {
            name: "run".to_string(),
            description: "Run raw input".to_string(),
            deferred: false,
            grammar: Grammar {
                syntax: "lark".to_string(),
                definition: "start: /.+/".to_string(),
            },
        })],
    });
    let (name, tool) = definition(
        ToolName::namespaced("extension", "run"),
        spec,
        ToolExposure::Direct,
    )
    .unwrap();
    assert_eq!(name, "extension__run");
    let call = tool_call(
        &RealtimeFunctionCall {
            call_id: "c".to_string(),
            item_id: "item_1".to_string(),
            name: "extension__run".to_string(),
            arguments: json!({"input":"raw\ninput"}).to_string(),
        },
        &tool,
    )
    .unwrap();
    assert_eq!(call.tool_name, ToolName::namespaced("extension", "run"));
    let ToolPayload::Freeform { input } = call.payload else {
        panic!("expected custom input")
    };
    assert_eq!(input, "raw\ninput");
    assert_eq!(
        serde_json::to_value(&tool.definition.parameters).unwrap(),
        json!({"type":"object", "properties":{"input":{"type":"string"}}, "required":["input"]})
    );
}

#[test]
fn discovered_tools_use_the_same_realtime_names_and_schemas() {
    let parameters = JsonSchema::object(
        BTreeMap::from([("city".to_string(), JsonSchema::string(/*description*/ None))]),
        /*required*/ None,
        /*additional_properties*/ None,
    );
    let found = LoadableToolSpec::Namespace(ToolNamespace {
        name: "weather".to_string(),
        description: "Weather".to_string(),
        tools: vec![NamespaceTool::Function(FunctionTool {
            name: "forecast".to_string(),
            description: "Forecast".to_string(),
            strict: false,
            deferred: true,
            parameters: parameters.clone(),
            output_schema: None,
        })],
    });
    assert_eq!(
        search_tools(&[found]),
        vec![FunctionTool {
            name: "weather__forecast".to_string(),
            description: "Forecast".to_string(),
            strict: false,
            deferred: false,
            parameters,
            output_schema: None,
        }]
    );
}
