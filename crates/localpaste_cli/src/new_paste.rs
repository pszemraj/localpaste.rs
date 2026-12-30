//! Create a paste without losing consumed stdin when submission fails.

use super::discovery::{api_url, request_error, send, Connection};
use super::output::{ensure_success, paste_id_and_name};
use std::fs::File;
use std::io::{self, Read, Write};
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
    let mut recovery = None;
    let mut stdin = Vec::new();
    let result = async {
        let file_content;
        let content = match file {
            Some(path) => {
                file_content = std::fs::read_to_string(&path)
                    .map_err(|err| format!("Could not read {} as UTF-8: {err}", path.display()))?;
                file_content.as_str()
            }
            None => {
                // The request needs the entire body in memory. Keep the original bytes so
                // recovery write errors cannot truncate an in-flight submission.
                let captured = io::stdin().lock().read_to_end(&mut stdin);
                if !stdin.is_empty() {
                    recovery = Some(stage_input(recovery_dir, |file| file.write_all(&stdin)));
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
        submit(connect()?, content, name, json, timing).await
    }
    .await;

    let output = match result {
        Ok(output) => {
            // The server acknowledged creation. Remove the staging copy even if stdout is closed.
            drop(recovery);
            output
        }
        Err(message) => {
            let recovery_hint = recovery.map_or_else(String::new, |staged| {
                let fallback = recovery_dir.is_none().then(std::env::home_dir).flatten();
                retain_input(staged, &stdin, fallback.as_deref())
            });
            return Err(format!("New failed: {message}{recovery_hint}").into());
        }
    };
    writeln!(io::stdout(), "{output}")?;
    Ok(())
}

/// Write a complete private recovery file or remove the incomplete file on error.
fn stage_input(
    directory: Option<&Path>,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".lpaste-stdin-");
    let mut staged = match directory {
        Some(directory) => builder.tempfile_in(directory)?,
        None => builder.tempfile()?,
    };
    write(staged.as_file_mut())?;
    Ok(staged)
}

/// Keep the original capture in a private file after an unconfirmed submission.
fn retain_input(
    staged: io::Result<NamedTempFile>,
    bytes: &[u8],
    fallback: Option<&Path>,
) -> String {
    match staged.and_then(keep_input) {
        Ok(path) => format!("\nCaptured stdin kept at {}", path.display()),
        Err(err) => {
            let reason = if let Some(directory) = fallback {
                match stage_input(Some(directory), |file| file.write_all(bytes))
                    .and_then(keep_input)
                {
                    Ok(path) => return format!("\nCaptured stdin kept at {}", path.display()),
                    Err(fallback_err) => {
                        format!("{err}. Home directory fallback failed: {fallback_err}")
                    }
                }
            } else {
                err.to_string()
            };
            format!("\nCould not keep stdin: {reason}. Use --recovery-dir on a writable volume or save the input to a file before retrying.")
        }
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
) -> Result<String, String> {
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
    if json {
        serde_json::to_string_pretty(&paste)
            .map_err(|err| format!("Could not format response: {err}"))
    } else {
        Ok(format!("Created: {name} ({id})"))
    }
}

#[cfg(test)]
mod tests {
    use super::{retain_input, stage_input};
    use std::io::{self, Write};
    use std::path::Path;

    #[test]
    fn recovery_after_a_full_disk_preserves_the_complete_capture() {
        let primary = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let bytes = b"prefix\r\nmore text and a raw byte \xFF";
        let staged = stage_input(Some(primary.path()), |file| {
            file.write_all(&bytes[..8])?;
            Err(io::Error::from(io::ErrorKind::StorageFull))
        });
        assert!(std::fs::read_dir(primary.path()).unwrap().next().is_none());

        let hint = retain_input(staged, bytes, Some(fallback.path()));
        let saved = Path::new(hint.strip_prefix("\nCaptured stdin kept at ").unwrap());
        assert!(saved.starts_with(fallback.path()));
        assert_eq!(std::fs::read(saved).unwrap(), bytes);
    }
}
