use std::io::Cursor;

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};

use super::*;

const URL: &str = "https://example.invalid/native-runtime.tar.gz";

fn artifact(path: &str, bytes: &[u8]) -> Artifact {
    Artifact {
        path: path.to_owned(),
        bytes: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(bytes)),
        url: URL.to_owned(),
        package: None,
        version: None,
        license: None,
    }
}

fn package(entries: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, link, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_path(name).expect("fixture path");
        header.set_mode(0o755);
        if name.ends_with('/') {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
        } else if let Some(link) = link {
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_link_name(link).expect("fixture link");
            header.set_size(0);
        } else {
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(bytes.len() as u64);
        }
        header.set_cksum();
        builder
            .append(&header, Cursor::new(*bytes))
            .expect("fixture member");
    }
    builder
        .into_inner()
        .expect("archive")
        .finish()
        .expect("gzip")
}

fn runtime(bytes: &[u8], files: Vec<Artifact>) -> Runtime {
    Runtime {
        archive: artifact("native.tar.gz", bytes),
        executable: "package/llama-server".to_owned(),
        build_note: None,
        files,
    }
}

#[test]
fn the_native_archive_copies_only_pinned_files_and_flattens_internal_library_links() {
    let server = b"owned fixture executable data";
    let library = b"owned fixture library data";
    let bytes = package(&[
        ("package/llama-server", None, server),
        ("package/libimpl.dylib", None, library),
        ("package/libalias.dylib", Some("libimpl.dylib"), b""),
        ("package/other-tool", None, b"unused data"),
    ]);
    let profile = runtime(
        &bytes,
        vec![
            artifact("package/llama-server", server),
            artifact("package/libimpl.dylib", library),
            artifact("package/libalias.dylib", library),
        ],
    );
    let home = tempfile::tempdir().expect("owned stage");
    let archive = home.path().join("native.tar.gz");
    std::fs::write(&archive, bytes).expect("archive bytes");
    let installed =
        crate::archive::native(&archive, home.path(), &profile, &AtomicBool::new(false));
    assert!(
        installed.is_ok(),
        "pinned native archive was not installed: {installed:?}"
    );
    let alias = home.path().join("native/package/libalias.dylib");
    assert_eq!(std::fs::read(&alias).expect("alias data"), library);
    assert!(
        !std::fs::symlink_metadata(alias)
            .expect("alias metadata")
            .file_type()
            .is_symlink()
    );
    assert!(!home.path().join("native/package/other-tool").exists());
}

/// The pinned release archive opens with its folder's own entry, named with
/// a closing `/` (`llama-b11669/`), and lists a link before the file it
/// names. An archive without that entry installed while the real one was
/// refused at its first line (2026-11-10: the runtime step of every GGUF
/// model ended `unsafe_path`).
#[test]
fn the_native_archive_installs_past_its_own_folder_entry_as_a_release_archive_lists_it() {
    let server = b"owned fixture executable data";
    let library = b"owned fixture library data";
    let bytes = package(&[
        ("package/", None, b""),
        ("package/libalias.dylib", Some("libimpl.dylib"), b""),
        ("package/llama-server", None, server),
        ("package/libimpl.dylib", None, library),
    ]);
    let listed: Vec<String> = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()))
        .entries()
        .expect("fixture entries")
        .map(|entry| {
            let entry = entry.expect("fixture entry");
            entry
                .path()
                .expect("fixture name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        listed.first().map(String::as_str),
        Some("package/"),
        "the fixture does not name its folder the way the release archive does"
    );
    let profile = runtime(
        &bytes,
        vec![
            artifact("package/llama-server", server),
            artifact("package/libimpl.dylib", library),
            artifact("package/libalias.dylib", library),
        ],
    );
    let home = tempfile::tempdir().expect("owned stage");
    let archive = home.path().join("native.tar.gz");
    std::fs::write(&archive, &bytes).expect("archive bytes");
    assert_eq!(
        crate::archive::native(&archive, home.path(), &profile, &AtomicBool::new(false)),
        Ok(())
    );
    assert_eq!(
        std::fs::read(home.path().join("native/package/llama-server")).expect("server data"),
        server
    );
    assert_eq!(
        std::fs::read(home.path().join("native/package/libalias.dylib")).expect("alias data"),
        library
    );
    // The folder is named once: a second entry for it is a second name.
    let twice = package(&[
        ("package/", None, b""),
        ("package/", None, b""),
        ("package/llama-server", None, server),
    ]);
    let profile = runtime(&twice, vec![artifact("package/llama-server", server)]);
    let home = tempfile::tempdir().expect("owned stage");
    let archive = home.path().join("native.tar.gz");
    std::fs::write(&archive, twice).expect("archive bytes");
    assert_eq!(
        crate::archive::native(&archive, home.path(), &profile, &AtomicBool::new(false)),
        Err(Error::UnsafePath)
    );
}

#[test]
fn a_pinned_archive_names_its_public_release_only_from_a_release_address() {
    let mut profile = runtime(b"archive", vec![artifact("package/llama-server", b"x")]);
    profile.archive.url =
        "https://example.invalid/acme/engine/releases/download/b123/engine-b123-macos.tar.gz"
            .to_owned();
    assert_eq!(
        profile.release(),
        Some((
            "https://example.invalid/acme/engine".to_owned(),
            "b123".to_owned()
        ))
    );
    for other in [
        URL,
        "https://example.invalid/acme/engine/releases/download/b123",
        "https://example.invalid/acme/engine/archive/download/b123/engine.tar.gz",
        "https://example.invalid/acme/engine/releases/download/b%20123/engine.tar.gz",
        "https://example.invalid/acme/engine/releases/download/b123/more/engine.tar.gz",
        "not an address",
    ] {
        profile.archive.url = other.to_owned();
        assert_eq!(profile.release(), None, "{other}");
    }
}

/// The shipped pin is a public release: the page names its build and asks
/// its home for the newest one.
#[test]
fn the_shipped_native_runtime_names_the_release_it_pins() {
    let named: Vec<_> = crate::catalog::runtime_profiles()
        .expect("shipped runtime profiles")
        .into_iter()
        .filter_map(|profile| profile.native.and_then(|native| native.release()))
        .collect();
    for (home, tag) in &named {
        assert!(home.starts_with("https://"), "{home}");
        assert!(!tag.is_empty(), "{home}");
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    assert_eq!(named.len(), 1, "{named:?}");
}

#[test]
fn native_archive_links_cannot_escape_the_stage_or_form_a_cycle() {
    for target in ["../outside", "/outside", "libalias.dylib"] {
        let bytes = package(&[
            ("package/llama-server", None, b"fixture"),
            ("package/libalias.dylib", Some(target), b""),
        ]);
        let profile = runtime(
            &bytes,
            vec![
                artifact("package/llama-server", b"fixture"),
                artifact("package/libalias.dylib", b"fixture"),
            ],
        );
        let home = tempfile::tempdir().expect("owned stage");
        let archive = home.path().join("native.tar.gz");
        std::fs::write(&archive, bytes).expect("archive");
        assert!(
            crate::archive::native(&archive, home.path(), &profile, &AtomicBool::new(false))
                .is_err(),
            "{target}"
        );
        assert!(!home.path().join("outside").exists());
    }
}

#[test]
fn native_archive_corruption_and_duplicate_paths_do_not_commit() {
    for entries in [
        vec![("package/llama-server", None, b"corrupt".as_slice())],
        vec![
            ("package/llama-server", None, b"fixture".as_slice()),
            ("package/llama-server", None, b"fixture".as_slice()),
        ],
    ] {
        let bytes = package(&entries);
        let profile = runtime(&bytes, vec![artifact("package/llama-server", b"fixture")]);
        let home = tempfile::tempdir().expect("owned stage");
        let archive = home.path().join("native.tar.gz");
        std::fs::write(&archive, bytes).expect("archive");
        assert!(
            crate::archive::native(&archive, home.path(), &profile, &AtomicBool::new(false))
                .is_err()
        );
        assert!(!home.path().join("receipt.json").exists());
    }
}

#[test]
fn a_cancelled_native_archive_does_not_create_runtime_files() {
    let bytes = package(&[("package/llama-server", None, b"fixture")]);
    let profile = runtime(&bytes, vec![artifact("package/llama-server", b"fixture")]);
    let home = tempfile::tempdir().expect("owned stage");
    let archive = home.path().join("native.tar.gz");
    std::fs::write(&archive, bytes).expect("archive");
    assert_eq!(
        crate::archive::native(&archive, home.path(), &profile, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert!(!home.path().join("native/package/llama-server").exists());
}

#[test]
fn native_command_disables_jinja_and_enforces_offline_sandbox_policy() {
    let root = if cfg!(windows) {
        std::path::PathBuf::from(r"C:\runtime")
    } else {
        std::path::PathBuf::from("/runtime")
    };
    let executable = root.join("llama-server");
    let model_file = root.join("models").join("selected.gguf");
    let command = crate::llama_engine::native_arguments(
        &executable,
        crate::llama_engine::NativeMode::Model,
        Some(&model_file),
        Some("fixture"),
        32101,
        "fixture-capability",
    )
    .expect("valid native arguments");
    assert_eq!(command[0], executable.to_string_lossy());
    assert_eq!(command.len(), 28);
    for flag in [
        "--no-jinja",
        "--offline",
        "--no-webui",
        "--no-context-shift",
        "--log-disable",
    ] {
        assert!(command.iter().any(|arg| arg == flag), "missing {flag}");
    }
    for forbidden in [
        "--chat-template",
        "--chat-template-file",
        "--jinja",
        "--hf-repo",
    ] {
        assert!(
            !command.iter().any(|arg| arg == forbidden),
            "forbidden flag {forbidden}"
        );
    }
    let flag_value = |flag: &str| {
        let index = command
            .iter()
            .position(|arg| arg == flag)
            .expect("flag present");
        command[index + 1].as_str()
    };
    assert_eq!(flag_value("--host"), "127.0.0.1");
    assert_eq!(flag_value("--model"), model_file.to_string_lossy());
    assert_eq!(flag_value("--threads"), "2");
    assert_eq!(flag_value("--n-gpu-layers"), "0");
    assert_eq!(flag_value("--ctx-size"), "4096");
    assert_eq!(flag_value("--n-predict"), "1024");

    let sandboxed = crate::llama_engine::sandbox_command(&command);
    assert_eq!(sandboxed[0], "/usr/bin/sandbox-exec");
    assert_eq!(sandboxed[1], "-p");
    assert_eq!(sandboxed[2], crate::llama_engine::SANDBOX_POLICY);
    assert_eq!(&sandboxed[3..], command.as_slice());
}

#[test]
fn native_arguments_reject_path_injection_and_invalid_inputs() {
    let root = if cfg!(windows) {
        std::path::PathBuf::from(r"C:\runtime")
    } else {
        std::path::PathBuf::from("/runtime")
    };
    let executable = root.join("llama-server");
    let injected = root.join("models").join("owned file; --jinja.gguf");
    let command = crate::llama_engine::native_arguments(
        &executable,
        crate::llama_engine::NativeMode::Model,
        Some(&injected),
        Some("fixture"),
        32101,
        "cap",
    )
    .expect("path stays single argument");
    let model_idx = command.iter().position(|arg| arg == "--model").unwrap();
    assert_eq!(command[model_idx + 1], injected.to_string_lossy());
    assert!(!command.iter().any(|arg| arg == "--jinja"));

    let verify_cmd = crate::llama_engine::native_arguments(
        &executable,
        crate::llama_engine::NativeMode::Verify,
        None,
        None,
        0,
        "",
    )
    .expect("verify mode");
    assert_eq!(
        verify_cmd,
        vec![
            executable.to_string_lossy().into_owned(),
            "--version".to_owned()
        ]
    );

    assert_eq!(
        crate::llama_engine::native_arguments(
            std::path::Path::new("llama-server"),
            crate::llama_engine::NativeMode::Verify,
            None,
            None,
            0,
            ""
        ),
        Err(Error::RuntimeFailed)
    );
    assert_eq!(
        crate::llama_engine::native_arguments(
            &root.join("other-bin"),
            crate::llama_engine::NativeMode::Verify,
            None,
            None,
            0,
            ""
        ),
        Err(Error::RuntimeFailed)
    );
    assert_eq!(
        crate::llama_engine::native_arguments(
            &executable,
            crate::llama_engine::NativeMode::Model,
            Some(&injected),
            Some("fixture"),
            0,
            "cap"
        ),
        Err(Error::RuntimeFailed)
    );
    assert_eq!(
        crate::llama_engine::native_arguments(
            &executable,
            crate::llama_engine::NativeMode::Model,
            Some(std::path::Path::new("relative.gguf")),
            Some("fixture"),
            8080,
            "cap"
        ),
        Err(Error::RuntimeFailed)
    );
    assert_eq!(
        crate::llama_engine::native_arguments(
            &executable,
            crate::llama_engine::NativeMode::Model,
            Some(&injected),
            Some("-bad"),
            8080,
            "cap"
        ),
        Err(Error::RuntimeFailed)
    );
    assert_eq!(
        crate::llama_engine::native_arguments(
            &executable,
            crate::llama_engine::NativeMode::Model,
            Some(&injected),
            Some(&"a".repeat(97)),
            8080,
            "cap"
        ),
        Err(Error::RuntimeFailed)
    );
}

#[test]
fn native_request_validation_budget_and_identity_policy() {
    let valid: serde_json::Value = serde_json::from_str(
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":128,"stream":false}"#,
    )
    .unwrap();
    assert_eq!(
        crate::llama_engine::validate_native_request("m1", &valid),
        Ok(128)
    );
    let float_temp: serde_json::Value = serde_json::from_str(
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0.0,"max_tokens":1024,"stream":false}"#,
    )
    .unwrap();
    assert_eq!(
        crate::llama_engine::validate_native_request("m1", &float_temp),
        Ok(1024)
    );
    for invalid in [
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":false,"max_tokens":64,"stream":false}"#,
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":64.0,"stream":false}"#,
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":0,"stream":false}"#,
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":1025,"stream":false}"#,
        r#"{"model":"other","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":64,"stream":false}"#,
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":64,"stream":true}"#,
        r#"{"model":"m1","messages":[],"response_format":{"type":"text"},"temperature":0,"max_tokens":64,"stream":false}"#,
        r#"{"model":"m1","messages":[],"response_format":{"type":"json_schema"},"temperature":0,"max_tokens":64}"#,
    ] {
        let value: serde_json::Value = serde_json::from_str(invalid).unwrap();
        assert_eq!(
            crate::llama_engine::validate_native_request("m1", &value),
            Err(Error::Protocol),
            "{invalid}"
        );
    }

    assert!(!crate::llama_engine::token_budget_exceeded(4000, 32));
    assert!(crate::llama_engine::token_budget_exceeded(4000, 33));
    assert!(crate::llama_engine::token_budget_exceeded(usize::MAX, 1));

    let good_models: serde_json::Value = serde_json::from_str(r#"{"data":[{"id":"a1"}]}"#).unwrap();
    let bad_models: serde_json::Value =
        serde_json::from_str(r#"{"data":[{"id":"other"}]}"#).unwrap();
    assert_eq!(
        crate::llama_engine::check_models_list_identity(&good_models, "a1"),
        Ok(())
    );
    assert_eq!(
        crate::llama_engine::check_models_list_identity(&bad_models, "a1"),
        Err(Error::Protocol)
    );

    let mut answer: serde_json::Value =
        serde_json::from_str(r#"{"id":1,"model":"alias","choices":[]}"#).unwrap();
    assert_eq!(
        crate::llama_engine::rewrite_completion_identity(&mut answer, "alias", "public-id"),
        Ok(())
    );
    assert_eq!(answer["model"], "public-id");
    assert_eq!(
        crate::llama_engine::rewrite_completion_identity(&mut answer, "alias", "public-id"),
        Err(Error::Protocol)
    );
}

#[test]
fn verify_native_model_enforces_integrity_and_rejects_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let gguf_bytes = b"GGUF_synthetic_payload";
    let model_path = dir.path().join("selected.gguf");
    std::fs::write(&model_path, gguf_bytes).unwrap();
    let model = crate::catalog::Model {
        id: "fixture-gguf".to_owned(),
        label: "Fixture".to_owned(),
        engine: crate::catalog::EngineKind::LlamaCpp,
        protocol: judgment_provider::Protocol::OpenaiJson,
        revision: "a".repeat(40),
        license: "MIT".to_owned(),
        source: "https://example.invalid/model".to_owned(),
        quality: "fixture".to_owned(),
        files: vec![artifact("selected.gguf", gguf_bytes)],
        server_model_id: None,
        weights_bytes: Some(gguf_bytes.len() as u64),
        native_format: Some("gguf-v3".to_owned()),
    };
    assert_eq!(
        crate::llama_engine::verify_native_model(dir.path(), &model, &model_path),
        Ok(())
    );

    let other_path = dir.path().join("other.gguf");
    std::fs::write(&other_path, gguf_bytes).unwrap();
    assert_eq!(
        crate::llama_engine::verify_native_model(dir.path(), &model, &other_path),
        Err(Error::UnsafePath)
    );

    std::fs::write(&model_path, b"GGUF_tampered__payload").unwrap();
    assert_eq!(
        crate::llama_engine::verify_native_model(dir.path(), &model, &model_path),
        Err(Error::Integrity)
    );

    #[cfg(unix)]
    {
        std::fs::remove_file(&model_path).unwrap();
        std::os::unix::fs::symlink(&other_path, &model_path).unwrap();
        assert_eq!(
            crate::llama_engine::verify_native_model(dir.path(), &model, &model_path),
            Err(Error::UnsafePath)
        );
    }
}

#[cfg(target_os = "macos")]
mod macos_integration {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    fn synthetic_gguf() -> Vec<u8> {
        fn text(bytes: &mut Vec<u8>, value: &str) {
            bytes.extend((value.len() as u64).to_le_bytes());
            bytes.extend(value.as_bytes());
        }
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3_u32.to_le_bytes());
        bytes.extend(1_u64.to_le_bytes());
        bytes.extend(2_u64.to_le_bytes());
        for (name, value) in [
            ("general.architecture", "fixture"),
            ("tokenizer.chat_template", "chatml"),
        ] {
            text(&mut bytes, name);
            bytes.extend(8_u32.to_le_bytes());
            text(&mut bytes, value);
        }
        text(&mut bytes, "weight");
        bytes.extend(1_u32.to_le_bytes());
        bytes.extend(32_u64.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        bytes.resize(bytes.len().div_ceil(32) * 32 + 128, 0);
        bytes
    }

    fn fixture_gguf_model(dir: &std::path::Path) -> crate::catalog::Model {
        let bytes = synthetic_gguf();
        std::fs::write(dir.join("selected.gguf"), &bytes).unwrap();
        crate::catalog::Model {
            id: "fixture-gguf".to_owned(),
            label: "Fixture".to_owned(),
            engine: crate::catalog::EngineKind::LlamaCpp,
            protocol: judgment_provider::Protocol::OpenaiJson,
            revision: "a".repeat(40),
            license: "MIT".to_owned(),
            source: "https://example.invalid/model".to_owned(),
            quality: "fixture".to_owned(),
            files: vec![artifact("selected.gguf", &bytes)],
            server_model_id: None,
            weights_bytes: Some(bytes.len() as u64),
            native_format: Some("gguf-v3".to_owned()),
        }
    }

    const SYNTHETIC_LLAMA_SERVER: &str = r#"import http.server, json, os, subprocess, sys, time
from pathlib import Path

cwd = Path.cwd()
if "--version" in sys.argv:
    mode = (cwd / "verify_mode.txt").read_text().strip() if (cwd / "verify_mode.txt").exists() else "ok"
    if mode == "ok":
        if (cwd / "dump_env").exists():
            (cwd / "env_dump.json").write_text(json.dumps(dict(os.environ)), encoding="utf-8")
        sys.stdout.write("version: b12110\n")
        sys.stdout.flush()
        sys.exit(0)
    if mode == "oversize":
        sys.stdout.write("x" * 70000)
        sys.stdout.flush()
        sys.exit(0)
    sys.stderr.write("broken binary\n")
    sys.stderr.flush()
    sys.exit(2)

def arg_value(flag):
    return sys.argv[sys.argv.index(flag) + 1]

port = int(arg_value("--port"))
alias = arg_value("--alias")
key = arg_value("--api-key")

if (cwd / "spawn_grandchild").exists():
    child = subprocess.Popen(["sleep", "30"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    (cwd / "grandchild.pid").write_text(str(child.pid))

(cwd / "server.pid").write_text(str(os.getpid()))
if (cwd / "dump_env").exists():
    (cwd / "env_dump.json").write_text(json.dumps(dict(os.environ)), encoding="utf-8")

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):
        pass

    def _send(self, code, obj):
        body = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if (cwd / "close_connection").exists():
            self.send_header("Connection", "close")
            self.close_connection = True
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()

    def _authorized(self):
        return self.headers.get("Authorization") == "Bearer " + key

    def do_GET(self):
        if not self._authorized():
            self._send(401, {"error": "unauthorized"})
            return
        if self.path == "/health":
            self._send(200, {"status": "ok"})
            return
        if self.path == "/v1/models":
            self._send(200, {"data": [{"id": alias}]})
            if (cwd / "crash_after_ready").exists():
                os._exit(7)
            return
        self._send(404, {"error": "not_found"})

    def do_POST(self):
        if not self._authorized():
            self._send(401, {"error": "unauthorized"})
            return
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length))
        if self.path == "/apply-template":
            if (cwd / "delay_ms.txt").exists():
                time.sleep(float((cwd / "delay_ms.txt").read_text().strip()) / 1000.0)
            self._send(200, {"prompt": "rendered"})
            return
        if self.path == "/tokenize":
            count = int((cwd / "token_count.txt").read_text().strip()) if (cwd / "token_count.txt").exists() else 10
            self._send(200, {"tokens": [1] * count})
            return
        if self.path == "/v1/chat/completions":
            with open(cwd / "completions.log", "a", encoding="utf-8") as log:
                log.write(body.get("model", "") + "\n")
            if body.get("model") != alias:
                self._send(400, {"error": "wrong_alias"})
                return
            self._send(200, {
                "model": alias,
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": {"role": "assistant", "content": json.dumps({"answers": {"only": {"type": "noul", "noul": 0.5}}})}
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5}
            })
            return
        self._send(404, {"error": "not_found"})

server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
server.serve_forever()
"#;

    fn write_synthetic_server(dir: &std::path::Path) -> std::path::PathBuf {
        let server_py = dir.join("server.py");
        std::fs::write(&server_py, SYNTHETIC_LLAMA_SERVER).unwrap();
        let exe = dir.join("llama-server");
        std::fs::write(
            &exe,
            format!(
                "#!/bin/sh\nexec /usr/bin/python3 -I -u {} \"$@\"\n",
                server_py.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        exe
    }

    fn valid_request(model_id: &str) -> serde_json::Value {
        serde_json::json!({
            "model": model_id,
            "messages": [{"role": "user", "content": "hi"}],
            "response_format": {"type": "json_schema"},
            "temperature": 0,
            "max_tokens": 64,
            "stream": false
        })
    }

    #[test]
    fn verify_mode_accepts_valid_version_and_rejects_nonzero_or_oversized_output() {
        let dir = tempfile::tempdir().unwrap();
        let exe = write_synthetic_server(dir.path());

        std::fs::write(dir.path().join("verify_mode.txt"), "ok").unwrap();
        let engine = crate::engine::Engine::spawn_llama_fixture(exe.clone(), None, None).unwrap();
        assert_eq!(engine.ready(), Ok(()));
        engine.stop();

        std::fs::write(dir.path().join("verify_mode.txt"), "nonzero").unwrap();
        let engine = crate::engine::Engine::spawn_llama_fixture(exe.clone(), None, None).unwrap();
        assert_eq!(engine.ready(), Err(Error::RuntimeFailed));
        engine.stop();

        std::fs::write(dir.path().join("verify_mode.txt"), "oversize").unwrap();
        let engine = crate::engine::Engine::spawn_llama_fixture(exe, None, None).unwrap();
        assert_eq!(engine.ready(), Err(Error::RuntimeFailed));
        engine.stop();
    }

    #[test]
    fn model_mode_serves_completions_rewrites_identity_and_short_circuits_token_overflow() {
        let server_dir = tempfile::tempdir().unwrap();
        let exe = write_synthetic_server(server_dir.path());
        let model_dir = tempfile::tempdir().unwrap();
        let model = fixture_gguf_model(model_dir.path());

        let engine =
            crate::engine::Engine::spawn_llama_fixture(exe, Some((model_dir.path(), &model)), None)
                .unwrap();
        engine.ready().unwrap();

        let (runtime_name, limits) = engine.declared(&model.id).expect("declared token limits");
        assert_eq!(runtime_name, "fixture-runtime");
        assert_eq!(limits.max_len.get(), 3008);
        assert_eq!(limits.head_max_len, None);

        let req_bytes = serde_json::to_vec(&valid_request(&model.id)).unwrap();
        let reply: serde_json::Value =
            serde_json::from_slice(&engine.exchange(&req_bytes).unwrap()).unwrap();
        assert_eq!(reply["model"], model.id);
        assert!(reply["usage"]["processing_ms"].as_f64().is_some());
        let log = std::fs::read_to_string(server_dir.path().join("completions.log")).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert_ne!(log.lines().next().unwrap(), model.id);

        // Token overflow (4096 - 64 + 1 - 64 = 3969) must NOT call /v1/chat/completions.
        std::fs::write(server_dir.path().join("token_count.txt"), "4000").unwrap();
        let overflow: serde_json::Value =
            serde_json::from_slice(&engine.exchange(&req_bytes).unwrap()).unwrap();
        assert_eq!(overflow["model"], model.id);
        assert_eq!(overflow["choices"][0]["finish_reason"], "length");
        assert_eq!(overflow["usage"]["prompt_tokens"], 4000);
        assert_eq!(overflow["usage"]["completion_tokens"], 0);
        assert_eq!(overflow["usage"]["model_calls"], 0);
        assert!(overflow["usage"]["processing_ms"].as_f64().is_some());
        let log_after = std::fs::read_to_string(server_dir.path().join("completions.log")).unwrap();
        assert_eq!(
            log_after.lines().count(),
            1,
            "/v1/chat/completions must receive 0 calls on token overflow"
        );

        // Deadline budget expiry returns native_protocol_failed without hanging.
        std::fs::write(server_dir.path().join("token_count.txt"), "10").unwrap();
        std::fs::write(server_dir.path().join("delay_ms.txt"), "200").unwrap();
        let envelope = serde_json::to_vec(&serde_json::json!({
            "request": valid_request(&model.id),
            "budget_ms": 30
        }))
        .unwrap();
        let expired: serde_json::Value =
            serde_json::from_slice(&engine.exchange(&envelope).unwrap()).unwrap();
        assert_eq!(expired["error"], "native_protocol_failed");

        engine.stop();
    }

    #[test]
    fn model_mode_crash_notifies_on_exit_and_stop_reaps_process_group_with_no_orphan() {
        // 1. Crash after ready triggers on_exit and ended() == runtime_exited.
        let server_dir = tempfile::tempdir().unwrap();
        let exe = write_synthetic_server(server_dir.path());
        std::fs::write(server_dir.path().join("crash_after_ready"), "1").unwrap();
        let model_dir = tempfile::tempdir().unwrap();
        let model = fixture_gguf_model(model_dir.path());

        let exited = Arc::new(AtomicBool::new(false));
        let exited_flag = exited.clone();
        let engine =
            crate::engine::Engine::spawn_llama_fixture(exe, Some((model_dir.path(), &model)), None)
                .unwrap();
        engine.on_exit(Arc::new(move || exited_flag.store(true, Ordering::Release)));
        engine.ready().unwrap();

        let until = Instant::now() + Duration::from_secs(5);
        while !exited.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            exited.load(Ordering::Acquire),
            "on_exit was not notified on child crash"
        );
        let ended = engine.ended().expect("ended record after crash");
        assert_eq!(ended.cause, Error::RuntimeExited.token());
        assert_eq!(ended.code, Some(7));

        // 2. Stop kills the entire process group with zero orphan processes left alive.
        let server_dir = tempfile::tempdir().unwrap();
        let exe = write_synthetic_server(server_dir.path());
        std::fs::write(server_dir.path().join("spawn_grandchild"), "1").unwrap();
        let engine =
            crate::engine::Engine::spawn_llama_fixture(exe, Some((model_dir.path(), &model)), None)
                .unwrap();
        engine.ready().unwrap();
        let grandchild_pid: i32 = std::fs::read_to_string(server_dir.path().join("grandchild.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let server_pid: i32 = std::fs::read_to_string(server_dir.path().join("server.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        engine.stop();
        let until = Instant::now() + Duration::from_secs(2);
        while (unsafe { libc::kill(grandchild_pid, 0) } == 0
            || unsafe { libc::kill(server_pid, 0) } == 0)
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let server_alive = unsafe { libc::kill(server_pid, 0) } == 0;
        let grandchild_alive = unsafe { libc::kill(grandchild_pid, 0) } == 0;
        if server_alive {
            unsafe { libc::kill(server_pid, libc::SIGKILL) };
        }
        if grandchild_alive {
            unsafe { libc::kill(grandchild_pid, libc::SIGKILL) };
        }
        assert!(!server_alive, "llama-server survived engine.stop()");
        assert!(!grandchild_alive, "grandchild survived process-group kill");
    }

    #[test]
    fn memory_limit_kills_child_and_records_runtime_memory_limit() {
        let server_dir = tempfile::tempdir().unwrap();
        let exe = write_synthetic_server(server_dir.path());
        let model_dir = tempfile::tempdir().unwrap();
        let model = fixture_gguf_model(model_dir.path());

        let exited = Arc::new(AtomicBool::new(false));
        let exited_flag = exited.clone();
        let engine = crate::engine::Engine::spawn_llama_fixture(
            exe,
            Some((model_dir.path(), &model)),
            Some(1),
        )
        .unwrap();
        engine.on_exit(Arc::new(move || exited_flag.store(true, Ordering::Release)));

        let until = Instant::now() + Duration::from_secs(5);
        while !exited.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            exited.load(Ordering::Acquire),
            "RSS guard did not stop child"
        );
        let ended = engine.ended().expect("ended record after RSS limit");
        assert_eq!(ended.cause, Error::MemoryLimit.token());
    }

    #[test]
    fn child_process_env_is_cleared_and_isolated() {
        fn assert_isolated(
            env: &std::collections::BTreeMap<String, String>,
            cache: &std::path::Path,
        ) {
            let cache_str = cache.to_str().unwrap();
            assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
            for key in ["HOME", "TMPDIR", "TMP", "TEMP"] {
                assert_eq!(env.get(key).map(String::as_str), Some(cache_str), "{key}");
            }
            for key in [
                "OMP_NUM_THREADS",
                "MKL_NUM_THREADS",
                "OPENBLAS_NUM_THREADS",
                "VECLIB_MAXIMUM_THREADS",
                "NUMEXPR_NUM_THREADS",
            ] {
                assert_eq!(env.get(key).map(String::as_str), Some("2"), "{key}");
            }
            assert_eq!(env.get("DO_NOT_TRACK").map(String::as_str), Some("1"));
            assert_ne!(
                std::env::var_os("HOME").as_deref(),
                Some(std::ffi::OsStr::new(cache_str))
            );
            for forbidden in ["SSH_AUTH_SOCK", "AWS_SECRET_ACCESS_KEY"] {
                assert!(!env.contains_key(forbidden), "leaked {forbidden}");
            }
            assert!(
                !env.keys()
                    .any(|key| key.starts_with("ZEROCODE_") || key.starts_with("CARGO")),
                "leaked parent env keys: {:?}",
                env.keys().collect::<Vec<_>>()
            );
        }

        let verify_dir = tempfile::tempdir().unwrap();
        let verify_exe = write_synthetic_server(verify_dir.path());
        std::fs::write(verify_dir.path().join("dump_env"), "1").unwrap();
        let engine = crate::engine::Engine::spawn_llama_fixture(verify_exe, None, None).unwrap();
        assert_eq!(engine.ready(), Ok(()));
        engine.stop();
        let verify_env: std::collections::BTreeMap<String, String> = serde_json::from_str(
            &std::fs::read_to_string(verify_dir.path().join("env_dump.json")).unwrap(),
        )
        .unwrap();
        assert_isolated(&verify_env, &verify_dir.path().join("cache"));

        let server_dir = tempfile::tempdir().unwrap();
        let model_exe = write_synthetic_server(server_dir.path());
        std::fs::write(server_dir.path().join("dump_env"), "1").unwrap();
        let model_dir = tempfile::tempdir().unwrap();
        let model = fixture_gguf_model(model_dir.path());
        let engine = crate::engine::Engine::spawn_llama_fixture(
            model_exe,
            Some((model_dir.path(), &model)),
            None,
        )
        .unwrap();
        engine.ready().unwrap();
        engine.stop();
        let model_env: std::collections::BTreeMap<String, String> = serde_json::from_str(
            &std::fs::read_to_string(server_dir.path().join("env_dump.json")).unwrap(),
        )
        .unwrap();
        assert_isolated(&model_env, &server_dir.path().join("cache"));
    }

    #[test]
    fn reactor_reconnects_after_server_closes_pooled_connection() {
        let server_dir = tempfile::tempdir().unwrap();
        let exe = write_synthetic_server(server_dir.path());
        let model_dir = tempfile::tempdir().unwrap();
        let model = fixture_gguf_model(model_dir.path());

        let engine =
            crate::engine::Engine::spawn_llama_fixture(exe, Some((model_dir.path(), &model)), None)
                .unwrap();
        engine.ready().unwrap();

        std::fs::write(server_dir.path().join("close_connection"), "1").unwrap();
        let req_bytes = serde_json::to_vec(&valid_request(&model.id)).unwrap();
        for _ in 0..3 {
            let reply: serde_json::Value =
                serde_json::from_slice(&engine.exchange(&req_bytes).unwrap()).unwrap();
            assert_eq!(reply["model"], model.id);
        }
        let log = std::fs::read_to_string(server_dir.path().join("completions.log")).unwrap();
        assert_eq!(log.lines().count(), 3);
        engine.stop();
    }

    #[test]
    #[ignore = "helper spawned by parent_sigkill_reaps_llama_server_within_five_seconds"]
    fn parent_sigkill_child_helper() {
        let Ok(server_dir) = std::env::var("LOCAL_JUDGMENT_SIGKILL_SERVER_DIR") else {
            return;
        };
        let Ok(model_dir) = std::env::var("LOCAL_JUDGMENT_SIGKILL_MODEL_DIR") else {
            return;
        };
        let server_dir = std::path::PathBuf::from(server_dir);
        let model_dir = std::path::PathBuf::from(model_dir);
        let exe = server_dir.join("llama-server");
        let model = fixture_gguf_model(&model_dir);
        let engine =
            crate::engine::Engine::spawn_llama_fixture(exe, Some((&model_dir, &model)), None)
                .unwrap();
        engine.ready().unwrap();
        std::fs::write(server_dir.join("helper.ready"), "1").unwrap();
        std::thread::sleep(Duration::from_secs(30));
        engine.stop();
    }

    #[test]
    fn parent_sigkill_reaps_llama_server_within_five_seconds() {
        let server_dir = tempfile::tempdir().unwrap();
        let _exe = write_synthetic_server(server_dir.path());
        let model_dir = tempfile::tempdir().unwrap();
        let _model = fixture_gguf_model(model_dir.path());

        let mut helper = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "llama::tests::macos_integration::parent_sigkill_child_helper",
                "--ignored",
                "--nocapture",
            ])
            .env("LOCAL_JUDGMENT_SIGKILL_SERVER_DIR", server_dir.path())
            .env("LOCAL_JUDGMENT_SIGKILL_MODEL_DIR", model_dir.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();

        let ready_marker = server_dir.path().join("helper.ready");
        let until = Instant::now() + Duration::from_secs(10);
        while !ready_marker.exists() && Instant::now() < until {
            if let Some(status) = helper.try_wait().unwrap() {
                panic!("parent_sigkill_child_helper exited prematurely: {status}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !ready_marker.exists() {
            let _ = helper.kill();
            let _ = helper.wait();
            panic!("parent_sigkill_child_helper did not reach ready state within 10s");
        }

        let server_pid: i32 = std::fs::read_to_string(server_dir.path().join("server.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            unsafe { libc::kill(server_pid, 0) },
            0,
            "llama-server must be alive before parent SIGKILL"
        );

        let helper_pid = i32::try_from(helper.id()).unwrap();
        assert_eq!(unsafe { libc::kill(helper_pid, libc::SIGKILL) }, 0);
        let _ = helper.wait();

        let reap_until = Instant::now() + Duration::from_secs(5);
        let mut reaped = false;
        while Instant::now() < reap_until {
            let rc = unsafe { libc::kill(server_pid, 0) };
            if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                reaped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !reaped {
            unsafe { libc::kill(server_pid, libc::SIGKILL) };
        }
        assert!(reaped, "llama-server survived parent SIGKILL beyond 5s");
    }
}
