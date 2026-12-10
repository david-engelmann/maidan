//! `plugins/maidan/` is the Claude Code package, and the root
//! `.claude-plugin/marketplace.json` offers it. It lives in its own folder
//! because HOL's release workflow scans the plugin folder it is given and no
//! repository policy, so a folder holding only what the plugin installs is
//! what makes the scan describe the plugin and not the whole repository.
//!
//! The plugin must stay a listing of the hosted server alone: one MCP server
//! at maidan.world over HTTP, signed in through the browser, with no header,
//! token or variable of its own, and an icon inside the folder. Its skills,
//! icon, license and security policy are copies, and must match their
//! sources byte for byte.

use std::path::{Path, PathBuf};

use serde_json::Value;

const PLUGIN: &str = "plugins/maidan";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn json(path: &str) -> Value {
    let text = std::fs::read_to_string(repo().join(path)).expect(path);
    serde_json::from_str(&text).expect("JSON")
}

/// Every file under `dir`, relative to it, sorted.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path.strip_prefix(dir).expect("under dir").to_path_buf());
            }
        }
    }
    found.sort();
    found
}

#[test]
fn the_claude_code_plugin_lists_the_hosted_server_and_an_icon_inside_its_folder() {
    let m = json(&format!("{PLUGIN}/.claude-plugin/plugin.json"));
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
    assert!(
        repo().join(PLUGIN).join(icon).is_file(),
        "icon {icon} exists inside {PLUGIN}"
    );
}

#[test]
fn the_plugin_folder_holds_exact_copies_of_its_sources() {
    let root = repo();
    let plugin = root.join(PLUGIN);
    let pairs = [
        ("LICENSE", "LICENSE"),
        ("SECURITY.md", "SECURITY.md"),
        (
            "assets/maidan-icon-400.png",
            "docs/assets/listing/maidan-icon-400.png",
        ),
    ];
    for (copy, source) in pairs {
        assert_eq!(
            std::fs::read(plugin.join(copy)).expect(copy),
            std::fs::read(root.join(source)).expect(source),
            "{PLUGIN}/{copy} differs from {source}; copy it over"
        );
    }
    for skill in ["maidan-claimant", "maidan-reviewer"] {
        let copy = plugin.join("skills").join(skill);
        let source = root.join("examples/claude-code").join(skill);
        assert_eq!(
            files(&copy),
            files(&source),
            "{PLUGIN}/skills/{skill} has other files than its source"
        );
        for file in files(&source) {
            assert_eq!(
                std::fs::read(copy.join(&file)).expect("copy"),
                std::fs::read(source.join(&file)).expect("source"),
                "{PLUGIN}/skills/{skill}/{} differs from its source; copy it over",
                file.display()
            );
        }
    }
    let skills: Vec<_> = files(&plugin.join("skills"))
        .into_iter()
        .filter_map(|path| path.iter().next().map(PathBuf::from))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(
        skills,
        [
            PathBuf::from("maidan-claimant"),
            PathBuf::from("maidan-reviewer")
        ],
        "the plugin ships the claimant and reviewer skills only"
    );
}

#[test]
fn the_marketplace_offers_the_plugin_from_its_folder() {
    let market = json(".claude-plugin/marketplace.json");
    assert_eq!(market["name"], "maidan");
    let plugins = market["plugins"].as_array().expect("plugins");
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["name"], "maidan");
    assert_eq!(plugins[0]["source"], format!("./{PLUGIN}"));
    assert!(
        !repo().join(".claude-plugin/plugin.json").exists(),
        "the root is a marketplace only; the plugin's manifest is in {PLUGIN}"
    );
}

#[test]
fn hol_scans_the_plugin_folder() {
    let workflow = std::fs::read_to_string(repo().join(".github/workflows/hol-plugin-release.yml"))
        .expect("hol-plugin-release.yml");
    assert!(
        workflow.contains(&format!("plugin_dir: {PLUGIN}\n")),
        "hol-plugin-release.yml scans {PLUGIN}"
    );
}
