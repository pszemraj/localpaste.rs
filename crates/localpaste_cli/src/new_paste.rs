//! Create a paste without losing consumed stdin when submission fails.

use super::discovery::{api_url, request_error, send, Connection};
use super::output::{ensure_success, paste_id_and_name};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tempfile::NamedTempFile;

/// Create a paste from a UTF-8 file or a recoverable copy of stdin.
///
/// # Arguments
/// - `file`: File to read, or `None` to capture stdin.
/// - `recovery_dir`: Explicit directory for the stdin recovery file.
/// - `name`: User-supplied paste name, if any.
/// - `json`: Whether to print the JSON response.
/// - `timing`: Whether to print request timing.
/// - `connect`: Resolve the client only after input has been captured.
///
/// # Returns
/// `Ok(())` after confirmed creation and successful output.
///
/// # Errors
/// Returns an error for unreadable or empty input, an unconfirmed creation, or an output failure.
pub(super) async fn create(
    file: Option<PathBuf>,
    recovery_dir: Option<&Path>,
    name: Option<String>,
    json: bool,
    timing: bool,
    connect: impl FnOnce() -> Result<Connection, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut stdin = Vec::new();
    let mut recovery = None;
    let result = async {
        let file_content;
        let content = match file {
            Some(path) => {
                file_content = std::fs::read_to_string(&path)
                    .map_err(|err| format!("Could not read {} as UTF-8: {err}", path.display()))?;
                file_content.as_str()
            }
            None => {
                let mut capture = Capture {
                    bytes: &mut stdin,
                    staged: open_recovery_file(recovery_dir),
                };
                let captured = io::copy(&mut io::stdin().lock(), &mut capture);
                let staged = capture.staged;
                if !stdin.is_empty() {
                    recovery = Some(staged);
                }
                captured.map_err(|err| format!("Could not capture all of stdin: {err}"))?;
                std::str::from_utf8(&stdin)
                    .map_err(|err| format!("Could not read captured stdin as UTF-8: {err}"))?
            }
        };
        if content.is_empty() {
            recovery = None;
            return Err("Input is empty.".to_string());
        }
        // Install the signal listener before starting discovery. Dropping an
        // in-flight POST cannot tell us whether the server already committed.
        tokio::select! {
            biased;
            Ok(()) = tokio::signal::ctrl_c() => Err(
                "Submission interrupted. Check lpaste list --all before retrying.".into()
            ),
            result = async { submit(connect()?, content, name, json, timing).await } => result,
        }
    }
    .await;

    // A temp cleaner may unlink the spool during capture or the HTTP request.
    // Check before either reporting the path or removing it on success.
    #[cfg(unix)]
    if let Some(Ok(file)) = &mut recovery {
        if let Err(error) = file.reopen() {
            file.disable_cleanup(true);
            recovery = Some(Err(error));
        }
    }

    let (id, output) = match result {
        Ok(output) => {
            // The server acknowledged creation. Remove the staging copy even if stdout is closed.
            drop(recovery);
            output
        }
        Err(message) => {
            let recovery_hint = recovery.map_or_else(String::new, |staged| {
                let home = std::env::home_dir();
                let temp = recovery_dir.map(|_| std::env::temp_dir());
                retain_input(
                    staged,
                    &stdin,
                    [recovery_dir, temp.as_deref(), home.as_deref()]
                        .into_iter()
                        .flatten(),
                )
            });
            return Err(format!("New failed: {message}{recovery_hint}").into());
        }
    };
    // A caller retrying a failed pipeline must know the write already committed.
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{output}")
        .and_then(|()| stdout.flush())
        .map_err(|err| {
            format!("Created paste {id}, but could not write the result to stdout: {err}")
        })?;
    Ok(())
}

/// Stage each chunk before reading more of a pipe. The request needs the
/// complete body in memory even if recovery storage fills up mid-stream.
struct Capture<'a> {
    bytes: &'a mut Vec<u8>,
    staged: io::Result<NamedTempFile>,
}

impl Write for Capture<'_> {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        if let Ok(file) = &mut self.staged {
            if let Err(error) = file.write_all(chunk) {
                self.staged = Err(error);
            }
        }
        self.bytes.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Create the private spool before consuming any input.
fn open_recovery_file(directory: Option<&Path>) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".lpaste-stdin-");
    match directory {
        Some(directory) => builder.tempfile_in(directory),
        None => builder.tempfile(),
    }
}

/// Keep the original capture in a private file after an unconfirmed submission.
fn retain_input<'a>(
    staged: io::Result<NamedTempFile>,
    bytes: &[u8],
    fallbacks: impl IntoIterator<Item = &'a Path>,
) -> String {
    let mut result = staged.and_then(keep_input);
    for directory in fallbacks {
        if result.is_ok() {
            break;
        }
        result = open_recovery_file(Some(directory)).and_then(|mut file| {
            file.write_all(bytes)?;
            keep_input(file)
        });
    }
    match result {
        Ok(path) => format!("\nCaptured stdin kept at {}", path.display()),
        Err(reason) => format!("\nCould not keep stdin: {reason}. Use --recovery-dir on a writable volume or save the input to a file before retrying."),
    }
}

/// Retain the captured bytes and report the recovery location without echoing the content.
fn keep_input(staged: NamedTempFile) -> io::Result<PathBuf> {
    staged.keep().map(|(_, path)| path).map_err(|err| err.error)
}

/// Submit text and require a success response with the new paste's identity.
///
/// # Errors
/// Returns the failure to confirm creation so the caller can retain stdin.
async fn submit(
    connection: Connection,
    content: &str,
    name: Option<String>,
    json: bool,
    timing: bool,
) -> Result<(String, String), String> {
    let Connection {
        client,
        server,
        source,
    } = connection;
    let endpoint = api_url(&server, &["api", "paste"])?;
    let mut body = serde_json::json!({ "content": content });
    if let Some(name) = name {
        body["name"] = name.into();
    }
    let request_start = Instant::now();
    let res = send(client.post(endpoint).json(&body), source, &server).await?;
    let request_elapsed = request_start.elapsed();
    let res = ensure_success(res).await?;

    let parse_start = Instant::now();
    let paste = res.json().await.map_err(request_error)?;
    super::log_timing_parts(timing, "new", request_elapsed, Some(parse_start.elapsed()));
    let (id, name) = paste_id_and_name(&paste).ok_or("response missing 'id' or 'name' field")?;
    let output = if json {
        serde_json::to_string_pretty(&paste)
            .map_err(|err| format!("Created paste {id}, but could not format the result: {err}"))?
    } else {
        format!("Created: {name} ({id})")
    };
    Ok((id.to_owned(), output))
}

#[cfg(test)]
mod tests {
    use super::{open_recovery_file, retain_input, Capture};
    use std::io::{self, Write};
    use std::path::Path;

    #[test]
    fn recovery_after_a_full_disk_preserves_the_complete_capture() {
        let primary = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let bytes = b"prefix\r\nmore text and a raw byte \xFF";
        let mut input = Vec::new();
        let mut capture = Capture {
            bytes: &mut input,
            staged: open_recovery_file(Some(primary.path())),
        };
        capture.write_all(&bytes[..8]).unwrap();
        // While the writer still holds its pipe open, interruption must leave
        // the already-consumed prefix on disk.
        assert_eq!(
            std::fs::read(capture.staged.as_ref().unwrap().path()).unwrap(),
            &bytes[..8]
        );
        capture.staged = Err(io::Error::from(io::ErrorKind::StorageFull));
        capture.write_all(&bytes[8..]).unwrap();
        assert!(std::fs::read_dir(primary.path()).unwrap().next().is_none());

        let hint = retain_input(capture.staged, &input, Some(fallback.path()));
        let saved = Path::new(hint.strip_prefix("\nCaptured stdin kept at ").unwrap());
        assert!(saved.starts_with(fallback.path()));
        assert_eq!(std::fs::read(saved).unwrap(), bytes);
    }
}
