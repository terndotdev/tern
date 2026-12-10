use super::*;

#[test]
fn mcp_configuration_is_bound_to_its_application_thread() {
    let mut input = json!({
        "threadId": "app-thread",
        "mcpSession": {
            "endpoint": "http://127.0.0.1:1234/mcp",
            "authorizationHeader": "Bearer fixture",
            "tools": {
                "disabledSkills": ["fixture-skill"],
                "servers": [
                    {"name": "local", "transport": {
                        "type":"stdio", "command": "/fixture/command", "args": [],
                        "env": [{"name":"EXAMPLE","value":"fixture"}]
                    }},
                    {"name":"remote", "transport": {
                        "type":"http", "url":"https://example.test/mcp",
                        "headers": [{"name":"X-Example","value":"fixture"}]
                    }}
                ]
            }
        }
    });
    let config = ThreadConfig::from_session(&mut input);
    assert!(input.get("mcpSession").is_none());
    let loaded = Map::from_iter([
        ("from_file".into(), json!({"command":"example"})),
        ("local".into(), json!({"command":"overridden"})),
        ("has.dot".into(), json!({"command":"ignored"})),
    ]);
    let matching = config.settings("app-thread", &loaded);
    assert_eq!(
        matching["mcp_servers.t3-code"]["http_headers"]["Authorization"],
        "Bearer fixture"
    );
    assert_eq!(
        matching["mcp_servers.t3-code"]["disabled_tools"],
        json!(DIRECT_TOOLS)
    );
    assert_eq!(
        matching["mcp_servers.t3-code-direct"]["enabled_tools"],
        json!(DIRECT_TOOLS)
    );
    assert_eq!(
        matching["mcp_servers.local"]["env"][THREAD_ENV],
        "app-thread"
    );
    assert!(!matching.contains_key("mcp_servers.local.env.T3CODE_THREAD_ID"));
    assert_eq!(
        matching["mcp_servers.remote"]["http_headers"]["X-Example"],
        "fixture"
    );
    assert!(matching["mcp_servers.remote"].get("env").is_none());
    assert_eq!(
        matching["mcp_servers.from_file.env.T3CODE_THREAD_ID"],
        "app-thread"
    );
    assert!(!matching.contains_key("mcp_servers.has.dot.env.T3CODE_THREAD_ID"));
    assert_eq!(matching["skills"]["config"][0]["name"], "fixture-skill");

    let unrelated = config.settings("other-thread", &loaded);
    assert_eq!(unrelated["mcp_servers.t3-code.enabled"], false);
    assert_eq!(unrelated["mcp_servers.t3-code-direct.enabled"], false);
    assert!(!unrelated.contains_key("mcp_servers.t3-code"));
    assert!(!unrelated.contains_key("mcp_servers.remote"));
    assert!(!unrelated.contains_key("skills"));
}
