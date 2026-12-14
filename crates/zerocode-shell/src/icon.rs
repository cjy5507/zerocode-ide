//! An agent's real mark, fetched once and kept.
//!
//! Orca draws these from its own bundle: inline SVGs for the nine it
//! hand-drew and bundled PNGs for the rest (`AgentIcon`,
//! agent-catalog-1Y3pTpm8.js:452-490). We cannot ship those files — they are a
//! third party's assets — and re-drawing a vendor's mark as path data in our
//! source would put the trademark in the product just the same. So the mark
//! comes from the vendor at RUNTIME, which is the same thing a browser does
//! with a favicon and the only version guaranteed to be the vendor's current
//! one.
//!
//! Carried marks are the exception, by the person's choice (Claude and Codex
//! on 2026-11-05; Antigravity and ZO on 2026-12-14): Claude, Codex, and
//! Antigravity travel with the window under `ui/marks/` (LobeHub's MIT
//! drawings, licence beside them), along with ZeroCode's own `zo.svg`. Their
//! sites' favicons are not the agents' own crisp marks — claude.ai answers
//! with the old tile, every OpenAI host with the company knot rather than
//! Codex's cloud, Antigravity's remote favicon blurs at 14-16px, and ZO has
//! no external site — so the page draws those four itself
//! (`CARRIED_AGENT_MARKS`) and never asks this module for them.
//!
//! The window used to fetch it directly and that is why every agent wore a
//! letter tile: `https://www.google.com/s2/favicons?domain=…` answers **301 to
//! `t0.gstatic.com`**, and a CSP source with a path does not carry across a
//! redirect — the entry point was allowed and the destination was not. The
//! browser test suite has no CSP at all, which is exactly why the screenshots
//! showed real marks while the app showed letters. A gate now pins the shape
//! that cannot have this bug: the webview asks the backend, and the CSP admits
//! no remote image host at all.
//!
//! Fetching here buys three things beyond the fix: the marks survive going
//! offline, the CSP gets *tighter* rather than wider, and one cache serves
//! every surface that draws an agent.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use base64::Engine as _;

/// How long the fetch may take. A mark is decoration on a list that has
/// already painted its letters, so it must never be the reason a panel waits.
const FETCH_TIMEOUT_SECS: &str = "5";

/// The size asked for. 64 covers the 28px chip at 2x, which is the largest
/// this window draws an agent at.
const ICON_PIXELS: u32 = 64;
const MAX_ICON_BYTES: usize = 256 * 1024;
const MAX_MEMORY_ENTRIES: usize = 64;
pub(crate) const CACHE_DIR_NAME: &str = "agent-icons";
/// Kept as `.png` so existing `<domain>.png` cache files remain valid.
/// The actual format is always detected from leading magic bytes on read.
const ICON_FILE_EXTENSION: &str = "png";

/// A domain we will put in a URL and in a filename.
///
/// Both uses are why this is strict rather than merely trimmed: the value
/// arrives from the agent catalogue today, and a catalogue is the kind of thing
/// that later reads from a config file. `..` in a filename walks out of the
/// cache directory, and a space or a quote in a URL is an argument boundary.
/// Letters, digits, dot and dash — every real domain, and nothing else.
fn tidy_domain(domain: &str) -> Option<String> {
    let lowered = domain.trim().to_ascii_lowercase();
    if lowered.is_empty() || lowered.len() > 253 {
        return None;
    }
    let shaped = lowered
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-');
    // A leading dot or dash is not a domain, and `..` cannot appear even
    // though the character class above would admit each dot on its own.
    let sane = shaped
        && !lowered.starts_with('.')
        && !lowered.starts_with('-')
        && !lowered.contains("..")
        && lowered.contains('.');
    sane.then_some(lowered)
}

fn cache_dir(cache_root: &Path) -> PathBuf {
    cache_root.join(CACHE_DIR_NAME)
}

fn cache_file(cache_root: &Path, domain: &str) -> PathBuf {
    cache_dir(cache_root).join(format!("{domain}.{ICON_FILE_EXTENSION}"))
}

/// The bytes as a `data:` URL, which is what the CSP already admits for the
/// image viewer. Encodes directly into one pre-sized buffer to avoid a second
/// heap allocation for large icons.
fn as_data_uri(bytes: &[u8], mime: &str) -> String {
    let encoded_len = bytes.len().div_ceil(3).saturating_mul(4);
    let mut uri = String::with_capacity(5 + mime.len() + 8 + encoded_len);
    uri.push_str("data:");
    uri.push_str(mime);
    uri.push_str(";base64,");
    base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut uri);
    uri
}

/// An ICO directory header: reserved 0, then type 1 (type 2 is a cursor).
const ICO_HEADER: [u8; 4] = [0x00, 0x00, 0x01, 0x00];

/// Detect the image MIME type from leading magic bytes.
///
/// The service answers 200 with an HTML error page when it is unhappy, and a
/// cache full of error pages is a cache that never heals — every later read
/// would find a file and hand the webview a broken image instead of the letter
/// tile that at least says which agent it is.
fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    crate::jira_attachments::sniff_image(bytes)
        .or_else(|| bytes.starts_with(&ICO_HEADER).then_some("image/x-icon"))
}

/// Ask the vendor's favicon for a mark, following redirects.
///
/// `curl` rather than an HTTP crate, deliberately: this process already shells
/// out to `lsof` and to `gh` for the same reason — the platform's own tool is
/// present on all three targets, and one decorative image is not worth linking
/// a second TLS stack into a window that otherwise talks to nothing remote.
/// `-f` so a 404 is a failure rather than an error page written to the cache.
fn fetch(domain: &str) -> Option<Vec<u8>> {
    let url = format!("https://www.google.com/s2/favicons?domain={domain}&sz={ICON_PIXELS}");
    let output = crate::proc::quiet_command("curl")
        .args(["-sfL", "--max-time", FETCH_TIMEOUT_SECS, "--max-filesize"])
        .arg(MAX_ICON_BYTES.to_string())
        .args(["-o", "-", url.as_str()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(output.stdout)
}

fn cached_icon(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size > MAX_ICON_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    // The file can also grow between stat and read.
    file.take(MAX_ICON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let mime = image_mime(&bytes)?;
    Some((bytes, mime))
}

fn agent_icon_with_fetch(
    cache_root: &Path,
    domain: &str,
    fetch_icon: impl FnOnce(&str) -> Option<Vec<u8>>,
) -> Option<String> {
    let domain = tidy_domain(domain)?;
    let file = cache_file(cache_root, &domain);
    if let Some((held, mime)) = cached_icon(&file) {
        return Some(as_data_uri(&held, mime));
    }
    let fetched = fetch_icon(&domain)?;
    if fetched.len() > MAX_ICON_BYTES {
        return None;
    }
    let mime = image_mime(&fetched)?;
    // Written after the answer is known good, and a write that fails does not
    // fail the call: the mark is already in hand, and the next window will try
    // the network again.
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&file, &fetched);
    Some(as_data_uri(&fetched, mime))
}

/// One agent's mark as a `data:` URL, from the cache or from the vendor.
///
/// `None` means the window keeps its letter tile — which is a real answer, not
/// a failure to report: a machine that is offline and has never seen this
/// agent has no mark to show, and a letter naming the agent beats a broken
/// image icon.
pub fn agent_icon(cache_root: &Path, domain: &str) -> Option<String> {
    agent_icon_with_fetch(cache_root, domain, fetch)
}

#[derive(Default)]
struct IconCacheInner {
    entries: HashMap<String, Arc<OnceLock<Option<String>>>>,
    ready: VecDeque<String>,
}

#[derive(Default)]
pub(crate) struct IconCache {
    inner: Mutex<IconCacheInner>,
}

impl IconCache {
    pub(crate) fn get(&self, domain: &str) -> Option<String> {
        let domain = tidy_domain(domain)?;
        let slot = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .get(&domain)?
            .clone();
        slot.get()?.clone()
    }

    pub(crate) fn get_or_load(
        &self,
        domain: &str,
        load: impl FnOnce(&str) -> Option<String>,
    ) -> Option<String> {
        let domain = tidy_domain(domain)?;
        let slot = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = inner.entries.get(&domain) {
                Arc::clone(existing)
            } else {
                let fresh = Arc::new(OnceLock::new());
                inner.entries.insert(domain.clone(), Arc::clone(&fresh));
                fresh
            }
        };
        // Wait only for this domain, never with the table locked. Evict only
        // finished loads; another window asking mid-fetch must join this one.
        slot.get_or_init(|| {
            let uri = load(&domain);
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if uri.is_some() {
                if inner.ready.len() == MAX_MEMORY_ENTRIES
                    && let Some(oldest) = inner.ready.pop_front()
                {
                    inner.entries.remove(&oldest);
                }
                inner.ready.push_back(domain);
            } else {
                inner.entries.remove(&domain);
            }
            uri
        })
        .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_that_could_leave_the_cache_directory_is_refused() {
        // Both uses are covered by one test because both are why the check
        // exists: a filename that walks up, and a URL argument that ends.
        for hostile in [
            "../../etc/passwd",
            "claude.ai/../../secret",
            "claude.ai&x=1",
            "claude ai.com",
            "claude.ai\"",
            "..",
            ".claude.ai",
            "-claude.ai",
            "claude..ai",
            "localhost",
            "",
            "   ",
        ] {
            assert_eq!(
                tidy_domain(hostile),
                None,
                "`{hostile}` was accepted as a domain"
            );
        }
    }

    #[test]
    fn a_real_domain_survives_and_is_lowercased() {
        assert_eq!(tidy_domain("Claude.AI"), Some("claude.ai".into()));
        assert_eq!(
            tidy_domain("my-agent.example.co.uk"),
            Some("my-agent.example.co.uk".into())
        );
    }

    #[test]
    fn only_supported_image_formats_are_trusted_or_cached() {
        // The service answers 200 with HTML when it is unhappy; caching that
        // would hand the window a broken image forever.
        assert_eq!(
            image_mime(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00]),
            Some("image/png")
        );
        assert_eq!(image_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(image_mime(b"GIF87a\x01\x00"), Some("image/gif"));
        assert_eq!(image_mime(b"GIF89a\x01\x00"), Some("image/gif"));
        assert_eq!(
            image_mime(b"RIFF\x10\x00\x00\x00WEBPVP8 "),
            Some("image/webp")
        );
        assert_eq!(image_mime(b"RIFF\x10\x00\x00\x00WEBP"), None);
        assert_eq!(image_mime(b"RIFF\x10\x00"), None);
        assert_eq!(
            image_mime(&[0x00, 0x00, 0x01, 0x00, 0x01, 0x00]),
            Some("image/x-icon")
        );
        assert_eq!(image_mime(b"<html><body>error"), None);
        assert_eq!(
            image_mime(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            None
        );
        assert_eq!(image_mime(b""), None);
        assert_eq!(image_mime(&[0x89, b'P', b'N']), None);
        assert_eq!(image_mime(&[0xff, 0xd8]), None);
        assert_eq!(image_mime(b"RIFF\x10\x00\x00\x00AVI "), None);
        assert_eq!(image_mime(&[0x00, 0x00, 0x02, 0x00]), None);
    }

    #[test]
    fn the_uri_is_the_one_the_policy_already_admits() {
        let png_uri = as_data_uri(&[0x89, b'P', b'N', b'G'], "image/png");
        assert!(
            png_uri.starts_with("data:image/png;base64,"),
            "the mark stopped travelling as the data URL the CSP allows: {png_uri}"
        );
        assert_eq!(png_uri, "data:image/png;base64,iVBORw==");

        let jpeg_uri = as_data_uri(&[0xff, 0xd8, 0xff], "image/jpeg");
        assert_eq!(jpeg_uri, "data:image/jpeg;base64,/9j/");
    }

    #[test]
    fn a_cached_mark_is_read_from_the_injected_root_rather_than_fetched_again() {
        let cache = tempfile::tempdir().expect("no cache dir");
        // The cache is keyed by the tidied domain, so two spellings of one
        // host cannot end up as two files.
        let one = cache_file(cache.path(), &tidy_domain("Claude.AI").unwrap());
        let two = cache_file(cache.path(), &tidy_domain("claude.ai").unwrap());
        assert_eq!(one, two);
        assert_eq!(
            one,
            cache
                .path()
                .join(CACHE_DIR_NAME)
                .join(format!("claude.ai.{ICON_FILE_EXTENSION}")),
            "the cache escaped its injected root or stopped naming files by domain"
        );
        std::fs::create_dir_all(one.parent().expect("cache directory")).expect("make cache");
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00];
        std::fs::write(&one, png).expect("write cached icon");
        assert_eq!(
            agent_icon(cache.path(), "Claude.AI"),
            Some(as_data_uri(&png, "image/png")),
            "a cached icon under the injected root was not used"
        );
    }

    #[test]
    fn icon_cache_serves_hits_without_reloading_and_bounds_entries() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = IconCache::default();
        let loads = AtomicUsize::new(0);
        let first = cache.get_or_load("Example.COM", |domain| {
            loads.fetch_add(1, Ordering::SeqCst);
            Some(format!("data:image/png;base64,{domain}"))
        });
        assert_eq!(first.as_deref(), Some("data:image/png;base64,example.com"));
        assert_eq!(
            cache.get("EXAMPLE.COM").as_deref(),
            Some("data:image/png;base64,example.com")
        );
        let second = cache.get_or_load("example.com", |_| {
            loads.fetch_add(1, Ordering::SeqCst);
            Some("unexpected".into())
        });
        assert_eq!(second, first);
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        for i in 0..MAX_MEMORY_ENTRIES {
            cache.get_or_load(&format!("d{i}.test"), |domain| Some(domain.to_owned()));
        }
        assert_eq!(cache.get("example.com"), None);
        assert_eq!(cache.get("d0.test").as_deref(), Some("d0.test"));
        assert_eq!(cache.get_or_load("retry.test", |_| None), None);
        assert_eq!(
            cache
                .get_or_load("retry.test", |_| Some("ok".into()))
                .as_deref(),
            Some("ok")
        );
    }

    #[test]
    fn icon_cache_coalesces_concurrent_loads_for_one_domain() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = Arc::new(IconCache::default());
        let loads = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let results: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let cache = Arc::clone(&cache);
                    let loads = Arc::clone(&loads);
                    let barrier = Arc::clone(&barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        cache.get_or_load("coalesce.example", |_| {
                            loads.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(25));
                            Some("data:image/png;base64,shared".into())
                        })
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        for result in results {
            assert_eq!(result.as_deref(), Some("data:image/png;base64,shared"));
        }
    }

    #[test]
    fn an_oversized_cached_file_is_ignored() {
        let cache = tempfile::tempdir().expect("no cache dir");
        let file = cache_file(cache.path(), "oversized.invalid");
        std::fs::create_dir_all(file.parent().expect("cache directory")).expect("make cache");
        let mut huge = vec![0u8; MAX_ICON_BYTES + 16];
        huge[..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        std::fs::write(&file, huge).expect("write oversized file");
        assert_eq!(cached_icon(&file), None);
    }

    #[test]
    fn jpeg_fetch_returns_jpeg_data_uri_and_rereads_from_cache() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = tempfile::tempdir().expect("no cache dir");
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00,
        ];
        let expected = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(jpeg)
        );
        let fetches = AtomicUsize::new(0);
        let first = agent_icon_with_fetch(cache.path(), "jpeg-agent.test", |_| {
            fetches.fetch_add(1, Ordering::SeqCst);
            Some(jpeg.to_vec())
        });
        assert_eq!(first.as_deref(), Some(expected.as_str()));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        let cached_path = cache_file(cache.path(), "jpeg-agent.test");
        assert_eq!(std::fs::read(&cached_path).expect("cached jpeg"), jpeg);

        let second = agent_icon_with_fetch(cache.path(), "jpeg-agent.test", |_| {
            fetches.fetch_add(1, Ordering::SeqCst);
            None
        });
        assert_eq!(second, first);
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn gif_webp_and_ico_fetches_return_matching_mime_and_cache() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = tempfile::tempdir().expect("no cache dir");
        let cases: &[(&str, &[u8], &str)] = &[
            ("gif87.test", b"GIF87a\x01\x00\x01\x00", "image/gif"),
            ("gif89.test", b"GIF89a\x01\x00\x01\x00", "image/gif"),
            ("webp.test", b"RIFF\x10\x00\x00\x00WEBPVP8 ", "image/webp"),
            (
                "ico.test",
                &[0x00, 0x00, 0x01, 0x00, 0x01, 0x00],
                "image/x-icon",
            ),
        ];
        for &(domain, bytes, mime) in cases {
            let expected = format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            );
            let fetches = AtomicUsize::new(0);
            let first = agent_icon_with_fetch(cache.path(), domain, |_| {
                fetches.fetch_add(1, Ordering::SeqCst);
                Some(bytes.to_vec())
            });
            assert_eq!(
                first.as_deref(),
                Some(expected.as_str()),
                "{domain} did not return {mime}"
            );
            assert_eq!(fetches.load(Ordering::SeqCst), 1);

            let second = agent_icon_with_fetch(cache.path(), domain, |_| {
                fetches.fetch_add(1, Ordering::SeqCst);
                None
            });
            assert_eq!(second, first, "{domain} was not served from cache");
            assert_eq!(fetches.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn html_and_empty_fetches_are_rejected_without_creating_cache_file() {
        let cache = tempfile::tempdir().expect("no cache dir");
        let cases: &[(&str, &[u8])] = &[
            ("html-error.test", b"<html><body>error</body></html>"),
            ("doctype.test", b"<!doctype html><title>404</title>"),
            ("empty.test", b""),
            ("short-jpeg.test", &[0xff, 0xd8]),
            ("short-png.test", &[0x89, b'P', b'N']),
            ("riff-avi.test", b"RIFF\x04\x00\x00\x00AVI "),
            ("cursor.test", &[0x00, 0x00, 0x02, 0x00, 0x01, 0x00]),
        ];
        for &(domain, bytes) in cases {
            let got = agent_icon_with_fetch(cache.path(), domain, |_| Some(bytes.to_vec()));
            assert_eq!(got, None, "{domain} should be rejected");
            assert!(
                !cache_file(cache.path(), domain).exists(),
                "{domain} created a cache file for non-image bytes"
            );
        }
    }

    #[test]
    fn legacy_png_cache_file_is_still_read_as_png_and_jpeg_in_png_path_as_jpeg() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = tempfile::tempdir().expect("no cache dir");
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00];
        let png_path = cache_file(cache.path(), "legacy-png.test");
        std::fs::create_dir_all(png_path.parent().expect("cache dir")).expect("make cache");
        std::fs::write(&png_path, png).expect("write legacy png");

        let fetches = AtomicUsize::new(0);
        let got_png = agent_icon_with_fetch(cache.path(), "legacy-png.test", |_| {
            fetches.fetch_add(1, Ordering::SeqCst);
            None
        });
        assert_eq!(
            got_png.as_deref(),
            Some(
                format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(png)
                )
                .as_str()
            )
        );
        assert_eq!(fetches.load(Ordering::SeqCst), 0);

        let jpeg = [0xff, 0xd8, 0xff, 0xdb, 0x00, 0x43];
        let jpeg_path = cache_file(cache.path(), "legacy-jpeg.test");
        std::fs::write(&jpeg_path, jpeg).expect("write jpeg at .png path");
        let got_jpeg = agent_icon_with_fetch(cache.path(), "legacy-jpeg.test", |_| {
            fetches.fetch_add(1, Ordering::SeqCst);
            None
        });
        assert_eq!(
            got_jpeg.as_deref(),
            Some(
                format!(
                    "data:image/jpeg;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(jpeg)
                )
                .as_str()
            )
        );
        assert_eq!(fetches.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn oversized_jpeg_fetch_is_rejected_without_caching() {
        let cache = tempfile::tempdir().expect("no cache dir");
        let mut huge = vec![0u8; MAX_ICON_BYTES + 16];
        huge[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
        let got = agent_icon_with_fetch(cache.path(), "huge-jpeg.test", |_| Some(huge));
        assert_eq!(got, None);
        assert!(!cache_file(cache.path(), "huge-jpeg.test").exists());
    }
}
