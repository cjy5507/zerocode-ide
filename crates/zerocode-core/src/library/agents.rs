//! The agents the store serves: how each sees the store's skills, where each
//! keeps its MCP list, and where each installs a skill by itself.
//!
//! Which agent reads the shared folder was read off each installed build
//! (2026-11-06), not assumed: Codex lists `.agents/skills` among its skill
//! homes, Gemini CLI has `getUserAgentSkillsDir`, Qwen Code's
//! `SKILL_PROVIDER_CONFIG_DIRS` is `[".qwen", ".agents"]`, Grok says it "also
//! scans `.agents/skills/`", and OpenCode walks `.agents` beside `.claude`.
//! Cursor's agent was not installed on the machine read; its own skills page
//! (cursor.com/docs/context/skills, read 2026-11-07) lists `~/.agents/skills/`
//! beside `~/.cursor/skills/` among the user folders it loads (the review of
//! the skills store, P3-2).
//! zo reads only its own roots (`skill_search_roots`), Claude Code reads its
//! config home's `skills` and nothing like a shared folder (its skills page),
//! and Kiro and Antigravity name no such folder. agy 1.5.25 does read
//! `~/.agents/skills` (measured against a fake API, 2026-12-08), but its docs
//! do not say so, so its own folder — `~/.gemini/config/skills`, the one its
//! docs name, and not `~/.gemini/antigravity/skills`, which it never reads —
//! keeps a copy; it lists a skill both hold once.
//!
//! Which of those follows a link standing in its own folder was read the
//! same way (2026-11-13), so a skill this build ships can stand there as a
//! link to the store's one copy ([`LibraryAgent::follows_links`]):
//!
//! - zo: yes. Its global roots take any entry whose `SKILL.md` is a file
//!   through the link (`push_candidates_in_root`, `skill_md.is_file()`, in
//!   `zo-ide/crates/runtime/src/skill_sources.rs`), and only provider roots
//!   are held to their own tree; its prompt's root list says a skill from
//!   another tool is "placed (or symlinked) under a Zo root".
//! - Claude Code: yes. The installed 2.1.323 lists a skills folder's entries
//!   with `isDirectory() || isSymbolicLink()`, and a window pane of it loads
//!   `humanize-korean`, which stands in its skills folder only as a link.
//! - Kiro and Antigravity: not known. Kiro's build names only the pattern
//!   `skill://.kiro/skills/*/SKILL.md`, which says nothing of links, and
//!   Antigravity's was not read; each keeps a copy, written again whenever
//!   the store's changes.

use super::mcp::Format;

/// How an agent comes to see the store's skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Skills {
    /// It reads `~/.agents/skills` by itself.
    Native,
    /// Claude Code in the window: the `skills` folder of the home the window
    /// launches it with (its own, `CLAUDE_CONFIG_DIR`) is the store.
    WindowHome,
    /// zo: it reads the store while the window's terminals say so
    /// ([`super::ZO_COMMON_SKILLS_ENV`]).
    WindowEnv,
    /// It reads only its own folder, and nothing tells it of another.
    OwnOnly,
}

impl Skills {
    /// Whether the agent reads the store wherever it runs — what lets a skill
    /// leave its own folder for the store, and a shipped skill be written to
    /// the store for it. Claude Code reads the store only through the
    /// window's home and zo only in the window's terminals, so their own
    /// folders keep the skill: a copy, or, for a shipped skill, a link to the
    /// store's ([`LibraryAgent::links_into_store`]).
    #[must_use]
    pub fn reads_the_store_everywhere(self) -> bool {
        matches!(self, Self::Native)
    }
}

impl LibraryAgent {
    /// Whether a skill this build ships stands in the agent's own folders as
    /// a link to the store's copy rather than as a copy: the agent follows a
    /// link and does not read the store by itself. Never on Windows, where a
    /// link needs a right a person's account seldom has — a copy there, kept
    /// the store's text by every install.
    #[must_use]
    pub fn links_into_store(&self) -> bool {
        cfg!(unix) && self.follows_links && !self.skills.reads_the_store_everywhere()
    }
}

/// Where an agent keeps its user list of MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpPlace {
    /// A file under the person's home.
    Home(&'static str),
    /// `.claude.json` in the home the window launches Claude Code with.
    ClaudeWindow,
    /// `opencode.json` under the XDG config home (`~/.config` when unset).
    OpenCode,
}

/// One agent the store serves.
#[derive(Debug, Clone, Copy)]
pub struct LibraryAgent {
    /// The window's agent id where the agent catalog has one (`qwen-code`,
    /// `antigravity`), else the library's own (`gemini`).
    pub id: &'static str,
    pub label: &'static str,
    /// Whether the window's agent catalog knows it; one it does not is found
    /// by its command on the shell's PATH.
    pub in_catalog: bool,
    /// The command its MCP list is written through, and found by.
    pub binary: &'static str,
    pub skills: Skills,
    /// Folders under the home it installs skills into by itself — watched, so
    /// a skill it installs reaches the store. One written under `.config/` is
    /// under the XDG config home, where the agent reads it.
    pub own_skills: &'static [&'static str],
    /// Whether it reads a skill that stands in its own folder as a link to a
    /// folder elsewhere — set only where the agent's own code or build was
    /// read to say so (above). Asked of an agent that does not read the store
    /// by itself: such an agent's copy of a shipped skill becomes a link to
    /// the store's.
    pub follows_links: bool,
    pub mcp: McpPlace,
    pub format: Format,
    /// The subagents it is given where it reads them machine-wide
    /// ([`super::team`], t-148144); `None`: none.
    pub team: Option<super::team::Team>,
}

/// Every agent the store serves, in the order a person reads them and the
/// order a new server's origin is credited in.
pub const AGENTS: [LibraryAgent; 10] = [
    LibraryAgent {
        id: "claude",
        label: "Claude Code",
        in_catalog: true,
        binary: "claude",
        skills: Skills::WindowHome,
        own_skills: &[],
        follows_links: true,
        mcp: McpPlace::ClaudeWindow,
        format: Format::Claude,
        team: None,
    },
    LibraryAgent {
        id: "codex",
        label: "Codex",
        in_catalog: true,
        binary: "codex",
        skills: Skills::Native,
        own_skills: &[".codex/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".codex/config.toml"),
        format: Format::Codex,
        team: None,
    },
    LibraryAgent {
        id: "zo",
        label: "zo",
        in_catalog: true,
        binary: "zo",
        skills: Skills::WindowEnv,
        own_skills: &[".zo/skills"],
        follows_links: true,
        mcp: McpPlace::Home(".zo/settings.json"),
        format: Format::Zo,
        team: None,
    },
    LibraryAgent {
        id: "gemini",
        label: "Gemini CLI",
        in_catalog: false,
        binary: "gemini",
        skills: Skills::Native,
        own_skills: &[".gemini/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".gemini/settings.json"),
        format: Format::Gemini,
        team: None,
    },
    LibraryAgent {
        id: "qwen-code",
        label: "Qwen Code",
        in_catalog: true,
        binary: "qwen",
        skills: Skills::Native,
        own_skills: &[".qwen/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".qwen/settings.json"),
        format: Format::Qwen,
        team: None,
    },
    LibraryAgent {
        id: "grok",
        label: "Grok",
        in_catalog: true,
        binary: "grok",
        skills: Skills::Native,
        own_skills: &[".grok/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".grok/config.toml"),
        format: Format::Grok,
        team: None,
    },
    LibraryAgent {
        id: "antigravity",
        label: "Antigravity",
        in_catalog: true,
        binary: "agy",
        skills: Skills::OwnOnly,
        own_skills: &[".gemini/config/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".gemini/config/mcp_config.json"),
        format: Format::Antigravity,
        team: Some(super::team::ANTIGRAVITY),
    },
    LibraryAgent {
        id: "opencode",
        label: "OpenCode",
        in_catalog: true,
        binary: "opencode",
        skills: Skills::Native,
        own_skills: &[".config/opencode/skills"],
        follows_links: false,
        mcp: McpPlace::OpenCode,
        format: Format::OpenCode,
        team: None,
    },
    LibraryAgent {
        id: "kiro",
        label: "Kiro",
        in_catalog: true,
        binary: "kiro-cli",
        skills: Skills::OwnOnly,
        own_skills: &[".kiro/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".kiro/settings/mcp.json"),
        format: Format::Kiro,
        team: None,
    },
    LibraryAgent {
        id: "cursor",
        label: "Cursor",
        in_catalog: true,
        binary: "cursor-agent",
        skills: Skills::Native,
        own_skills: &[".cursor/skills"],
        follows_links: false,
        mcp: McpPlace::Home(".cursor/mcp.json"),
        format: Format::Cursor,
        team: None,
    },
];

/// The id the person's own Claude Code — the one in their terminal, outside
/// the window — is read under. Read only to the store's keeper: it never
/// writes the person's Claude home (`accounts`), so a skill or a server found
/// there is copied into the store and the home stays as it was. The one write
/// there is the person's own press of a shipped skill's install, which puts
/// a link to the store's copy (`skill_install`).
pub const MAC_CLAUDE: &str = "claude-mac";
/// Its skills folder, under the home.
pub const MAC_CLAUDE_SKILLS: &str = ".claude/skills";
/// Its user list, under the home.
pub const MAC_CLAUDE_MCP: &str = ".claude.json";

/// The agent by id.
#[must_use]
pub fn agent(id: &str) -> Option<&'static LibraryAgent> {
    AGENTS.iter().find(|agent| agent.id == id)
}

/// Where an origin is said to have come from, for a person: an agent's
/// label, the person's own Claude, or the window.
#[must_use]
pub fn origin_label(id: &str) -> &'static str {
    match id {
        MAC_CLAUDE => "Claude Code (Mac)",
        "person" => "person",
        "bundle" => "ZeroCode",
        other => agent(other).map_or("agent", |agent| agent.label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_is_one_id_and_one_list() {
        let mut ids: Vec<&str> = AGENTS.iter().map(|agent| agent.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), AGENTS.len());
        assert!(agent("claude").is_some() && agent(MAC_CLAUDE).is_none());
        assert_eq!(origin_label("qwen-code"), "Qwen Code");
        assert_eq!(origin_label(MAC_CLAUDE), "Claude Code (Mac)");
    }

    /// The catalog ids are the window's own, so the library's rows and the
    /// agent picker name one agent the same way.
    #[test]
    fn a_catalog_agent_carries_the_catalogs_id() {
        for library in AGENTS.iter().filter(|agent| agent.in_catalog) {
            assert!(
                crate::agent::agent_spec(library.id).is_some(),
                "{} is not a catalog id",
                library.id
            );
        }
    }

    /// A link stands only where the agent was read to follow one: zo and
    /// Claude Code. An agent that reads the store by itself needs none, and
    /// one not read keeps a copy.
    #[test]
    fn only_an_agent_read_to_follow_links_gets_one_into_the_store() {
        let linked: Vec<&str> = AGENTS
            .iter()
            .filter(|agent| agent.links_into_store())
            .map(|agent| agent.id)
            .collect();
        if cfg!(unix) {
            assert_eq!(linked, vec!["claude", "zo"]);
        } else {
            assert!(linked.is_empty(), "{linked:?}");
        }
        for agent in AGENTS.iter().filter(|agent| agent.follows_links) {
            assert!(
                !agent.skills.reads_the_store_everywhere(),
                "{} reads the store by itself and needs no link",
                agent.id
            );
        }
        for unread in ["kiro", "antigravity"] {
            assert!(!agent(unread).unwrap().follows_links, "{unread}");
        }
    }

    #[test]
    fn only_an_agent_that_reads_the_store_everywhere_lets_a_skill_leave_its_folder() {
        assert!(Skills::Native.reads_the_store_everywhere());
        assert!(!Skills::WindowHome.reads_the_store_everywhere());
        assert!(!Skills::WindowEnv.reads_the_store_everywhere());
        assert!(!Skills::OwnOnly.reads_the_store_everywhere());
    }
}
