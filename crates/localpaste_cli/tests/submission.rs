//! Exercise paste creation, listing, and deletion through the CLI binary.

use serde_json::Value;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const BODY: &[u8] = "capture 😀\r\nwith exact bytes\n".as_bytes();
const CREATED: &str = r#"{"id":"100","name":"capture"}"#;

fn command(root: &Path, server: Option<&str>) -> Command {
    command_with_timeout(root, server, "3")
}

fn command_with_timeout(root: &Path, server: Option<&str>, timeout: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lpaste"));
    command
        .env("DB_PATH", root)
        .env("PORT", "0")
        .env("TMPDIR", root)
        .env("TMP", root)
        .env("TEMP", root)
        .env_remove("LP_SERVER")
        .args(["--timeout", timeout]);
    if let Some(server) = server {
        command.env("LP_SERVER", server);
    }
    command
}

fn piped(mut command: Command, bytes: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn CLI");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(bytes)
        .expect("pipe input");
    child.wait_with_output().expect("wait for CLI")
}

fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test API");
    let url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    (listener, url)
}

fn accept(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                return stream;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => panic!("accept CLI request: {err}"),
        }
    }
}

fn request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut reader = BufReader::new(stream);
    let mut target = String::new();
    reader.read_line(&mut target).unwrap();
    let mut len = 0;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                len = value.trim().parse().unwrap();
            }
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    (target.trim_end().to_owned(), body)
}

fn respond(stream: &mut TcpStream, status: &str, extra_headers: &str, body: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn assert_recovery(output: &Output, expected: &[u8], root: &Path) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = std::str::from_utf8(&output.stderr).expect("CLI stderr is text");
    let recovery = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Captured stdin kept at "))
        .unwrap_or_else(|| panic!("missing recovery path: {stderr}"));
    let recovery = Path::new(recovery);
    assert!(recovery.starts_with(root), "{}", recovery.display());
    assert_eq!(
        std::fs::read(recovery).expect("read recovery bytes"),
        expected
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(recovery.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    assert!(!stderr.contains("capture 😀"));
    std::fs::remove_file(recovery).unwrap();
}

#[test]
fn discovery_rejects_a_stale_address_and_writes_only_to_the_selected_store() {
    use localpaste_core::env::{env_lock, EnvGuard};
    use localpaste_server::{AppState, Config, Database, EmbeddedServer};

    let root = tempfile::tempdir().unwrap();
    let stale = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let alias = root.path().join("alias");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path(), &alias).unwrap();
    #[cfg(unix)]
    let configured = alias.as_path();
    #[cfg(not(unix))]
    let configured = root.path();
    let config = Config {
        db_path: configured.to_str().unwrap().into(),
        port: 0,
        max_paste_size: 1024,
        auto_save_interval: 500,
        auto_backup: false,
        search_case_sensitive: false,
    };
    let db = Database::new(&config.db_path).unwrap();
    let observer = db.share().unwrap();
    #[cfg(unix)]
    {
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(stale.path(), &alias).unwrap();
    }
    let server = {
        let _lock = env_lock().lock().unwrap();
        let _bind = EnvGuard::remove("BIND");
        EmbeddedServer::start(AppState::new(config, db), false).unwrap()
    };
    let address = format!("http://{}", server.addr());
    let discovery = localpaste_core::API_ADDR_FILE_NAME;
    assert_eq!(
        std::fs::read_to_string(root.path().join(discovery)).unwrap(),
        address
    );
    assert!(!stale.path().join(discovery).exists());
    std::fs::write(
        stale.path().join(localpaste_core::API_ADDR_FILE_NAME),
        &address,
    )
    .unwrap();
    let create = |dir, explicit| {
        let mut cmd = command(dir, explicit);
        cmd.args(["--json", "new"]);
        piped(cmd, BODY)
    };
    let rejected = create(stale.path(), None);
    assert_recovery(&rejected, BODY, stale.path());
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("No verified LocalPaste GUI endpoint")
    );
    assert!(observer.pastes.list_meta(1, None).unwrap().is_empty());

    let stored_rows = [
        create(root.path(), None),
        create(stale.path(), Some(&address)),
    ];
    drop(server);
    assert!(!root.path().join(discovery).exists());
    assert_eq!(
        std::fs::read_to_string(stale.path().join(discovery)).unwrap(),
        address
    );
    drop(observer);
    let reopened = Database::new(root.path().to_str().unwrap()).unwrap();
    assert_eq!(reopened.pastes.list_meta(3, None).unwrap().len(), 2);
    for output in stored_rows {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let paste: Value = serde_json::from_slice(&output.stdout).unwrap();
        let stored = reopened
            .pastes
            .get(paste["id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(stored.content.as_bytes(), BODY);
    }
}

#[test]
fn stdin_failure_keeps_exact_bytes_and_empty_input_makes_no_request() {
    let root = tempfile::tempdir().expect("isolate paste recovery");
    let (inactive, url) = listener();
    drop(inactive);
    for (server, bytes, diagnostic) in [
        (Some(url.as_str()), BODY, "Could not connect"),
        (Some(url.as_str()), b"invalid\xff\r\n".as_slice(), "UTF-8"),
        (None, BODY, "No verified LocalPaste GUI endpoint"),
    ] {
        let mut cmd = command(root.path(), server);
        cmd.arg("new");
        let output = piped(cmd, bytes);
        assert_recovery(&output, bytes, root.path());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(diagnostic), "{stderr}");
    }

    let (api, url) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(&api);
        let (target, body) = request(&mut stream);
        assert_eq!(target, "POST /api/paste HTTP/1.1");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["content"],
            std::str::from_utf8(BODY).unwrap()
        );
        respond(
            &mut stream,
            "400 Bad Request",
            "",
            r#"{"error":"Paste too large"}"#,
        );
    });
    let mut cmd = command(root.path(), Some(&url));
    cmd.arg("new");
    assert_recovery(&piped(cmd, BODY), BODY, root.path());
    server.join().unwrap();

    let (unused, url) = listener();
    let mut cmd = command(root.path(), Some(&url));
    cmd.arg("new");
    let empty = piped(cmd, b"");
    assert_eq!(empty.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&empty.stderr).contains("Input is empty"));
    assert_eq!(
        unused.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn stdin_submission_does_not_depend_on_the_system_temp_directory() {
    let root = tempfile::tempdir().expect("isolate input recovery");
    let bad_temp = root.path().join("missing-temp");
    let (api, url) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(&api);
        let (target, body) = request(&mut stream);
        assert_eq!(target, "POST /api/paste HTTP/1.1");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["content"],
            std::str::from_utf8(BODY).unwrap()
        );
        respond(&mut stream, "200 OK", "", CREATED);
    });
    let mut cmd = command(root.path(), Some(&url));
    cmd.env("TMPDIR", &bad_temp)
        .env("TMP", &bad_temp)
        .env("TEMP", &bad_temp)
        .arg("new");
    let output = piped(cmd, BODY);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();

    let (inactive, url) = listener();
    drop(inactive);
    let mut cmd = command(root.path(), Some(&url));
    cmd.env("TMPDIR", &bad_temp)
        .env("TMP", &bad_temp)
        .env("TEMP", &bad_temp)
        .args(["new", "--recovery-dir"])
        .arg(root.path());
    assert_recovery(&piped(cmd, BODY), BODY, root.path());

    let mut cmd = command(root.path(), Some(&url));
    cmd.args(["new", "--recovery-dir"]).arg(&bad_temp);
    assert_recovery(&piped(cmd, BODY), BODY, root.path());
}

#[cfg(unix)]
#[test]
fn interrupted_submission_reports_the_recovery_path() {
    let root = tempfile::tempdir().unwrap();
    let (api, url) = listener();
    let mut child = command(root.path(), Some(&url))
        .arg("new")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(BODY).unwrap();
    let mut stream = accept(&api);
    assert_eq!(request(&mut stream).0, "POST /api/paste HTTP/1.1");
    assert!(Command::new("kill")
        .arg("-INT")
        .arg(child.id().to_string())
        .status()
        .unwrap()
        .success());
    let output = child.wait_with_output().unwrap();
    assert_recovery(&output, BODY, root.path());
    assert!(String::from_utf8_lossy(&output.stderr).contains("interrupted"));
}

#[test]
fn failed_creation_output_reports_the_confirmed_id() {
    let root = tempfile::tempdir().unwrap();
    let (api, url) = listener();
    let server = thread::spawn(move || {
        let mut stream = accept(&api);
        assert_eq!(request(&mut stream).0, "POST /api/paste HTTP/1.1");
        respond(&mut stream, "200 OK", "", CREATED);
    });
    let mut child = command(root.path(), Some(&url))
        .args(["--json", "new"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    child.stdin.take().unwrap().write_all(BODY).unwrap();
    let output = child.wait_with_output().unwrap();
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Created paste 100"), "{stderr}");
    assert!(stderr.contains("stdout"), "{stderr}");
    assert!(!stderr.contains("capture"));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn stdin_recovery_and_cleanup_require_the_original_spool() {
    let fallback = tempfile::tempdir().expect("isolate home directory fallback");
    let unrelated = Some(b"unrelated file".as_slice());
    for (replacement, created, explicit) in [
        (None, false, false),
        (None, false, true),
        (unrelated, false, false),
        (unrelated, true, false),
    ] {
        let root = tempfile::tempdir().expect("isolate original spool");
        let spool_dir = root.path().to_path_buf();
        let (api, url) = listener();
        let server = thread::spawn(move || {
            let mut stream = accept(&api);
            assert_eq!(request(&mut stream).0, "POST /api/paste HTTP/1.1");
            let spool = std::fs::read_dir(&spool_dir)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            assert_eq!(std::fs::read(&spool).unwrap(), BODY);
            std::fs::remove_file(&spool).unwrap();
            if let Some(bytes) = replacement {
                std::fs::write(&spool, bytes).unwrap();
            }
            if created {
                respond(&mut stream, "200 OK", "", CREATED);
            } else {
                respond(&mut stream, "400 Bad Request", "", r#"{"error":"refused"}"#);
            }
            spool
        });
        let mut cmd = command(root.path(), Some(&url));
        cmd.env("HOME", fallback.path()).arg("new");
        if explicit {
            cmd.arg("--recovery-dir").arg(root.path());
        }
        let output = piped(cmd, BODY);
        let spool = server.join().unwrap();
        if created {
            assert!(output.status.success());
        } else {
            let destination = if explicit {
                root.path()
            } else {
                fallback.path()
            };
            assert_recovery(&output, BODY, destination);
        }
        if let Some(bytes) = replacement {
            assert_eq!(std::fs::read(spool).unwrap(), bytes);
        } else {
            assert!(!spool.exists());
        }
    }
}

#[test]
fn creation_uses_direct_connection_and_refuses_redirects() {
    let root = tempfile::tempdir().expect("isolate CLI store path");
    let (proxy, proxy_url) = listener();
    let (api, url) = listener();
    let redirect = proxy_url.clone();
    let server = thread::spawn(move || {
        for (status, headers, response) in [
            ("200 OK", String::new(), CREATED),
            (
                "307 Temporary Redirect",
                format!("Location: {redirect}\r\n"),
                "",
            ),
        ] {
            let mut stream = accept(&api);
            let (target, body) = request(&mut stream);
            assert_eq!(target, "POST /api/paste HTTP/1.1");
            let payload: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(payload["content"], std::str::from_utf8(BODY).unwrap());
            respond(&mut stream, status, &headers, response);
        }
    });
    for successful in [true, false] {
        let mut cmd = command(root.path(), Some(&url));
        cmd.env("http_proxy", &proxy_url)
            .env("HTTP_PROXY", &proxy_url)
            .env("all_proxy", &proxy_url)
            .env("ALL_PROXY", &proxy_url)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .arg("new");
        let output = piped(cmd, BODY);
        assert_eq!(
            proxy.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        if successful {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        } else {
            assert_recovery(&output, BODY, root.path());
        }
    }
    server.join().unwrap();
}

#[test]
fn request_and_body_timeouts_identify_the_timeout() {
    let root = tempfile::tempdir().expect("isolate CLI store path");
    for partial_response in [
        "",
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 4\r\n\r\n[",
    ] {
        let (api, url) = listener();
        let server = thread::spawn(move || {
            let mut stream = accept(&api);
            let (target, _) = request(&mut stream);
            assert_eq!(target, "GET /api/pastes/meta?limit=10 HTTP/1.1");
            stream.write_all(partial_response.as_bytes()).unwrap();
            // Wait for the requester to close the stream when its deadline expires.
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
        let result = command_with_timeout(root.path(), Some(&url), "1")
            .arg("list")
            .output()
            .expect("run CLI with one-second timeout");
        assert_eq!(result.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("request timed out"), "{stderr}");
        server.join().unwrap();
    }
}

#[test]
fn list_all_follows_cursors_and_delete_requires_confirmation() {
    let root = tempfile::tempdir().expect("isolate CLI store path");
    let (api, url) = listener();
    let result = command(root.path(), Some(&url))
        .args(["delete", "100"])
        .output()
        .expect("run unconfirmed delete");
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("--yes"));
    assert_eq!(api.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);

    let server = thread::spawn(move || {
        for (expected, headers, body) in [
            (
                "GET /api/pastes/meta?limit=100 HTTP/1.1",
                "X-LocalPaste-List-Pagination: cursor-v1\r\nX-LocalPaste-Next-Cursor: 1:100\r\n",
                r#"[{"id":"100","name":"one"}]"#,
            ),
            (
                "GET /api/pastes/meta?limit=100&cursor=1%3A100 HTTP/1.1",
                "X-LocalPaste-List-Pagination: cursor-v1\r\n",
                r#"[{"id":"200","name":"two"}]"#,
            ),
            ("DELETE /api/paste/100 HTTP/1.1", "", r#"{"success":true}"#),
        ] {
            let mut stream = accept(&api);
            assert_eq!(request(&mut stream).0, expected);
            respond(&mut stream, "200 OK", headers, body);
        }
    });
    let result = command(root.path(), Some(&url))
        .args(["--json", "list", "--all"])
        .output()
        .expect("list all pages");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let payload: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        payload,
        serde_json::json!([{"id":"100","name":"one"},{"id":"200","name":"two"}])
    );

    let result = command(root.path(), Some(&url))
        .args(["delete", "100", "--yes"])
        .output()
        .expect("run confirmed delete");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    server.join().unwrap();
}

#[test]
fn list_all_rejects_a_legacy_page_without_printing_partial_results() {
    let root = tempfile::tempdir().expect("isolate CLI store path");
    let (api, url) = listener();
    let server = thread::spawn(move || {
        let page = serde_json::to_string(
            &(0..100)
                .map(|i| serde_json::json!({"id": i.to_string(), "name": format!("paste {i}")}))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        for _ in 0..2 {
            let mut stream = accept(&api);
            assert_eq!(
                request(&mut stream).0,
                "GET /api/pastes/meta?limit=100 HTTP/1.1"
            );
            respond(&mut stream, "200 OK", "", &page);
        }
    });
    let export = command(root.path(), Some(&url))
        .args(["--json", "list", "--all"])
        .output()
        .expect("request legacy export");
    assert_eq!(export.status.code(), Some(1));
    assert!(export.stdout.is_empty());
    assert!(String::from_utf8_lossy(&export.stderr).contains("Upgrade the server"));
    let limited = command(root.path(), Some(&url))
        .args(["--json", "list", "--limit", "100"])
        .output()
        .expect("request a limited legacy list");
    assert!(limited.status.success());
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&limited.stdout)
            .unwrap()
            .len(),
        100
    );
    server.join().unwrap();
}
