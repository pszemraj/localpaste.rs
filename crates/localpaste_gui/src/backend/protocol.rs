//! Protocol types for the native GUI backend worker.

use super::SidebarCollection;
use chrono::{DateTime, Utc};
use localpaste_core::diff::DiffResponse;
use localpaste_core::models::{
    folder::Folder,
    paste::{Paste, PasteMeta, SearchScope, VersionMeta, VersionSnapshot},
};
use localpaste_core::semantic::DerivedMeta;
use ropey::Rope;
/// Maximum number of deleted-paste undo bundles the backend keeps live.
///
/// UI undo affordances must not exceed this count, otherwise visible undo
/// buttons can outlive the backend tokens they reference.
pub(crate) const DELETE_UNDO_LIMIT: usize = 8;

/// Commands issued by the UI thread for the backend worker to execute.
#[derive(Debug)]
pub enum CoreCmd {
    /// Fetch metadata for every paste, newest first, optionally in one folder.
    ListPastes { folder_id: Option<String> },
    /// Search pastes with optional folder/language filters.
    SearchPastes {
        collection: SidebarCollection,
        scope: SearchScope,
        query: String,
        limit: usize,
        folder_id: Option<String>,
        language: Option<String>,
    },
    /// Search metadata globally for command palette discovery.
    SearchPalette {
        scope: SearchScope,
        query: String,
        limit: usize,
    },
    /// Cancel the sidebar's queued or running search.
    CancelSidebarSearch,
    /// Cancel the paste picker's queued or running search.
    CancelPickerSearch,
    /// Load a single paste by id for display in the editor pane.
    GetPaste { id: String, selection_epoch: u64 },
    /// Load a paste body for a picker copy action without changing editor selection.
    /// The worker echoes `request_id` on every outcome to reject superseded copies.
    GetPasteForCopy { id: String, request_id: u64 },
    /// Load a comparison target for the detached diff modal.
    GetDiffTargetPaste { id: String },
    /// Create a new paste with the provided content.
    CreatePaste { request_id: u64, content: String },
    /// Persist updated content for an existing paste using a rope snapshot.
    ///
    /// This keeps rope->string materialization off the UI thread.
    UpdatePasteVirtual { id: String, content: Rope },
    /// Save metadata with the editor snapshot when changing language and body together.
    UpdatePasteMeta {
        content: Option<Rope>,
        id: String,
        name: Option<String>,
        language: Option<String>,
        language_is_manual: Option<bool>,
        folder_id: Option<String>,
        tags: Option<Vec<String>>,
    },
    /// Delete a paste by id.
    DeletePaste { id: String },
    /// Restore a recently deleted paste from an undo token.
    RestoreDeletedPaste { undo_token: String },
    /// List historical versions for a paste.
    ListPasteVersions { id: String, limit: usize },
    /// Load one historical version snapshot.
    GetPasteVersion { id: String, version_id_ms: u64 },
    /// Restore a version and atomically archive the saved body and optional draft.
    RestoreVersion {
        id: String,
        version_id_ms: u64,
        draft: Option<localpaste_core::models::paste::RestoreDraft>,
    },
    /// Duplicate a paste from a historical version snapshot.
    DuplicatePasteVersion {
        id: String,
        version_id_ms: u64,
        name: Option<String>,
    },
    /// Compute a detached diff preview from frozen left/right text snapshots.
    ///
    /// The GUI diff modal compares unsaved local edits on the left against a
    /// loaded target paste on the right, so preview computation runs off the UI
    /// thread against explicit text snapshots rather than DB refs.
    ComputeDiffPreview {
        request_id: u64,
        left_text: String,
        right_text: String,
    },
    /// Back up the live store from a committed database snapshot.
    BackupDatabase,
    /// Open the configured backup directory in the system file manager.
    OpenBackupLocation,
    /// Gracefully stop the backend worker.
    ///
    /// When `flush` is true, the worker flushes pending database writes before
    /// acknowledging shutdown.
    Shutdown { flush: bool },
    /// Folder commands remain for API/core compatibility during deprecation rollout.
    /// The rewrite GUI does not expose folder CRUD controls directly.
    /// Load all folders.
    ListFolders,
    /// Create a folder with optional parent.
    CreateFolder {
        name: String,
        parent_id: Option<String>,
    },
    /// Rename/re-parent a folder.
    UpdateFolder {
        id: String,
        name: String,
        /// `None` keeps current parent, `Some("")` clears parent, `Some(id)` re-parents.
        parent_id: Option<String>,
    },
    /// Delete a folder tree and migrate contained pastes to unfiled.
    DeleteFolder { id: String },
}

/// Events produced by the backend worker and polled by the UI thread.
#[derive(Debug)]
pub enum CoreEvent {
    /// Completed database backup with its published path or failure message.
    DatabaseBackupFinished { result: Result<String, String> },
    /// A query outcome with the local write generation it read.
    QueryAt {
        generation: u64,
        event: Box<CoreEvent>,
    },
    /// Response containing the current paste list snapshot.
    PasteList { items: Vec<PasteSummary> },
    /// Response containing ranked search results.
    SearchResults {
        collection: SidebarCollection,
        scope: SearchScope,
        query: String,
        folder_id: Option<String>,
        language: Option<String>,
        items: Vec<PasteSummary>,
    },
    /// A sidebar search could not complete in this query/filter context.
    SearchFailed {
        collection: SidebarCollection,
        scope: SearchScope,
        query: String,
        folder_id: Option<String>,
        language: Option<String>,
        message: String,
    },
    /// Response containing command palette search results.
    PaletteSearchResults {
        scope: SearchScope,
        query: String,
        items: Vec<PasteSummary>,
    },
    /// A paste-picker search could not complete.
    PaletteSearchFailed {
        scope: SearchScope,
        query: String,
        message: String,
    },
    /// Response containing the full paste payload requested by id.
    PasteLoaded { paste: Paste, selection_epoch: u64 },
    /// A paste requested by this selection epoch no longer exists.
    PasteSelectionMissing { id: String, selection_epoch: u64 },
    /// Loading a specific paste failed due to backend/storage error.
    PasteLoadFailed {
        id: String,
        selection_epoch: u64,
        message: String,
    },
    /// Response containing a paste body requested only for copying from the picker.
    PasteCopyLoaded { paste: Paste, request_id: u64 },
    /// A paste requested for picker copy no longer exists in the database.
    PasteCopyMissing { id: String, request_id: u64 },
    /// Loading a paste for picker copy failed due to backend/storage error.
    PasteCopyLoadFailed {
        id: String,
        request_id: u64,
        message: String,
    },
    /// Response containing the detached diff target payload requested by id.
    DiffTargetLoaded { paste: Paste },
    /// The requested detached diff target id no longer exists in the database.
    DiffTargetMissing { id: String },
    /// Loading a detached diff target failed due to backend/storage error.
    DiffTargetLoadFailed { id: String, message: String },
    /// Response containing a newly created paste.
    PasteCreated {
        /// Creation request to complete, or None for a History duplicate.
        request_id: Option<u64>,
        paste: Paste,
    },
    /// A rejected creation returns its original body for explicit recovery.
    PasteCreateFailed {
        request_id: u64,
        content: String,
        message: String,
    },
    /// Response confirming a paste was updated.
    PasteSaved { paste: Paste },
    /// Response confirming a paste was restored to a historical version.
    PasteVersionRestored { paste: Paste },
    /// Failed restore, scoped to its subject so the draft stays editable.
    PasteVersionRestoreFailed { id: String, message: String },
    /// Response confirming a paste's metadata was updated.
    PasteMetaSaved { paste: Paste },
    /// Response confirming a paste was deleted.
    PasteDeleted {
        id: String,
        /// Undo token for GUI recoverable deletes; `None` means the delete
        /// succeeded through a path where undo is intentionally unavailable.
        undo_token: Option<String>,
    },
    /// Deleting a specific paste failed before any row was removed.
    PasteDeleteFailed { id: String, message: String },
    /// A live delete-undo token was evicted to keep the backend undo buffer bounded.
    PasteUndoEvicted { undo_token: String },
    /// Response confirming a paste was restored from delete undo.
    PasteRestored { paste: Paste, undo_token: String },
    /// Restoring a deleted paste from an undo token failed.
    PasteRestoreFailed {
        undo_token: String,
        message: String,
        retryable: bool,
    },
    /// Response containing historical version metadata rows for a paste.
    PasteVersionsLoaded { id: String, items: Vec<VersionMeta> },
    /// Response containing a historical version snapshot.
    PasteVersionLoaded { snapshot: VersionSnapshot },
    /// Loading a historical version snapshot failed.
    PasteVersionLoadFailed {
        paste_id: String,
        version_id_ms: u64,
        message: String,
    },
    /// Response containing a detached diff preview for the matching request id.
    DiffPreviewComputed { request_id: u64, diff: DiffResponse },
    /// The requested paste id no longer exists in the database.
    PasteMissing { id: String },
    /// Response containing current folder list.
    FoldersLoaded { items: Vec<Folder> },
    /// Response confirming a folder was created/updated.
    FolderSaved { folder: Folder },
    /// Response confirming a folder tree was deleted.
    FolderDeleted { id: String },
    /// Backend worker has finished shutdown processing.
    ShutdownComplete {
        /// Result of optional database flush requested by shutdown command.
        flush_result: Result<(), String>,
    },
    /// A backend failure occurred (database error, etc).
    Error {
        source: CoreErrorSource,
        message: String,
    },
}

/// Operation class for backend errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreErrorSource {
    Other,
    ListPastes,
    SaveContent,
    SaveMetadata,
}

/// Lightweight summary used for list rendering in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteSummary {
    pub id: String,
    pub name: String,
    pub language: Option<String>,
    pub content_len: usize,
    pub updated_at: DateTime<Utc>,
    pub folder_id: Option<String>,
    pub tags: Vec<String>,
    pub derived: DerivedMeta,
    /// Compact raw-body context for a matching paste-picker result.
    ///
    /// List and sidebar projections leave this unset so they remain metadata-only.
    pub match_excerpt: Option<String>,
}

impl PasteSummary {
    /// Build a summary from a full paste record.
    ///
    /// # Returns
    /// A lightweight struct containing the fields needed to render list rows.
    pub fn from_paste(paste: &Paste) -> Self {
        Self::from_meta(&PasteMeta::from(paste))
    }

    /// Build a summary from a metadata record.
    ///
    /// # Returns
    /// A list-row payload containing metadata-only fields.
    pub fn from_meta(meta: &PasteMeta) -> Self {
        Self {
            id: meta.id.clone(),
            name: meta.name.clone(),
            language: meta.language.clone(),
            content_len: meta.content_len,
            updated_at: meta.updated_at,
            folder_id: meta.folder_id.clone(),
            tags: meta.tags.clone(),
            derived: meta.derived.clone(),
            match_excerpt: None,
        }
    }
}
