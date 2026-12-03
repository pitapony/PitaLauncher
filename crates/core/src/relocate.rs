//! Per-game relocate: point one game at the folder it now lives in.
//!
//! When a user moves a game's folder, they re-point that one game at its new
//! location from its detail page. Nothing is downloaded again and no full
//! library re-sync runs: only the game's recorded `install_dir` changes, and
//! launch and verify already prefer a recorded directory over one re-derived
//! from the store listing.
//!
//! The model is the pure seam — the folder validation and the row update — and
//! it is deliberately framework-free so the detail page and the store planner's
//! tests can both drive the same code. Only an **installed, non-Steam** row has
//! a folder to locate: a not-installed row has no files to move, and Steam's
//! library folders are Steam's own (plan §4; Steam's only writes are the guarded
//! config edits, ADR-0018).

use std::path::PathBuf;

use crate::store::{Game, Store};

/// Why a typed folder cannot become a game's install directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocateError {
    /// The row is not installed, so there are no files to re-point.
    NotInstalled,
    /// The row is a Steam game; Steam owns its library folders.
    SteamManaged,
    /// Nothing was typed (or only spaces).
    Empty,
    /// Nothing exists at the path.
    Missing(PathBuf),
    /// The path exists but is not a directory (a file).
    NotADirectory(PathBuf),
}

/// A folder that became a game's install directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relocated {
    /// The folder the game now points at.
    pub path: PathBuf,
    /// Whether this actually changed the row. `false` means the game already
    /// pointed at this folder, so the caller can skip a redundant write.
    pub changed: bool,
}

/// Whether `game` may be relocated: it is installed and not a Steam row.
///
/// The one gate the detail page (to offer the action) and the action itself (to
/// accept it) share, so a controller and a click cannot disagree about when a
/// game's folder can be located. A not-installed row has no files to move, and
/// Steam's library folders are Steam's own (plan §4; the only Steam writes are
/// guarded config edits, ADR-0018).
#[must_use]
pub fn offers_relocate(game: &Game) -> bool {
    game.installed && game.id.store != Store::Steam
}

/// Validate `text` as a game's install directory and point `game` at it.
///
/// Only an installed non-Steam game is accepted ([`offers_relocate`]). Only an
/// **existing directory** is accepted: a path that is missing or is a file is
/// refused, naming it, because pointing a game at a folder that is not there
/// would only make its launch fail with a worse message. A refusal leaves
/// `game` untouched.
///
/// A recorded executable that lived inside the old directory moves with it, so
/// a moved-and-re-pointed game launches again instead of failing on the stale
/// path the store's own listing recorded.
///
/// The row is marked [`Game::install_dir_user_set`], so a later store sync keeps
/// this folder while it still exists on disk instead of reverting it to the
/// store's own path (`stores::sync::merge`, ticket #81).
pub fn relocate(game: &mut Game, text: &str) -> Result<Relocated, RelocateError> {
    if !game.installed {
        return Err(RelocateError::NotInstalled);
    }
    if game.id.store == Store::Steam {
        return Err(RelocateError::SteamManaged);
    }

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(RelocateError::Empty);
    }
    let path = PathBuf::from(trimmed);
    match std::fs::metadata(&path) {
        Err(_) => return Err(RelocateError::Missing(path)),
        Ok(metadata) if !metadata.is_dir() => return Err(RelocateError::NotADirectory(path)),
        Ok(_) => {}
    }

    // Read the old directory before it is overwritten: an executable under it
    // moves to the same place under the new one.
    if let (Some(old), Some(exe)) = (game.install_dir.as_deref(), game.exe.as_deref())
        && let Ok(rest) = exe.strip_prefix(old)
        && !rest.as_os_str().is_empty()
    {
        game.exe = Some(path.join(rest));
    }

    let changed = game.install_dir.as_deref() != Some(path.as_path());
    game.install_dir = Some(path.clone());
    // The user picked this folder by hand: record it so a store sync keeps it
    // while it is still on disk rather than reverting to the store's own path.
    game.install_dir_user_set = true;
    Ok(Relocated { path, changed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use crate::GameId;

    fn game() -> Game {
        let mut game = Game::new(GameId::new(Store::Epic, "Gizmo"), "Gizmo");
        game.installed = true;
        game
    }

    fn steam_game() -> Game {
        let mut game = Game::new(GameId::new(Store::Steam, "620"), "Portal 2");
        game.installed = true;
        game
    }

    #[test]
    fn only_an_installed_non_steam_row_is_offered_a_relocate() {
        assert!(offers_relocate(&game()), "an installed Epic row");

        let mut owned = game();
        owned.installed = false;
        assert!(!offers_relocate(&owned), "a not-installed row has no files");

        assert!(
            !offers_relocate(&steam_game()),
            "Steam owns its library folders"
        );
    }

    #[test]
    fn a_not_installed_row_is_refused_and_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let mut game = game();
        game.installed = false;
        game.install_dir = Some(PathBuf::from("/games/Gizmo"));

        let error = relocate(&mut game, &dir.path().display().to_string()).unwrap_err();

        assert_eq!(error, RelocateError::NotInstalled);
        assert_eq!(game.install_dir.as_deref(), Some(Path::new("/games/Gizmo")));
    }

    #[test]
    fn a_steam_row_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut game = steam_game();

        let error = relocate(&mut game, &dir.path().display().to_string()).unwrap_err();

        assert_eq!(error, RelocateError::SteamManaged);
        assert_eq!(game.install_dir, None);
    }

    #[test]
    fn relocating_points_the_game_at_an_existing_folder() {
        let old = tempfile::tempdir().unwrap();
        let moved = tempfile::tempdir().unwrap();
        let mut game = game();
        game.install_dir = Some(old.path().join("Gizmo"));

        let relocated = relocate(&mut game, &moved.path().display().to_string()).unwrap();

        assert!(relocated.changed, "a new folder is a change");
        assert_eq!(relocated.path, moved.path().to_path_buf());
        assert_eq!(game.install_dir.as_deref(), Some(moved.path()));
    }

    #[test]
    fn relocating_marks_the_directory_as_user_set() {
        let moved = tempfile::tempdir().unwrap();
        let mut game = game();
        game.install_dir = Some(PathBuf::from("/games/Gizmo"));

        relocate(&mut game, &moved.path().display().to_string()).unwrap();

        assert!(
            game.install_dir_user_set,
            "a folder the user picked must survive a later store sync"
        );
    }

    #[test]
    fn a_refused_relocate_leaves_the_user_set_mark_alone() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not-here");
        let mut game = game();
        game.install_dir = Some(PathBuf::from("/games/Gizmo"));

        let error = relocate(&mut game, &missing.display().to_string()).unwrap_err();

        assert_eq!(error, RelocateError::Missing(missing));
        assert!(!game.install_dir_user_set, "a refusal marks nothing");
    }

    #[test]
    fn relocating_into_the_same_folder_is_not_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut game = game();
        game.install_dir = Some(dir.path().to_path_buf());

        let relocated = relocate(&mut game, &dir.path().display().to_string()).unwrap();

        assert!(
            !relocated.changed,
            "pointing at the same folder writes nothing"
        );
        assert_eq!(game.install_dir.as_deref(), Some(dir.path()));
    }

    #[test]
    fn a_missing_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not-here");
        let mut game = game();
        game.install_dir = Some(dir.path().join("Gizmo"));

        let error = relocate(&mut game, &missing.display().to_string()).unwrap_err();

        assert_eq!(error, RelocateError::Missing(missing.clone()));
        // A refusal leaves the recorded directory in effect.
        let previous = dir.path().join("Gizmo");
        assert_eq!(game.install_dir.as_deref(), Some(previous.as_path()));
    }

    #[test]
    fn a_file_is_refused_as_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let mut game = game();

        let error = relocate(&mut game, &file.display().to_string()).unwrap_err();

        assert_eq!(error, RelocateError::NotADirectory(file.clone()));
        assert_eq!(game.install_dir, None, "the row is untouched");
    }

    #[test]
    fn a_blank_folder_is_refused() {
        let mut game = game();
        game.install_dir = Some(PathBuf::from("/games/Gizmo"));

        for blank in ["", "   ", "\t"] {
            let error = relocate(&mut game, blank).unwrap_err();
            assert_eq!(error, RelocateError::Empty, "{blank:?}");
        }
        assert_eq!(game.install_dir.as_deref(), Some(Path::new("/games/Gizmo")));
    }

    #[test]
    fn a_recorded_executable_inside_the_old_folder_moves_with_the_game() {
        let old = tempfile::tempdir().unwrap();
        let moved = tempfile::tempdir().unwrap();
        let mut game = game();
        game.install_dir = Some(old.path().to_path_buf());
        game.exe = Some(old.path().join("Binaries/Win64/Gizmo.exe"));

        relocate(&mut game, &moved.path().display().to_string()).unwrap();

        let expected = moved.path().join("Binaries/Win64/Gizmo.exe");
        assert_eq!(game.exe.as_deref(), Some(expected.as_path()));
    }

    #[test]
    fn an_executable_outside_the_old_folder_is_left_alone() {
        let old = tempfile::tempdir().unwrap();
        let moved = tempfile::tempdir().unwrap();
        let outside = old.path().parent().unwrap().join("elsewhere/game.exe");
        let mut game = game();
        game.install_dir = Some(old.path().to_path_buf());
        game.exe = Some(outside.clone());

        relocate(&mut game, &moved.path().display().to_string()).unwrap();

        assert_eq!(game.exe.as_deref(), Some(outside.as_path()));
    }
}
