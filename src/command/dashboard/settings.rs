use crate::state::StateStore;

use super::graph::layout::Density;

const ROWS: &str = "rows";
const CARDS: &str = "cards";

pub fn load_preview_size() -> Option<u8> {
    StateStore::new()
        .ok()
        .and_then(|store| store.load_settings().ok())
        .and_then(|s| s.preview_size)
}

pub fn save_preview_size(size: u8) {
    if let Ok(store) = StateStore::new()
        && let Ok(mut settings) = store.load_settings()
    {
        settings.preview_size = Some(size);
        let _ = store.save_settings(&settings);
    }
}

pub fn load_graph_show_ended() -> bool {
    StateStore::new()
        .map(|store| graph_show_ended(&store))
        .unwrap_or(true)
}

pub fn save_graph_show_ended(show: bool) {
    if let Err(error) = StateStore::new().and_then(|store| set_graph_show_ended(&store, show)) {
        tracing::warn!(%error, "failed to save whether ended agents are shown");
    }
}

fn graph_show_ended(store: &StateStore) -> bool {
    store
        .load_settings()
        .ok()
        .and_then(|settings| settings.graph_show_ended)
        .unwrap_or(true)
}

fn set_graph_show_ended(store: &StateStore, show: bool) -> anyhow::Result<()> {
    let mut settings = store.load_settings()?;
    settings.graph_show_ended = Some(show);
    store.save_settings(&settings)
}

pub fn load_graph_density() -> Density {
    StateStore::new()
        .map(|store| graph_density(&store))
        .unwrap_or_default()
}

pub fn save_graph_density(density: Density) {
    if let Err(error) = StateStore::new().and_then(|store| set_graph_density(&store, density)) {
        tracing::warn!(%error, "failed to save the graph density");
    }
}

fn graph_density(store: &StateStore) -> Density {
    let saved = store
        .load_settings()
        .ok()
        .and_then(|settings| settings.graph_density);
    match saved.as_deref() {
        Some(ROWS) => Density::Rows,
        _ => Density::Cards,
    }
}

fn set_graph_density(store: &StateStore, density: Density) -> anyhow::Result<()> {
    let name = match density {
        Density::Cards => CARDS,
        Density::Rows => ROWS,
    };
    let mut settings = store.load_settings()?;
    settings.graph_density = Some(name.to_string());
    store.save_settings(&settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ended_agents_are_shown_until_turned_off_and_the_choice_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open_read_only_at(dir.path().to_path_buf());
        assert!(graph_show_ended(&store));

        set_graph_show_ended(&store, false).unwrap();
        assert!(!graph_show_ended(&store));

        set_graph_show_ended(&store, true).unwrap();
        assert!(graph_show_ended(&store));
    }

    #[test]
    fn the_graph_opens_as_cards_until_rows_are_chosen_and_the_choice_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open_read_only_at(dir.path().to_path_buf());
        assert_eq!(graph_density(&store), Density::Cards);

        set_graph_density(&store, Density::Rows).unwrap();
        assert_eq!(graph_density(&store), Density::Rows);

        set_graph_density(&store, Density::Cards).unwrap();
        assert_eq!(graph_density(&store), Density::Cards);

        let mut settings = store.load_settings().unwrap();
        settings.graph_density = Some("tiles".to_string());
        store.save_settings(&settings).unwrap();
        assert_eq!(graph_density(&store), Density::Cards);
    }
}
