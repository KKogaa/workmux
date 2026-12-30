//! What an opened chat bot shows: its chat, the agents above it, or a page of its settings.

/// What has the keys in an opened chat bot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OpenedView {
    #[default]
    Chat,
    /// The agents it runs, listed above its chat.
    Work,
}
