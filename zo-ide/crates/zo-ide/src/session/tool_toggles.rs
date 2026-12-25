use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;
use tools::GlobalToolRegistry;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ToolToggleConfig {
    disabled_tools: Vec<String>,
    disabled_mcp_tools: Vec<DisabledMcpTool>,
    /// The keys zo does not know.
    #[serde(flatten)]
    unknown: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct DisabledMcpTool {
    #[serde(alias = "server")]
    server_id: String,
    #[serde(alias = "tool")]
    tool_name: String,
}

pub(crate) fn load_disabled_tool_names(
    cwd: &Path,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let path = tool_toggles_path(cwd);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    };

    let config = parse(&path, &raw)?;
    say_once(unknown_key_warnings(&path, &config));
    let mut disabled = config.disabled_tools.into_iter().collect::<BTreeSet<_>>();
    for tool in config.disabled_mcp_tools {
        disabled.insert(runtime::mcp_tool_name(&tool.server_id, &tool.tool_name));
    }
    Ok(disabled)
}

fn parse(path: &Path, raw: &str) -> Result<ToolToggleConfig, String> {
    serde_json::from_str(raw).map_err(|error| format!("{}: {error}", path.display()))
}

fn unknown_key_warnings(path: &Path, config: &ToolToggleConfig) -> Vec<String> {
    config
        .unknown
        .keys()
        .map(|key| format!("'{key}' in {} is no key zo knows, so it turns nothing off", path.display()))
        .collect()
}

/// Say which turned-off names no tool answers to. An MCP tool is not judged:
/// its server registers it after start.
pub(crate) fn warn_of_unknown_names(cwd: &Path, tool_registry: &GlobalToolRegistry) {
    say_once(unknown_name_warnings(&tool_toggles_path(cwd), tool_registry));
}

fn unknown_name_warnings(path: &Path, tool_registry: &GlobalToolRegistry) -> Vec<String> {
    let disabled = tool_registry.disabled_tool_names();
    if disabled.is_empty() {
        return Vec::new();
    }
    let known: BTreeSet<String> = tool_registry
        .known_tool_names()
        .iter()
        .map(|name| tools::canonical_tool_name(name))
        .collect();
    disabled
        .iter()
        .filter(|name| !name.starts_with(runtime::tool_guard::MCP_TOOL_PREFIX) && !known.contains(*name))
        .map(|name| format!("'{name}' in {} names no zo tool, so it turns nothing off", path.display()))
        .collect()
}

/// Queue each line as a start-up warning, once in this process: every rebuilt
/// runtime reads the file again.
fn say_once(lines: Vec<String>) {
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    for line in lines {
        if SAID.lock().unwrap_or_else(PoisonError::into_inner).insert(line.clone()) {
            crate::runtime_support::push_startup_warning(line);
        }
    }
}

/// 워크스페이스 설정 디렉터리와 파일 이름 — 경로 조각은 여기 한 번만 적는다.
const ZO_DIR: &str = ".zo";
const TOOL_TOGGLES_FILE: &str = "tool-toggles.json";

fn tool_toggles_path(cwd: &Path) -> std::path::PathBuf {
    cwd.join(ZO_DIR).join(TOOL_TOGGLES_FILE)
}

#[cfg(test)]
mod tests {
    use super::{load_disabled_tool_names, parse, tool_toggles_path, unknown_key_warnings, unknown_name_warnings};
    
    use std::fs;
    
    


    #[test]
    fn loads_name_and_mcp_tuple_toggles() {
        let cwd = crate::support::temp_dir("load");
        fs::create_dir_all(cwd.join(".zo")).expect("config dir");
        fs::write(
            cwd.join(".zo").join("tool-toggles.json"),
            r#"{
              "disabled_tools": ["WebSearch"],
              "disabled_mcp_tools": [{ "server_id": "alpha", "tool_name": "echo" }]
            }"#,
        )
        .expect("write toggles");

        let disabled = load_disabled_tool_names(&cwd).expect("load toggles");
        assert!(disabled.contains("WebSearch"));
        assert!(disabled.contains("mcp__alpha__echo"));

        fs::remove_dir_all(cwd).expect("cleanup");
    }

    /// A fault in the file is told with the file's name: text that does not
    /// parse, a key zo does not know, a name no tool answers to.
    #[test]
    fn a_fault_in_the_file_is_told_with_its_name() {
        let path = tool_toggles_path(std::path::Path::new("work"));
        let shown = path.display().to_string();

        let error = parse(&path, "{").expect_err("broken text");
        assert!(error.starts_with(&shown), "{error}");

        let config = parse(&path, r#"{"disabled_tool": ["WebSearch"], "disabled_tools": []}"#).expect("parses");
        assert_eq!(
            unknown_key_warnings(&path, &config),
            [format!("'disabled_tool' in {shown} is no key zo knows, so it turns nothing off")]
        );

        let registry = tools::GlobalToolRegistry::builtin().with_disabled_tools(
            ["web_search", "Bash", "WebSerch", "mcp__alpha__echo"].map(str::to_string).into(),
        );
        assert_eq!(
            unknown_name_warnings(&path, &registry),
            [format!("'WebSerch' in {shown} names no zo tool, so it turns nothing off")]
        );
    }
}
