//! Create a paste without losing consumed stdin when submission fails.

use super::discovery::{api_url, request_error, send, Connection};
use super::output::{ensure_success, paste_id_and_name};
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;
use std::time::Instant;
use tempfile::NamedTempFile;

/// Create a paste from a UTF-8 file or a recoverable copy of stdin.
///
/// # Arguments
/// - `file`: File to read, or `None` to capture stdin.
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
    name: Option<String>,
    json: bool,
    timing: bool,
    connect: impl FnOnce() -> Result<Connection, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut recovery = None;
    let result = async {
        let content = match file {
            Some(path) => std::fs::read_to_string(&path)
                .map_err(|err| format!("Could not read {} as UTF-8: {err}", path.display()))?,
            None => {
                // Create a private file before consuming any input. It also preserves non-UTF-8 bytes.
                let staged = recovery.insert(
                    tempfile::Builder::new()
                        .prefix("lpaste-stdin-")
                        .tempfile()
                        .map_err(|err| format!("Could not stage stdin: {err}"))?,
                );
                io::copy(&mut io::stdin().lock(), staged.as_file_mut())
                    .map_err(|err| format!("Could not capture all of stdin: {err}"))?;
                staged
                    .as_file_mut()
                    .rewind()
                    .map_err(|err| format!("Could not rewind captured stdin: {err}"))?;
                let mut content = String::new();
                staged
                    .as_file_mut()
                    .read_to_string(&mut content)
                    .map_err(|err| format!("Could not read captured stdin as UTF-8: {err}"))?;
                content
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
            let recovery_hint = recovery.map_or_else(String::new, keep_input);
            return Err(format!("New failed: {message}{recovery_hint}").into());
        }
    };
    writeln!(io::stdout(), "{output}")?;
    Ok(())
}

/// Retain the captured bytes and report the recovery location without echoing the content.
fn keep_input(staged: NamedTempFile) -> String {
    match staged.keep() {
        Ok((_, path)) => format!("\nCaptured stdin kept at {}", path.display()),
        Err(err) => format!("\nCould not keep the captured stdin file: {}", err.error),
    }
}

/// Submit text and require a success response with the new paste's identity.
///
/// # Errors
/// Returns the failure to confirm creation so the caller can retain stdin.
async fn submit(
    connection: Connection,
    content: String,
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
