use super::*;
use pretty_assertions::assert_eq;

#[test]
fn hosted_routes_are_told_from_local_servers() {
    assert!(is_cloud_model_ref("gpt-oss:120b-cloud"));
    assert!(is_cloud_model_ref("kimi-k3:cloud"));
    assert!(!is_cloud_model_ref("llama3:8b"));
    assert!(!is_cloud_model_ref("qwen3"));
    assert!(is_cloud_origin("https://ollama.com/api"));
    assert!(!is_cloud_origin("http://127.0.0.1:11434"));
    assert_eq!(wire_model_id("ollama/llama3", "ollama"), "llama3");
    assert_eq!(wire_model_id("my-ollama/llama3", "my-ollama"), "llama3");
    assert_eq!(normalize_cloud_model_id("GLM-5.2:cloud"), "glm-5.2");
    assert!(supports_cloud_full_thinking_effort("deepseek-v4-pro-cloud"));
    assert!(is_cloud_kimi_model_ref("ollama/kimi-k3:cloud"));
}

#[test]
fn local_servers_are_told_from_remote_ones() {
    for local in [
        "http://127.0.0.1:11434",
        "http://localhost:11434",
        "http://localhost.:11434",
        "http://[::1]:11434",
        "http://0.0.0.0:11434",
        "http://192.168.1.20:11434",
        "http://172.20.0.2:11434",
        "http://10.0.0.5:11434",
        "http://[fd00::1]:11434",
        "http://gpu-box:11434",
        "http://studio.local:11434",
        "http://host.docker.internal:11434",
    ] {
        assert!(is_local_base_url(local), "{local}");
    }
    for remote in [
        "https://ollama.com",
        "http://172.32.0.1:11434",
        "https://gpu.example.com",
        "not a url",
    ] {
        assert!(!is_local_base_url(remote), "{remote}");
    }
    assert!(is_hosted_cloud("https://api.ollama.com/v1"));
    assert!(is_hosted_cloud("https://ollama.com"));
    assert!(!is_hosted_cloud("https://notollama.com"));
}
