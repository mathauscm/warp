//! Building blocks of the "Artefatos" pane (`super::artifacts_view`).

pub mod grid;
pub mod helpers;
pub mod web_view_slot;

/// The `file://` URL of an artifact's page, for the system browser. `None` when it has no page.
pub fn artifact_file_url(id: &str) -> Option<String> {
    let store = claude_chat::artifacts::ArtifactStore::new(super::session::artifacts_root());
    let path = store.html_path(id).ok().filter(|path| path.is_file())?;
    Some(helpers::file_url(&path))
}
