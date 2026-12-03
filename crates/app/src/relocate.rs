//! The detail page's relocate view state, its user-facing copy, and the model
//! it drives.
//!
//! The folder validation and the row update live in [`pitagames_core::relocate`]
//! — framework-free and shared, so the store planner's tests drive the very same
//! code. This module adds the two things that are *view* concerns: the copy the
//! page prints for a refusal ([`error_message`]) and the state the page holds,
//! the path being typed plus the last verdict, bundled as [`RelocateForm`] so
//! the screen owns one signal, not three.

use pitagames_core::i18n::t;

pub use pitagames_core::relocate::{RelocateError, offers_relocate, relocate};

/// The message the page prints for a refused relocate, naming the path when the
/// refusal carries one.
///
/// The model is deliberately copy-free so it can be shared; the user-facing
/// wording is rendered here, where the catalog lives.
pub fn error_message(error: &RelocateError) -> String {
    match error {
        RelocateError::NotInstalled => t("detail.relocate_needs_install").to_string(),
        RelocateError::SteamManaged => t("detail.relocate_steam_owned").to_string(),
        RelocateError::Empty => t("detail.relocate_empty").to_string(),
        RelocateError::Missing(path) => {
            t("detail.relocate_missing").replace("{path}", &path.display().to_string())
        }
        RelocateError::NotADirectory(path) => {
            t("detail.relocate_not_dir").replace("{path}", &path.display().to_string())
        }
    }
}

/// The relocate field's state: the path in the text box, the last verdict under
/// it, and whether that verdict is a refusal (red) rather than a success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocateForm {
    /// The path in the text field, seeded from the row's recorded folder.
    pub draft: String,
    /// The last verdict, shown under the field; empty before the first action.
    pub message: String,
    /// Whether [`message`](Self::message) is a refusal.
    pub error: bool,
}

impl RelocateForm {
    /// A fresh form seeded with the row's recorded folder.
    pub fn new(draft: String) -> Self {
        Self {
            draft,
            message: String::new(),
            error: false,
        }
    }

    /// Record that the folder was applied.
    pub fn applied(&mut self, message: String) {
        self.message = message;
        self.error = false;
    }

    /// Record a refusal, with the reason.
    pub fn refused(&mut self, message: String) {
        self.message = message;
        self.error = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_refusal_that_names_a_path_says_so() {
        let missing = RelocateError::Missing(Path::new("/mnt/nope").to_path_buf());
        assert!(error_message(&missing).contains("/mnt/nope"));

        let file = RelocateError::NotADirectory(Path::new("/mnt/a-file").to_path_buf());
        assert!(error_message(&file).contains("/mnt/a-file"));

        assert!(!error_message(&RelocateError::NotInstalled).is_empty());
        assert!(!error_message(&RelocateError::SteamManaged).is_empty());
        assert!(!error_message(&RelocateError::Empty).is_empty());
    }

    #[test]
    fn a_refusal_marks_the_message_as_an_error() {
        let mut form = RelocateForm::new("/games/Old".to_string());
        assert_eq!(form.draft, "/games/Old");
        assert!(!form.error);

        form.refused("No folder found at /mnt/nope".to_string());
        assert!(form.error);
        assert!(form.message.contains("/mnt/nope"));

        form.applied("Now using /mnt/Gizmo".to_string());
        assert!(!form.error);
        assert!(form.message.contains("/mnt/Gizmo"));
    }
}
