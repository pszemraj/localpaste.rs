//! Native rewrite library entry point.
//!
//! Exposes a `run` helper so the workspace root can launch the native UI
//! without duplicating initialization logic.

mod app;
/// Backend worker + protocol types used by the GUI and headless tests.
pub mod backend;
mod lock_owner;
mod text_search;

use app::LocalPasteApp;
use eframe::egui;
use localpaste_core::config::env_flag_enabled;
use localpaste_core::env::remove_env_var;
use std::path::{Path, PathBuf};
use tracing_subscriber::EnvFilter;

const DESKTOP_ICON_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/icons/desktop_icon.png"
));
#[cfg(any(target_os = "linux", target_os = "windows", test))]
const APP_ID: &str = "io.github.pszemraj.localpaste";
#[cfg(any(target_os = "linux", test))]
const LINUX_MANAGED_MARKER: &str = "X-LocalPaste-Managed=true";

fn suppress_vulkan_loader_debug() {
    if env_flag_enabled("LOCALPASTE_KEEP_VK_DEBUG") {
        return;
    }
    remove_env_var("VK_LOADER_DEBUG");
}

fn resolve_log_file_path() -> Option<PathBuf> {
    let raw = std::env::var("LOCALPASTE_LOG_FILE").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

fn open_log_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn init_tracing() {
    let env_filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new("localpaste=warn,localpaste_gui=info"))
        .unwrap();

    if let Some(path) = resolve_log_file_path() {
        match open_log_file(path.as_path()) {
            Ok(log_file) => {
                let make_writer = move || -> Box<dyn std::io::Write + Send> {
                    match log_file.try_clone() {
                        Ok(file) => Box::new(file),
                        Err(_) => Box::new(std::io::stderr()),
                    }
                };
                tracing_subscriber::fmt()
                    .with_env_filter(env_filter)
                    .with_target(false)
                    .compact()
                    .with_writer(make_writer)
                    .init();
                return;
            }
            Err(err) => {
                eprintln!(
                    "failed to open LOCALPASTE_LOG_FILE ({}): {}; using stderr logging",
                    path.display(),
                    err
                );
            }
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(false)
        .compact()
        .init();
}

fn load_desktop_icon() -> Option<egui::IconData> {
    match eframe::icon_data::from_png_bytes(DESKTOP_ICON_PNG) {
        Ok(icon) => Some(icon),
        Err(err) => {
            tracing::warn!("failed to decode desktop icon PNG: {}", err);
            None
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_data_home() -> Option<PathBuf> {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")),
    }
}

#[cfg(target_os = "linux")]
fn write_if_different(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    match std::fs::read(path) {
        Ok(existing) if existing == contents => Ok(()),
        Ok(_) | Err(_) => std::fs::write(path, contents),
    }
}

#[cfg(target_os = "linux")]
fn desktop_exec_value(exe_path: &Path) -> String {
    let escaped = exe_path
        .as_os_str()
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{}\"", escaped)
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry_is_managed(contents: &str) -> bool {
    contents
        .lines()
        .any(|line| line.trim() == LINUX_MANAGED_MARKER)
}

#[cfg(any(target_os = "linux", test))]
fn target_build_profile_index(path: &Path) -> Option<usize> {
    let components: Vec<_> = path.components().collect();
    components
        .windows(2)
        .position(|window| {
            window[0].as_os_str() == "target"
                && (window[1].as_os_str() == "debug" || window[1].as_os_str() == "release")
        })
        .map(|idx| idx + 1)
}

#[cfg(any(target_os = "linux", test))]
fn has_target_build_segment(path: &Path) -> bool {
    target_build_profile_index(path).is_some()
}

#[cfg(any(target_os = "linux", test))]
fn is_target_deps_binary(path: &Path) -> bool {
    let components: Vec<_> = path.components().collect();
    target_build_profile_index(path)
        .and_then(|profile_index| components.get(profile_index.saturating_add(1)))
        .is_some_and(|component| component.as_os_str() == "deps")
}

#[cfg(any(target_os = "linux", test))]
fn linux_dev_desktop_entry_allowed(exe_path: &Path) -> bool {
    // Dev launches from workspace `target/{debug,release}` should still receive a
    // managed user-level desktop entry so the Wayland app_id can resolve to the
    // correct icon. Only skip the hashed `deps/` helper binaries.
    has_target_build_segment(exe_path) && !is_target_deps_binary(exe_path)
}

#[cfg(any(target_os = "linux", test))]
fn linux_force_desktop_entry_write_enabled() -> bool {
    std::env::var("LOCALPASTE_LINUX_DESKTOP_ENTRY")
        .ok()
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("force"))
}

#[cfg(any(target_os = "linux", test))]
fn linux_desktop_entry_write_disabled() -> bool {
    std::env::var("LOCALPASTE_LINUX_DESKTOP_ENTRY")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off" | "skip" | "disable" | "disabled"
            )
        })
}

#[cfg(any(target_os = "linux", test))]
fn linux_exe_path_looks_stable_with_home(exe_path: &Path, home: Option<&Path>) -> bool {
    if has_target_build_segment(exe_path) {
        return false;
    }

    if ["/usr/bin", "/usr/local/bin", "/opt", "/nix/store"]
        .iter()
        .any(|prefix| exe_path.starts_with(prefix))
    {
        return true;
    }

    home.is_some_and(|home| {
        exe_path.starts_with(home.join(".cargo/bin"))
            || exe_path.starts_with(home.join(".local/bin"))
    })
}

#[cfg(target_os = "linux")]
fn linux_exe_path_looks_stable(exe_path: &Path) -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    linux_exe_path_looks_stable_with_home(exe_path, home.as_deref())
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinuxDesktopEntryDecision {
    WriteManagedEntry,
    SkipTransientExecutable,
    SkipSystemDesktopOverride,
    SkipUnmanagedUserEntry,
}

#[cfg(any(target_os = "linux", test))]
fn decide_linux_desktop_entry_write(
    exe_path_is_stable: bool,
    user_desktop_entry_contents: Option<&str>,
    system_desktop_entry_exists: bool,
) -> LinuxDesktopEntryDecision {
    if !exe_path_is_stable {
        return LinuxDesktopEntryDecision::SkipTransientExecutable;
    }

    if user_desktop_entry_contents.is_none() && system_desktop_entry_exists {
        return LinuxDesktopEntryDecision::SkipSystemDesktopOverride;
    }

    if let Some(contents) = user_desktop_entry_contents {
        if !desktop_entry_is_managed(contents) {
            return LinuxDesktopEntryDecision::SkipUnmanagedUserEntry;
        }
    }

    LinuxDesktopEntryDecision::WriteManagedEntry
}

#[cfg(target_os = "linux")]
fn linux_system_desktop_entry_exists() -> bool {
    ["/usr/share/applications", "/usr/local/share/applications"]
        .iter()
        .any(|root| Path::new(root).join(format!("{APP_ID}.desktop")).is_file())
}

#[cfg(target_os = "linux")]
fn ensure_linux_desktop_integration() -> std::io::Result<()> {
    // AppImage/packaged launches already carry desktop integration.
    if std::env::var_os("APPIMAGE").is_some() || linux_desktop_entry_write_disabled() {
        return Ok(());
    }

    let data_home = linux_data_home().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "failed to resolve Linux data home",
        )
    })?;
    let exe_path = std::env::current_exe()?;

    let icon_dir = data_home.join("icons/hicolor/256x256/apps");
    std::fs::create_dir_all(&icon_dir)?;
    let icon_path = icon_dir.join(format!("{APP_ID}.png"));
    write_if_different(icon_path.as_path(), DESKTOP_ICON_PNG)?;

    let app_dir = data_home.join("applications");
    std::fs::create_dir_all(&app_dir)?;
    let desktop_path = app_dir.join(format!("{APP_ID}.desktop"));
    let user_desktop_entry_contents = if desktop_path.exists() {
        Some(std::fs::read_to_string(desktop_path.as_path())?)
    } else {
        None
    };

    match decide_linux_desktop_entry_write(
        linux_exe_path_looks_stable(exe_path.as_path())
            || linux_dev_desktop_entry_allowed(exe_path.as_path())
            || linux_force_desktop_entry_write_enabled(),
        user_desktop_entry_contents.as_deref(),
        linux_system_desktop_entry_exists(),
    ) {
        LinuxDesktopEntryDecision::WriteManagedEntry => {}
        LinuxDesktopEntryDecision::SkipTransientExecutable => {
            tracing::debug!(
                "skipping desktop entry write for transient executable path: {}",
                exe_path.display()
            );
            return Ok(());
        }
        LinuxDesktopEntryDecision::SkipSystemDesktopOverride => {
            tracing::debug!(
                "system desktop entry already exists; avoiding user-level override at {}",
                desktop_path.display()
            );
            return Ok(());
        }
        LinuxDesktopEntryDecision::SkipUnmanagedUserEntry => {
            tracing::debug!(
                "existing desktop entry is unmanaged; leaving it untouched: {}",
                desktop_path.display()
            );
            return Ok(());
        }
    }

    let desktop_entry = format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name=LocalPaste\n\
Comment=A fast, localhost-only pastebin with a modern editor, built in Rust.\n\
Exec={}\n\
Icon={}\n\
Terminal=false\n\
Categories=Utility;Development;TextEditor;\n\
StartupNotify=true\n\
{}\n",
        desktop_exec_value(exe_path.as_path()),
        APP_ID,
        LINUX_MANAGED_MARKER
    );
    write_if_different(desktop_path.as_path(), desktop_entry.as_bytes())
}

#[cfg(target_os = "windows")]
fn set_windows_app_id() {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    let app_id: Vec<u16> = APP_ID.encode_utf16().chain(std::iter::once(0)).collect();
    // The API reads the null-terminated UTF-16 string during the call.
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr()) };
    if result < 0 {
        tracing::warn!(
            "failed to set Windows AppUserModelID: HRESULT {:#010x}",
            result as u32
        );
    }
}

/// Start the native rewrite UI with tracing enabled.
///
/// # Returns
/// The result of `eframe::run_native`.
///
/// # Errors
/// Propagates any `eframe` initialization or runtime error (including app
/// creation failures when the database cannot be opened).
pub fn run() -> eframe::Result<()> {
    suppress_vulkan_loader_debug();
    init_tracing();

    #[cfg(target_os = "windows")]
    set_windows_app_id();

    #[cfg(target_os = "linux")]
    if let Err(err) = ensure_linux_desktop_integration() {
        tracing::warn!("failed to set up Linux desktop integration: {}", err);
    }

    let app = LocalPasteApp::new().map_err(|err| eframe::Error::AppCreation(Box::new(err)))?;
    let options = native_options(&app);

    eframe::run_native(
        "LocalPaste.rs",
        options,
        Box::new(move |cc| {
            let mut app = app;
            app.ensure_style(&cc.egui_ctx);
            app.attach_highlight_repaint_context(&cc.egui_ctx);
            app.attach_api_repaint_context(&cc.egui_ctx);
            app.restore_gui_storage(cc.storage);
            Ok(Box::new(app))
        }),
    )
}

/// Builds the native window options for `app`.
///
/// eframe keeps window geometry, egui memory, and the app's storage keys in
/// one state file, so the options point it at the file chosen for the
/// database `app` opened.
///
/// # Returns
/// Window options with the database's GUI state file as the persistence path.
fn native_options(app: &LocalPasteApp) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(app::DEFAULT_WINDOW_SIZE)
        .with_min_inner_size(app::MIN_WINDOW_SIZE)
        .with_max_inner_size(app::MAX_WINDOW_SIZE)
        .with_title("LocalPaste.rs")
        .with_visible(false);
    #[cfg(target_os = "linux")]
    {
        viewport = viewport.with_app_id(APP_ID);
    }
    if let Some(icon) = load_desktop_icon() {
        viewport = viewport.with_icon(icon);
    }

    eframe::NativeOptions {
        viewport,
        // eframe's docs say folder, but it reads and writes this exact file.
        persistence_path: app.gui_state_path(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        decide_linux_desktop_entry_write, desktop_entry_is_managed,
        linux_desktop_entry_write_disabled, linux_dev_desktop_entry_allowed,
        linux_exe_path_looks_stable_with_home, linux_force_desktop_entry_write_enabled,
        LinuxDesktopEntryDecision,
    };
    use super::{load_desktop_icon, open_log_file, resolve_log_file_path};
    use localpaste_core::env::{env_lock, EnvGuard};
    use std::io::Write;
    use std::path::Path;
    use std::path::PathBuf;

    fn with_cleared_env_var(name: &str, run: impl FnOnce()) {
        let _lock = env_lock().lock().expect("env lock");
        let _restore = EnvGuard::remove(name);
        run();
    }

    #[test]
    fn windows_installer_shortcut_matches_app_id() {
        let config: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/windows/packager.json"
        )))
        .expect("parse Windows packager config");
        assert_eq!(config["identifier"].as_str(), Some(super::APP_ID));
    }

    #[test]
    fn desktop_icon_asset_decodes() {
        let icon = load_desktop_icon().expect("desktop icon should decode");
        assert!(icon.width > 0);
        assert!(icon.height > 0);
        assert_eq!(icon.rgba.len() as u32, icon.width * icon.height * 4);
    }

    #[test]
    fn resolve_log_file_path_env_matrix() {
        with_cleared_env_var("LOCALPASTE_LOG_FILE", || {
            assert!(resolve_log_file_path().is_none());

            {
                let _blank = EnvGuard::set("LOCALPASTE_LOG_FILE", "   ");
                assert!(resolve_log_file_path().is_none());
            }

            {
                let _set = EnvGuard::set("LOCALPASTE_LOG_FILE", "logs/gui.log");
                assert_eq!(resolve_log_file_path(), Some(PathBuf::from("logs/gui.log")));
            }
        });
    }

    #[test]
    fn open_log_file_creates_parent_and_appends() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("nested").join("gui.log");

        {
            let mut file = open_log_file(path.as_path()).expect("open first");
            writeln!(file, "first line").expect("write first");
        }
        {
            let mut file = open_log_file(path.as_path()).expect("open second");
            writeln!(file, "second line").expect("write second");
        }

        let body = std::fs::read_to_string(path.as_path()).expect("read");
        assert!(body.contains("first line"));
        assert!(body.contains("second line"));
    }

    #[test]
    fn desktop_entry_marker_detection_matrix() {
        assert!(desktop_entry_is_managed(
            "[Desktop Entry]\nName=LocalPaste\nX-LocalPaste-Managed=true\n"
        ));
        assert!(!desktop_entry_is_managed(
            "[Desktop Entry]\nName=LocalPaste\nStartupNotify=true\n"
        ));
    }

    #[test]
    fn linux_stable_exe_path_heuristic_matrix() {
        let home = Path::new("/tmp/localpaste-home");

        assert!(!linux_exe_path_looks_stable_with_home(
            Path::new("/work/localpaste/target/debug/localpaste-gui"),
            Some(home)
        ));
        assert!(!linux_exe_path_looks_stable_with_home(
            Path::new("/work/localpaste/target/release/localpaste-gui"),
            Some(home)
        ));
        assert!(linux_exe_path_looks_stable_with_home(
            Path::new("/tmp/localpaste-home/.cargo/bin/localpaste-gui"),
            Some(home)
        ));
        assert!(linux_exe_path_looks_stable_with_home(
            Path::new("/tmp/localpaste-home/.local/bin/localpaste-gui"),
            Some(home)
        ));
        assert!(linux_exe_path_looks_stable_with_home(
            Path::new("/usr/bin/localpaste-gui"),
            Some(home)
        ));
    }

    #[test]
    fn linux_dev_desktop_entry_allow_matrix() {
        assert!(linux_dev_desktop_entry_allowed(Path::new(
            "/work/localpaste/target/debug/localpaste-gui"
        )));
        assert!(linux_dev_desktop_entry_allowed(Path::new(
            "/work/localpaste/target/release/localpaste-gui"
        )));
        assert!(!linux_dev_desktop_entry_allowed(Path::new(
            "/work/localpaste/target/debug/deps/localpaste_gui-1234"
        )));
        assert!(!linux_dev_desktop_entry_allowed(Path::new(
            "/usr/bin/localpaste-gui"
        )));
    }

    #[test]
    fn linux_force_desktop_entry_write_flag_matrix() {
        with_cleared_env_var("LOCALPASTE_LINUX_DESKTOP_ENTRY", || {
            assert!(!linux_force_desktop_entry_write_enabled());
            {
                let _set = EnvGuard::set("LOCALPASTE_LINUX_DESKTOP_ENTRY", "force");
                assert!(linux_force_desktop_entry_write_enabled());
            }
            {
                let _set = EnvGuard::set("LOCALPASTE_LINUX_DESKTOP_ENTRY", " FORCE ");
                assert!(linux_force_desktop_entry_write_enabled());
            }
            {
                let _set = EnvGuard::set("LOCALPASTE_LINUX_DESKTOP_ENTRY", "true");
                assert!(!linux_force_desktop_entry_write_enabled());
            }
        });
    }

    #[test]
    fn linux_desktop_entry_write_disabled_flag_matrix() {
        with_cleared_env_var("LOCALPASTE_LINUX_DESKTOP_ENTRY", || {
            assert!(!linux_desktop_entry_write_disabled());
            for value in ["0", "false", "no", "off", "skip", "disable", "disabled"] {
                let _set = EnvGuard::set("LOCALPASTE_LINUX_DESKTOP_ENTRY", value);
                assert!(
                    linux_desktop_entry_write_disabled(),
                    "{value} should disable desktop entry setup"
                );
            }
            {
                let _set = EnvGuard::set("LOCALPASTE_LINUX_DESKTOP_ENTRY", "force");
                assert!(!linux_desktop_entry_write_disabled());
            }
        });
    }

    #[test]
    fn linux_desktop_entry_write_decision_matrix() {
        assert_eq!(
            decide_linux_desktop_entry_write(false, None, false),
            LinuxDesktopEntryDecision::SkipTransientExecutable
        );

        assert_eq!(
            decide_linux_desktop_entry_write(true, None, true),
            LinuxDesktopEntryDecision::SkipSystemDesktopOverride
        );

        assert_eq!(
            decide_linux_desktop_entry_write(
                true,
                Some("[Desktop Entry]\nName=LocalPaste\nStartupNotify=true\n"),
                false,
            ),
            LinuxDesktopEntryDecision::SkipUnmanagedUserEntry
        );

        assert_eq!(
            decide_linux_desktop_entry_write(
                true,
                Some("[Desktop Entry]\nX-LocalPaste-Managed=true\n"),
                true,
            ),
            LinuxDesktopEntryDecision::WriteManagedEntry
        );

        assert_eq!(
            decide_linux_desktop_entry_write(true, None, false),
            LinuxDesktopEntryDecision::WriteManagedEntry
        );
    }
}
