//! What a text cites: a shared parser without IO.

/// Targets text cites: `[[wikilink]]` bodies first, then path-shaped tokens.
/// Deduped, in first-seen order.
#[must_use]
pub fn cited_targets(evidence: &str) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    let mut push = |value: &str| {
        let value = value.trim().trim_matches('/');
        if !value.is_empty() && !targets.iter().any(|existing| existing == value) {
            targets.push(value.to_string());
        }
    };
    // Wikilinks first, and the text they occupied is dropped from what the
    // path scan then reads — otherwise `[[wiki/a|label]]` is cited twice, once
    // as its target and once as the path-shaped word `wiki/a|label`.
    let mut rest = evidence;
    let mut prose = String::with_capacity(evidence.len());
    while let Some(open) = rest.find("[[") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("]]") else {
            break;
        };
        // An alias (`[[slug|label]]`) points at the slug, never at the label.
        push(after[..close].split('|').next().unwrap_or_default());
        prose.push_str(&rest[..open]);
        prose.push(' ');
        rest = &after[close + 2..];
    }
    prose.push_str(rest);
    for word in prose.split_whitespace() {
        let word = word.trim_matches(|ch: char| {
            !ch.is_alphanumeric() && !matches!(ch, '/' | '.' | '_' | '-')
        });
        // A URL is a citation of the internet, not of a local path or vault page.
        if word.contains('/') && !word.contains("://") {
            push(word);
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::cited_targets;

    #[test]
    fn cited_targets_parses_wikilinks_and_paths_without_urls() {
        let targets = cited_targets(
            "follows [[wiki/zo-teammate-panes|the pane note]] and touches \
             crates/runtime/src/memory/recall.rs — see https://example.com/x/y",
        );
        assert_eq!(
            targets,
            vec![
                "wiki/zo-teammate-panes".to_string(),
                "crates/runtime/src/memory/recall.rs".to_string(),
            ],
            "an alias points at the slug, and a URL is not a vault citation"
        );
    }
}
