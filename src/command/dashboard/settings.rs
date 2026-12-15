//! Dashboard settings persistence using StateStore.

use crate::state::StateStore;

/// Load preview size from StateStore.
/// Returns None if not set (so config default can be used).
pub fn load_preview_size() -> Option<u8> {
    StateStore::new()
        .ok()
        .and_then(|store| store.load_settings().ok())
        .and_then(|s| s.preview_size)
}

/// Save preview size to StateStore.
pub fn save_preview_size(size: u8) {
    if let Ok(store) = StateStore::new()
        && let Ok(mut settings) = store.load_settings()
    {
        settings.preview_size = Some(size);
        let _ = store.save_settings(&settings);
    }
}
