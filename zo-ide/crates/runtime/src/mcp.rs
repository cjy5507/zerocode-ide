const CLAUDEAI_SERVER_PREFIX: &str = "claude.ai ";

#[must_use]
pub fn normalize_name_for_mcp(name: &str) -> String {
    let mut normalized = name
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' => ch,
            _ => '_',
        })
        .collect::<String>();

    if name.starts_with(CLAUDEAI_SERVER_PREFIX) {
        normalized = collapse_underscores(&normalized)
            .trim_matches('_')
            .to_string();
    }

    normalized
}

#[must_use]
pub fn mcp_tool_prefix(server_name: &str) -> String {
    format!("mcp__{}__", normalize_name_for_mcp(server_name))
}

#[must_use]
pub fn mcp_tool_name(server_name: &str, tool_name: &str) -> String {
    format!(
        "{}{}",
        mcp_tool_prefix(server_name),
        normalize_name_for_mcp(tool_name)
    )
}

/// What tells one local server's launch from another's, for a tool listing
/// remembered between sessions ([`crate::mcp_tool_listings`]): the server's
/// name and how it is started — command, arguments, environment, and for a
/// server a project defines the `folder` it is started in, since
/// `node ./mcp/server.js` is another program in another folder. A changed
/// argument, environment value or folder reads as another server, whose
/// tools are asked afresh. A wrong match would cost one stale listing, which
/// the first call corrects before it is sent.
#[must_use]
pub(crate) fn stdio_launch_hash(
    server_name: &str,
    command: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
    folder: Option<&std::path::Path>,
) -> String {
    let folder = folder.map(|folder| format!("|in {}", folder.display())).unwrap_or_default();
    stable_hex_hash(&format!(
        "listing|{server_name}|{command}|{}|{}{folder}",
        render_command_signature(args.iter().map(String::as_str)),
        render_env_signature(env)
    ))
}

fn render_command_signature<'a>(command: impl IntoIterator<Item = &'a str>) -> String {
    let mut rendered = String::from("[");
    let mut first = true;
    for part in command {
        if !first {
            rendered.push('|');
        }
        first = false;
        for ch in part.chars() {
            if matches!(ch, '\\' | '|') {
                rendered.push('\\');
            }
            rendered.push(ch);
        }
    }
    rendered.push(']');
    rendered
}

fn render_env_signature(map: &std::collections::BTreeMap<String, String>) -> String {
    let mut rendered = String::new();
    for (index, (key, value)) in map.iter().enumerate() {
        if index > 0 {
            rendered.push(';');
        }
        rendered.push_str(key);
        rendered.push('=');
        rendered.push_str(value);
    }
    rendered
}

fn stable_hex_hash(value: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn collapse_underscores(value: &str) -> String {
    let mut collapsed = String::with_capacity(value.len());
    let mut last_was_underscore = false;
    for ch in value.chars() {
        if ch == '_' {
            if !last_was_underscore {
                collapsed.push(ch);
            }
            last_was_underscore = true;
        } else {
            collapsed.push(ch);
            last_was_underscore = false;
        }
    }
    collapsed
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{mcp_tool_name, normalize_name_for_mcp, render_command_signature};

    /// A server a project defines may be another program in another folder,
    /// so the folder it starts in is part of what tells its launch apart.
    #[test]
    fn a_launch_hash_takes_the_folder_a_projects_server_starts_in() {
        use std::path::Path;

        let (args, env) = (vec!["./mcp/server.js".to_string()], BTreeMap::new());
        let hash = |folder: Option<&Path>| super::stdio_launch_hash("local", "node", &args, &env, folder);
        assert_ne!(hash(Some(Path::new("/work/a"))), hash(Some(Path::new("/work/b"))), "another folder is another server");
        assert_ne!(hash(None), hash(Some(Path::new("/work/a"))), "and so is no folder");
        assert_eq!(hash(Some(Path::new("/work/a"))), hash(Some(Path::new("/work/a"))));
    }

    #[test]
    fn normalizes_server_names_for_mcp_tooling() {
        assert_eq!(normalize_name_for_mcp("github.com"), "github_com");
        assert_eq!(normalize_name_for_mcp("tool name!"), "tool_name_");
        assert_eq!(
            normalize_name_for_mcp("claude.ai Example   Server!!"),
            "claude_ai_Example_Server"
        );
        assert_eq!(
            mcp_tool_name("claude.ai Example Server", "weather tool"),
            "mcp__claude_ai_Example_Server__weather_tool"
        );
    }

    #[test]
    fn command_signature_escapes_separator_characters_without_temp_join_buffers() {
        assert_eq!(
            render_command_signature(["uvx", "a|b\\c"].iter().copied()),
            "[uvx|a\\|b\\\\c]"
        );
    }
}
