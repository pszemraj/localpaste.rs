//! Checks the hard-reset HTTP method and exit status through the CLI binary.

use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Respond to one request and return its method and path for assertion.
fn serve_reset_request(listener: TcpListener) -> String {
    listener.set_nonblocking(true).expect("set nonblocking");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("accept reset request: {error}"),
        }
    };
    stream.set_nonblocking(false).expect("set blocking");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    let mut request = BufReader::new(&mut stream);
    let mut request_line = String::new();
    request.read_line(&mut request_line).expect("read request");
    loop {
        let mut header = String::new();
        let len = request.read_line(&mut header).expect("read request header");
        if len == 0 || header == "\r\n" {
            break;
        }
    }
    let body = if request_line.starts_with("GET ") {
        r#"{"snapshots_to_remove":2}"#
    } else {
        r#"{"id":"abc","content":"restored body"}"#
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("write reset response");
    request_line
}

#[test]
fn hard_reset_previews_with_status_two_until_confirmed() {
    let temp = tempfile::tempdir().expect("isolate CLI store path");
    for (args, stdout_closed, method, status) in [
        (&[][..], false, "GET", 2),
        (&["--json"][..], false, "GET", 2),
        (&[][..], true, "GET", 2),
        (&["--json"][..], true, "GET", 2),
        (&["--yes"][..], false, "POST", 0),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test API");
        let port = listener.local_addr().expect("test API address").port();
        let server = thread::spawn(move || serve_reset_request(listener));
        let mut command = Command::new(env!("CARGO_BIN_EXE_lpaste"));
        command
            .env("DB_PATH", temp.path())
            .env("PORT", port.to_string())
            .env("LP_SERVER", format!("http://127.0.0.1:{port}"))
            .env("NO_PROXY", "127.0.0.1")
            .args(["--timeout", "5", "reset-hard", "abc", "123"])
            .args(args);
        if stdout_closed {
            let (reader, writer) = io::pipe().expect("create stdout pipe");
            drop(reader);
            command.stdout(Stdio::from(writer));
        }

        let output = command.output().expect("run reset command");
        assert_eq!(
            server.join().expect("test API worker").trim_end(),
            format!("{method} /api/paste/abc/versions/123/reset-hard HTTP/1.1")
        );
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.status.code(),
            Some(status),
            "{args:?}, closed={stdout_closed}"
        );
        if stdout_closed {
            continue;
        }
        let stdout = String::from_utf8(output.stdout).expect("UTF-8 reset output");
        if args == ["--json"] {
            let json: serde_json::Value = serde_json::from_str(&stdout).expect("preview JSON");
            assert_eq!(json["snapshots_to_remove"], 2);
            assert_eq!(json["requires_yes"], true);
        } else if method == "GET" {
            assert!(stdout.contains("would remove 2 snapshots"), "{stdout}");
            assert!(stdout.contains("Rerun with --yes to apply"), "{stdout}");
        } else {
            assert_eq!(stdout.trim_end(), "Reset paste abc to version 123.");
        }
    }
}
