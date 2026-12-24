//! `zerocode-find`'s words on their own: what the window reads off the argv
//! the shim sends, which words it looks for, and what the command prints.

use super::*;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_string()).collect()
}

/// The agent's words are the request; the folder the shim adds at the end is
/// read off the end, so the same flag inside the words stays a word. No word
/// is the usage.
#[test]
fn the_request_is_the_agents_words_and_the_shim_adds_the_folder() {
    assert_eq!(
        ask_from_argv(&argv(&["fix", "the parser crash", CWD_FLAG, "/w/project"])),
        Ok(FindAsk {
            request: "fix the parser crash".to_string(),
            cwd: Some("/w/project".to_string()),
        })
    );
    assert_eq!(
        ask_from_argv(&argv(&["why", CWD_FLAG, "is", "set", CWD_FLAG, "/w"])),
        Ok(FindAsk {
            request: format!("why {CWD_FLAG} is set"),
            cwd: Some("/w".to_string()),
        })
    );
    assert_eq!(ask_from_argv(&argv(&[CWD_FLAG, "/w"])), Err(USAGE));
    assert_eq!(ask_from_argv(&argv(&["  "])), Err(USAGE));
}

/// A search looks for the task's own words — none of a worker's briefing or
/// of the frame around a pasted block — with the names that look like code
/// first.
#[test]
fn a_search_looks_for_the_tasks_own_words_and_names_that_look_like_code_first() {
    let briefing = crate::orchestration::worker_briefing("t-1", "the parser crash", "");
    let prompt = format!(
        "{briefing}Please fix the crash when an empty line reaches lexer_state in ParserTable"
    );
    let terms = search_terms(&prompt);
    assert_eq!(
        terms,
        [
            "lexer_state",
            "parsertable",
            "crash",
            "empty",
            "line",
            "reaches"
        ],
        "{terms:?}"
    );
    // Pasted as a block, the frame around it is no word of the task's.
    let pasted = format!("<pasted_content id=\"8a76\">\n{prompt}\n</pasted_content id=\"8a76\">");
    assert_eq!(search_terms(&pasted), terms);
    // A person's own words, with no briefing, are all the task there is.
    assert_eq!(
        search_terms("fix the crash in lexer_state"),
        ["lexer_state", "crash"]
    );
    // A Korean verb goes with its ending on.
    assert_eq!(search_terms("파서오류 수정해줘"), ["파서오류"]);
}

/// One line per file, its first comment line beside it where it has one,
/// and the note that says the list is a suggestion; a line of its own when
/// nothing was found. A file written as one line is not printed whole.
#[test]
fn the_listing_names_each_file_with_its_first_line_and_says_what_it_is() {
    let project = tempfile::tempdir().expect("a project");
    let write = |name: &str, text: &str| {
        std::fs::write(project.path().join(name), text).expect("a file");
    };
    write(
        "parser.rs",
        "#![allow(dead_code)]\n\n//! The parser, which turns a line into tokens.\nfn parse() {}\n",
    );
    write("lexer.rs", "fn lex() {}\n// past the first code line\n");
    write("packed.js", &format!("/*{}", "x".repeat(5_000)));
    assert_eq!(
        listing(project.path(), &argv(&["parser.rs", "lexer.rs"])),
        format!(
            "parser.rs  //! The parser, which turns a line into tokens.\nlexer.rs\n{LISTING_NOTE}\n"
        )
    );
    assert_eq!(
        listing(project.path(), &argv(&["packed.js"])),
        format!(
            "packed.js  /*{}\n{LISTING_NOTE}\n",
            "x".repeat(ABOUT_CHARS - 2)
        )
    );
    assert_eq!(listing(project.path(), &[]), format!("{NOTHING_FOUND}\n"));
}

/// The command is the window's bridge door on its own road, carrying the
/// folder.
#[test]
fn the_shim_is_a_bridge_door_on_its_own_road() {
    let script = shim_script("TEST_PORT", "TEST_TOKEN");
    for part in [ROUTE, SHIM, CWD_FLAG, "TEST_PORT", "TEST_TOKEN"] {
        assert!(script.contains(part), "{part}");
    }
}
