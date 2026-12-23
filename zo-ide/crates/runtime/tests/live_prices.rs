//! The price lists as zo asks for them on real sockets, and the file it keeps
//! as every zo and the window read it. A test binary of its own: following a
//! file changes the prices of the whole process.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use model_prices::{today, RequestTokens};
use runtime::price_feed::refresh_from;
use serde_json::{json, Value};

const TTL: u64 = 3_600;

/// The lists' server: every provider but `anthropic` is down, and that one
/// answers what the test last put here.
#[derive(Clone, Default)]
struct Lists {
    answer: Arc<Mutex<(&'static str, String)>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Lists {
    fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let url = format!("http://{}/providers", listener.local_addr().expect("its address"));
        let lists = self.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.expect("a connection");
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
                let (status, body) = if head.starts_with("get /providers/anthropic.json ") {
                    lists.answer.lock().expect("the answer").clone()
                } else {
                    ("503 Service Unavailable", String::new())
                };
                lists.asked.lock().expect("the heads").push(head);
                let length = body.len();
                let answer = format!("HTTP/1.1 {status}\r\nconnection: close\r\netag: \"{length}\"\r\ncontent-length: {length}\r\n\r\n{body}");
                let _ = socket.write_all(answer.as_bytes());
            }
        });
        url
    }

    /// Refresh with `answer` standing, and say what was asked.
    fn refresh(&self, url: &str, path: &Path, now: u64, answer: (&'static str, String)) -> Vec<String> {
        *self.answer.lock().expect("the answer") = answer;
        refresh_from(url, path, now, TTL);
        std::mem::take(&mut *self.asked.lock().expect("the heads"))
    }
}

fn priced_at(input: f64) -> (&'static str, String) {
    let list = json!({"models": {"acme-next": {
        "type": "chat", "release_date": "2026-01-01",
        "cost": {"text": {"input": {"price": input, "cache": {"read": 0.4}}, "output": {"price": 40}}}
    }}});
    ("200 OK", list.to_string())
}

#[test]
fn a_new_model_and_a_moved_price_reach_the_table_without_a_restart() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join(model_prices::LIVE_FILE);
    let lists = Lists::default();
    let url = lists.serve();
    let cost = |day: i64| {
        model_prices::follow(path.clone());
        let tokens = RequestTokens { input: 1_000_000, ..RequestTokens::default() };
        model_prices::request_cost("acme-next", day, tokens).map(model_prices::Cost::total_cost_usd)
    };
    let kept = || serde_json::from_slice::<Value>(&std::fs::read(&path).expect("the file")).expect("the file's JSON");
    assert_eq!(cost(today()), None, "no shipped row names it");

    // Every list is asked once, by nobody in particular.
    let asked = lists.refresh(&url, &path, 10_000, priced_at(8.0));
    assert_eq!(asked.len(), 6);
    for name in ["user-agent:", "authorization:", "cookie:", "x-api-key:", "if-none-match:"] {
        assert!(!asked.iter().any(|head| head.contains(name)), "{name} {asked:?}");
    }
    assert_eq!(cost(today()), Some(8.0));

    // Within the hour only the ones that failed are asked again.
    let asked = lists.refresh(&url, &path, 10_000 + TTL - 1, priced_at(9.0));
    assert_eq!(asked.len(), 5);
    assert_eq!(cost(today()), Some(8.0));

    // After it the list is asked by its etag, and "unchanged" keeps the rows.
    let before = kept();
    let asked = lists.refresh(&url, &path, 20_000, ("304 Not Modified", String::new()));
    let etag = before["lists"]["anthropic"]["etag"].as_str().expect("an etag");
    assert!(asked.iter().any(|head| head.contains(&format!("if-none-match: {etag}"))), "{asked:?}");
    assert_eq!(kept()["rows"], before["rows"]);
    assert_eq!(kept()["lists"]["anthropic"], json!({"etag": etag, "answered_at": 20_000}));

    // A price that moved: today's requests pay it, yesterday's do not.
    lists.refresh(&url, &path, 30_000, priced_at(6.5));
    assert_eq!((cost(today() - 1), cost(today())), (Some(8.0), Some(6.5)));

    // An answer that is not a price list is a failure: nothing is lost.
    let before = kept();
    lists.refresh(&url, &path, 40_000, ("200 OK", "<html>down for a moment</html>".to_string()));
    assert_eq!(kept(), before);
    assert_eq!(cost(today()), Some(6.5));
}
