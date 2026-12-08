//! `.claude-plugin/plugin.json` is the Claude Code package, and HOL's plugin
//! registry reads Maidan's icon and license from it. It must stay a listing of
//! the hosted server alone: one MCP server at maidan.world over HTTP, signed in
//! through the browser, with no header, token or variable of its own, an icon
//! path that exists, and a marketplace entry that points at it.

use std::path::PathBuf;

use serde_json::Value;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn json(path: &str) -> Value {
    let text = std::fs::read_to_string(repo().join(path)).expect(path);
    serde_json::from_str(&text).expect("JSON")
}

#[test]
fn the_claude_code_plugin_lists_the_hosted_server_and_an_icon_that_exists() {
    let m = json(".claude-plugin/plugin.json");
    assert_eq!(m["name"], "maidan");
    assert_eq!(m["license"], "MIT");
    assert_eq!(m["privacyPolicyUrl"], "https://maidan.world/privacy");

    let servers = m["mcpServers"].as_object().expect("inline mcpServers");
    assert_eq!(servers.len(), 1, "exactly one MCP server");
    let maidan = servers["maidan"].as_object().expect("the maidan server");
    assert_eq!(maidan["type"], "http");
    assert_eq!(maidan["url"], "https://maidan.world/mcp/streamable");
    assert_eq!(
        maidan.len(),
        2,
        "no headers, token or variables: Claude Code signs the user in"
    );

    let icon = m["icon"].as_str().expect("icon");
    let icon = icon.trim_start_matches("./");
    assert!(!icon.contains("..") && !icon.starts_with('/'));
    assert!(repo().join(icon).is_file(), "icon {icon} exists");

    for skill in ["maidan-claimant", "maidan-reviewer"] {
        let path = repo().join("skills").join(skill).join("SKILL.md");
        assert!(path.is_file(), "the plugin's {skill} skill exists");
    }
}

#[test]
fn the_marketplace_offers_the_plugin_from_the_repository_root() {
    let market = json(".claude-plugin/marketplace.json");
    assert_eq!(market["name"], "maidan");
    let plugins = market["plugins"].as_array().expect("plugins");
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["name"], "maidan");
    assert_eq!(plugins[0]["source"], "./");
}
