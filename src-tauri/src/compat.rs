use serde_json::Value;
use std::path::{Path, PathBuf};

// The plugin is `frugale@frugale` (marketplace `frugale`); an install that was never renamed is `frugal@frugal`. The renamed one comes first.
pub const PLUGIN_IDS: [&str; 2] = ["frugale@frugale", "frugal@frugal"];
pub const MARKETPLACES: [&str; 2] = ["frugale", "frugal"];

pub const GITHUB_MARKETPLACE: &str = "Frugale/frugale";

pub fn is_plugin_id(id: &str) -> bool { PLUGIN_IDS.contains(&id) }

pub fn marketplace(known: &Value) -> Option<&'static str> {
    MARKETPLACES.into_iter().find(|name| known.get(*name).is_some_and(|entry| !entry.is_null()))
}

pub fn plugin_id(market: &str) -> Option<&'static str> {
    PLUGIN_IDS.into_iter().find(|id| id.split_once('@').is_some_and(|(_, name)| name == market))
}

// Each marketplace carries the plugin's own name, so the versioned cache path is cache/<name>/<name>/<version>.
pub fn plugin_cache(config: &Path, id: &str, entry: &Value) -> Option<PathBuf> {
    if !is_plugin_id(id) { return None; }
    let (name, _) = id.split_once('@')?;
    let version = entry["version"].as_str().filter(|version| {
        version.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && version.bytes().all(|c| c.is_ascii_alphanumeric() || b".+_-".contains(&c))
            && !version.ends_with('.')
    })?;
    Some(config.join("plugins/cache").join(name).join(name).join(version))
}

pub fn resolve_plugin<'a>(config: &Path, registry: &'a Value) -> Option<(&'static str, &'a Value, PathBuf)> {
    PLUGIN_IDS.into_iter().find_map(|id| {
        registry["plugins"][id].as_array()?.iter().find_map(|entry| {
            let path = plugin_cache(config, id, entry).filter(|path| path.is_dir()).or_else(|| {
                entry["installPath"].as_str().filter(|path| !path.is_empty()).map(|path| config.join(path)).filter(|path| path.is_dir())
            })?;
            Some((id, entry, path))
        })
    })
}

// An MCP server name as `claude mcp list` prints it: `plugin:frugale:accounts` or `plugin:frugal:accounts`.
pub fn is_server(name: &str) -> bool { name.starts_with("plugin:frugale:") || name.starts_with("plugin:frugal:") }

// A tool name in a transcript: `mcp__plugin_frugale_accounts__delegate` or `mcp__plugin_frugal_accounts__delegate`.
pub fn is_accounts_tool(name: &str) -> bool { name.starts_with("mcp__plugin_frugale_accounts__") || name.starts_with("mcp__plugin_frugal_accounts__") }

// The plugin's data and the Deck's data share one root, ~/.frugale. The old places come after the new one: ~/.frugal, and
// ~/.frugal-deck then ~/.frugale-deck (the name the Deck's folder had for a while during the rename).
pub const DATA_DIRS: [&str; 2] = [".frugale/plugin", ".frugal"];
pub const DECK_DIRS: [&str; 3] = [".frugale/deck", ".frugal-deck", ".frugale-deck"];

// `home` joined with a relative path written with '/', one part at a time so every separator is the platform's own.
pub fn under(home: &Path, relative: &str) -> PathBuf { relative.split('/').fold(home.to_path_buf(), |path, part| path.join(part)) }

// The plugin data directory for settings, accounts and jobs, relative to home: the old one only while it exists and the new one does not.
pub fn data_dir_name(home: &Path) -> &'static str {
    let [new, old] = DATA_DIRS;
    if !under(home, new).is_dir() && under(home, old).is_dir() { old } else { new }
}

pub fn data_dir(home: &Path) -> PathBuf { under(home, data_dir_name(home)) }

// The Deck's data folder as the installer sees it: an old one only while it exists and the new one does not, until the Deck's first run moves it.
pub fn deck_dir(home: &Path) -> PathBuf {
    let new = under(home, DECK_DIRS[0]);
    if new.is_dir() { return new; }
    DECK_DIRS[1..].iter().map(|name| under(home, name)).find(|dir| dir.is_dir()).unwrap_or(new)
}

pub const MODE_COMMAND: &str = "/frugale:frugale";
pub const MODE_NAMES: [&str; 4] = ["frugale:frugale", "frugal:frugal", "frugale", "frugal"];

// `frugal` or `frugale` right after a slash command's slash, as one word: "/frugale:frugale", "/frugal", "/frugal:settings".
// Returns the text after the name (`:frugal`, ` code`, ...), or None when the word is something else, such as "/frugality".
pub fn strip_command(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    let rest = rest.strip_prefix("frugale").or_else(|| rest.strip_prefix("frugal"))?;
    rest.chars().next().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_')).then_some(rest)
}

// The env names the plugin reads: FRUGALE_X first, FRUGAL_X while the old plugin may still be installed. Both carry the same value.
pub fn env_names(name: &str) -> [String; 2] { [format!("FRUGALE_{name}"), format!("FRUGAL_{name}")] }

// Sets both spellings through `set`.
pub fn set_env(name: &str, value: &str, mut set: impl FnMut(String, String)) {
    for key in env_names(name) { set(key, value.to_owned()); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_ids_and_servers_accept_both_names() {
        for id in ["frugale@frugale", "frugal@frugal"] { assert!(is_plugin_id(id), "{id}"); }
        for id in ["frugale@other", "frugal", "other@frugale", "frugal@frugal-hq"] { assert!(!is_plugin_id(id), "{id}"); }
        assert!(is_server("plugin:frugale:accounts") && is_server("plugin:frugal:accounts"));
        assert!(!is_server("plugin:other:accounts") && !is_server("frugale"));
    }

    #[test]
    fn accounts_tools_accept_both_prefixes() {
        assert!(is_accounts_tool("mcp__plugin_frugale_accounts__delegate"));
        assert!(is_accounts_tool("mcp__plugin_frugal_accounts__delegate"));
        assert!(!is_accounts_tool("mcp__plugin_other_accounts__delegate"));
        assert!(!is_accounts_tool("mcp__x__delegate"));
    }

    #[test]
    fn slash_commands_accept_both_names() {
        assert_eq!(strip_command("/frugale:frugale code"), Some(":frugale code"));
        assert_eq!(strip_command("/frugal:frugal code"), Some(":frugal code"));
        assert_eq!(strip_command("/frugale"), Some(""));
        assert_eq!(strip_command("/frugal code"), Some(" code"));
        for text in ["/frugality", "/frugale_more", "/frugal_more", "frugal", "/other"] { assert_eq!(strip_command(text), None, "{text}"); }
        assert_eq!(strip_command("/frugal\u{e9}"), Some("\u{e9}"));
    }

    #[test]
    fn env_is_set_under_both_names() {
        let mut set = Vec::new();
        set_env("ROLES", "on", |key, value| set.push((key, value)));
        assert_eq!(set, [("FRUGALE_ROLES".to_owned(), "on".to_owned()), ("FRUGAL_ROLES".to_owned(), "on".to_owned())]);
    }

    #[test]
    fn deck_folder_prefers_the_new_name_when_it_exists() {
        let home = std::env::temp_dir().join(format!("frugale-compat-deck-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let new = home.join(".frugale").join("deck");
        assert_eq!(deck_dir(&home), new);
        std::fs::create_dir_all(home.join(".frugale-deck")).unwrap();
        assert_eq!(deck_dir(&home), home.join(".frugale-deck"));
        std::fs::create_dir(home.join(".frugal-deck")).unwrap();
        assert_eq!(deck_dir(&home), home.join(".frugal-deck"));
        std::fs::create_dir_all(&new).unwrap();
        assert_eq!(deck_dir(&home), new);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn data_folder_prefers_the_new_name_when_it_exists() {
        let home = std::env::temp_dir().join(format!("frugale-compat-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let new = home.join(".frugale").join("plugin");
        assert_eq!(data_dir(&home), new);
        std::fs::create_dir(home.join(".frugal")).unwrap();
        assert_eq!((data_dir(&home), data_dir_name(&home)), (home.join(".frugal"), ".frugal"));
        std::fs::create_dir_all(&new).unwrap();
        assert_eq!((data_dir(&home), data_dir_name(&home)), (new, ".frugale/plugin"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
