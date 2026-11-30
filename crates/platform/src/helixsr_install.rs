//! The in-app HelixSR install: the pre-flight form, the command line, the prompt
//! policy and the ledger derived from upstream's own record.
//!
//! `platform::helixsr` (ticket #51) pins the HelixSR release zip and verifies it
//! with the shared fetcher. This module is the step after that: taking the
//! unpacked package and a person's mode choice, running **upstream's own**
//! `helixsr-setup.sh` unmodified (ADR-0024), answering its prompts, and turning
//! the record it leaves into the launcher's one [`ModManifest`] so the install is
//! verifiable and reversible like every other mod.
//!
//! ```text
//!  InstallForm ──plan()──► InstallPlan { program, args, cwd, package_dir, mode }
//!       │                        │
//!       │                        └── helixsr-setup.sh <game dir>   (no --yes)
//!       └── mode ──► the flow answers the installer's s/f prompt
//! ```
//!
//! Three rules are structural:
//!
//! - **Upstream runs unmodified and we never guess its modes.** The plan passes
//!   no `--yes` (which would install the *recommended* way only and drop the
//!   choice). The prompt policy is **three-way**: the **mode prompt** is answered
//!   with the pick; a **routine prompt** (an acknowledgment, or a `[y/n]` consent
//!   question) is answered with upstream's own default so the install does not
//!   stall; and **any other question** stops the flow with
//!   [`InstallError::UnrecognisedPrompt`], so a reworded mode prompt can never be
//!   silently accepted as the recommended one.
//! - **The fetcher only unpacks the zip.** Upstream's setup fetches and builds
//!   its own NVIDIA/AMD inputs on first run; nothing here reimplements that.
//! - **The ledger is derived after the fact.** Upstream writes the tree itself
//!   and leaves its own record (`HelixSR-Scaler.files` + `HelixSR-Scaler-backup/`,
//!   or `helixsr-install.json` + `<dll>.original.dll`). [`record_files`] reads
//!   that record and [`derive_manifest`] turns it into our manifest with
//!   [`ModManifest::record_after`] — the installer's originals move into our
//!   `.gl-backup/`, so restore is independent of upstream.
//!
//! Framework-free and path-explicit: a `tempfile` tree and a fake
//! `helixsr-setup.sh` exercise the whole flow with no GPU, no game, no package
//! and no network.

use std::fs;
use std::path::{Path, PathBuf};

use pitagames_mods::CapturedEnv;
use pitagames_mods::manifest::{ModError, ModManifest, RecordedFile, safe_relative, tree_hash};
use serde::Deserialize;

use crate::compat::HelixsrMode;

/// The entry point upstream ships inside the unpacked package.
pub const SETUP_SCRIPT: &str = "helixsr-setup.sh";

/// The mod name every HelixSR manifest records.
pub const MOD_NAME: &str = "helixsr";

/// The Scaler's record: one installed file per line.
pub const SCALER_RECORD: &str = "HelixSR-Scaler.files";

/// The Scaler's own backup directory, holding the originals it replaced.
pub const SCALER_BACKUP_DIR: &str = "HelixSR-Scaler-backup";

/// The FSR 3.1 drop-in's record.
pub const DROPIN_RECORD: &str = "helixsr-install.json";

/// The suffix upstream gives a preserved FSR DLL (beside the replacement).
pub const ORIGINAL_DLL_SUFFIX: &str = ".original.dll";

/// Markers that identify upstream's per-game mode prompt.
///
/// This is our mapping onto the installer's own prompt (the pinned release asks
/// `install? [s/f/r/n]`). The flow answers only a line that names the `s`/`f`
/// choices; if upstream rewords it the question is **surfaced** rather than
/// answered, so a rename can never become a silent wrong mode.
pub const MODE_PROMPT_MARKERS: [&str; 1] = ["[s/f"];

/// Markers that identify an acknowledgment-only prompt ("press ENTER").
///
/// The same shapes `stores::mod_install` treats as a courtesy. The relay
/// normally answers one itself, before the flow sees it; a `Relay` that hands
/// one back as a question still gets upstream's default here, so the flow never
/// stalls on it.
pub const CONTINUE_MARKERS: [&str; 3] = ["press enter", "press return", "press any key"];

/// Whether a line is a *routine* prompt the flow may answer with upstream's
/// default.
///
/// Two shapes, both of which upstream answers non-interactively under its own
/// `--yes`: an acknowledgment ("press ENTER"), and a `[y/n]`-style consent
/// question (`[y/n]`, `[Y/n]`, `? [y/n]:`). The mode prompt is never routine —
/// it is checked first.
pub fn is_routine_prompt(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    CONTINUE_MARKERS.iter().any(|marker| lower.contains(marker))
        || lower.contains("[y/n]")
        || lower.contains("[n/y]")
}

// ---------------------------------------------------------------------------
// The pre-flight form and the command
// ---------------------------------------------------------------------------

/// Everything a person picks before upstream's setup runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallForm {
    /// HelixSR Scaler or the FSR 3.1 drop-in.
    pub mode: HelixsrMode,
    /// The unpacked package holding upstream's `helixsr-setup.sh`.
    pub package_dir: PathBuf,
    /// The game directory the installer writes into.
    pub game_dir: PathBuf,
}

impl InstallForm {
    /// A form for one game and one mode.
    pub fn new(
        mode: HelixsrMode,
        package_dir: impl Into<PathBuf>,
        game_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            mode,
            package_dir: package_dir.into(),
            game_dir: game_dir.into(),
        }
    }
}

/// Why the launcher will not compose a HelixSR install.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("{path} does not contain the HelixSR setup script ({script})")]
    MissingSetup { path: PathBuf, script: &'static str },

    #[error("no game directory at {}", .path.display())]
    MissingGameDir { path: PathBuf },
}

/// Everything upstream's setup needs, composed and validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    /// The mode the flow answers the installer's prompt with.
    pub mode: HelixsrMode,
    /// The program to run: the bare [`SETUP_SCRIPT`], resolved through `PATH`.
    pub program: String,
    /// The argv, never a shell string. The installer is run **without** `--yes`,
    /// so it asks for the mode.
    pub args: Vec<String>,
    /// The directory the installer runs in: its own unpacked package folder,
    /// where upstream fetches and builds its inputs.
    pub cwd: PathBuf,
    /// The unpacked package (also [`InstallPlan::path_env`]'s first entry).
    pub package_dir: PathBuf,
    /// The game directory the record and the manifest live in.
    pub game_dir: PathBuf,
}

impl InstallPlan {
    /// The child's `PATH`: the package directory first, so the bare
    /// [`SETUP_SCRIPT`] resolves to the package's own script and upstream finds
    /// its own helpers. The caller sets this on the relay's spawn options.
    pub fn path_env(&self, inherited: &str) -> String {
        if inherited.is_empty() {
            self.package_dir.display().to_string()
        } else {
            format!("{}:{inherited}", self.package_dir.display())
        }
    }

    /// The label the terminal sheet shows.
    pub fn title(&self, game: &str) -> String {
        format!("HelixSR install — {game}")
    }
}

/// Compose upstream's setup command, refusing a package without the script or a
/// game directory that is not there.
pub fn plan(form: &InstallForm) -> Result<InstallPlan, PlanError> {
    if !form.package_dir.join(SETUP_SCRIPT).is_file() {
        return Err(PlanError::MissingSetup {
            path: form.package_dir.clone(),
            script: SETUP_SCRIPT,
        });
    }
    if !form.game_dir.is_dir() {
        return Err(PlanError::MissingGameDir {
            path: form.game_dir.clone(),
        });
    }
    Ok(InstallPlan {
        mode: form.mode,
        program: SETUP_SCRIPT.to_string(),
        args: vec![form.game_dir.to_string_lossy().into_owned()],
        cwd: form.package_dir.clone(),
        package_dir: form.package_dir.clone(),
        game_dir: form.game_dir.clone(),
    })
}

// ---------------------------------------------------------------------------
// The prompt policy
// ---------------------------------------------------------------------------

/// Whether a printed line is upstream's per-game mode prompt.
pub fn is_mode_prompt(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    MODE_PROMPT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// The letter upstream's mode prompt expects for a mode.
pub const fn mode_answer(mode: HelixsrMode) -> &'static str {
    match mode {
        HelixsrMode::Scaler => "s",
        HelixsrMode::Fsr31Dropin => "f",
    }
}

/// The answer the flow types for a line it will answer, or `None` when the line
/// is a question it must **not** answer.
///
/// The mode prompt gets the user's pick; a routine prompt gets upstream's
/// default — an empty line, the answer its own `--yes` gives — so the install
/// does not stall. Anything else is `None`, because the flow never guesses a
/// real choice: [`drive`] turns a `None` answer for a question into
/// [`InstallError::UnrecognisedPrompt`], so a reworded mode prompt is surfaced
/// rather than silently accepted as the recommended mode.
pub fn prompt_answer(text: &str, mode: HelixsrMode) -> Option<String> {
    if is_mode_prompt(text) {
        Some(mode_answer(mode).to_string())
    } else if is_routine_prompt(text) {
        Some(String::new())
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Upstream's record → our manifest
// ---------------------------------------------------------------------------

/// Why upstream's record could not be read.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("cannot read the installer's record {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("the {installer} left no record ({path}); nothing can be verified")]
    MissingRecord {
        installer: &'static str,
        path: PathBuf,
    },

    #[error("the installer's record {path} is malformed: {detail}")]
    MalformedRecord { path: PathBuf, detail: String },

    #[error("the record names `{path}`, which is not a safe relative path")]
    UnsafePath { path: String },
}

/// The FSR 3.1 drop-in's JSON record, as far as the launcher reads it.
///
/// This is our mapping onto upstream's file: the files it wrote, relative to the
/// game directory. Unknown fields are ignored, so a richer upstream record still
/// loads; if the schema ever changes enough that it cannot, the derivation
/// refuses loudly rather than producing a ledger that is wrong.
#[derive(Debug, Default, Deserialize)]
struct DropinRecord {
    #[serde(default)]
    files: Vec<String>,
}

/// Read upstream's own record for `mode` and describe it the way
/// [`ModManifest::record_after`] wants.
///
/// The record file itself is included, so restoring deletes it too and the game
/// directory comes back byte-for-byte. A backup the installer preserved is
/// discovered at `<game>/HelixSR-Scaler-backup/<rel>` (Scaler) or
/// `<game>/<rel>.original.dll` (drop-in); a file with no backup is recorded as
/// created only.
pub fn record_files(game_dir: &Path, mode: HelixsrMode) -> Result<Vec<RecordedFile>, RecordError> {
    match mode {
        HelixsrMode::Scaler => scaler_record(game_dir),
        HelixsrMode::Fsr31Dropin => dropin_record(game_dir),
    }
}

fn scaler_record(game_dir: &Path) -> Result<Vec<RecordedFile>, RecordError> {
    let record_path = game_dir.join(SCALER_RECORD);
    let text = match fs::read_to_string(&record_path) {
        Ok(text) => text,
        Err(error) => return Err(missing_or_io(error, "HelixSR Scaler", &record_path)),
    };

    let mut files = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let relative = safe_recorded_path(line, game_dir)?;
        let source = game_dir.join(SCALER_BACKUP_DIR).join(&relative);
        let backup = source.is_file().then_some(source);
        files.push(RecordedFile::new(relative, backup));
    }
    // The record is part of what the install left behind, so a restore removes it.
    files.push(RecordedFile::new(SCALER_RECORD, None));
    Ok(files)
}

fn dropin_record(game_dir: &Path) -> Result<Vec<RecordedFile>, RecordError> {
    let record_path = game_dir.join(DROPIN_RECORD);
    let text = match fs::read_to_string(&record_path) {
        Ok(text) => text,
        Err(error) => {
            return Err(missing_or_io(
                error,
                "HelixSR FSR 3.1 drop-in",
                &record_path,
            ));
        }
    };
    let record: DropinRecord =
        serde_json::from_str(&text).map_err(|error| RecordError::MalformedRecord {
            path: record_path.clone(),
            detail: error.to_string(),
        })?;

    let mut files = Vec::new();
    for line in &record.files {
        let relative = safe_recorded_path(line, game_dir)?;
        let source = game_dir.join(format!("{relative}{ORIGINAL_DLL_SUFFIX}"));
        let backup = source.is_file().then_some(source);
        files.push(RecordedFile::new(relative, backup));
    }
    // Upstream also leaves a `<dll>.original.dll` beside a replaced FSR DLL. Take
    // those as a fallback even when the JSON did not name them, so a record that
    // only points at the originals still round-trips.
    for (relative, source) in original_dlls(game_dir) {
        files.push(RecordedFile::new(relative, Some(source)));
    }
    files.push(RecordedFile::new(DROPIN_RECORD, None));
    Ok(files)
}

/// Every top-level `<name>.original.dll` in the game directory, as
/// `(relative replacement path, original path)`.
fn original_dlls(game_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(game_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(relative) = name.strip_suffix(ORIGINAL_DLL_SUFFIX) else {
            continue;
        };
        if relative.is_empty() || !safe_relative(relative) {
            continue;
        }
        found.push((relative.to_string(), entry.path()));
    }
    found.sort();
    found
}

/// Normalise a path out of a record: strip the game directory from an absolute
/// one, drop a leading `./`, and refuse anything that would escape the tree.
fn safe_recorded_path(raw: &str, game_dir: &Path) -> Result<String, RecordError> {
    let path = Path::new(raw);
    let relative = match path.strip_prefix(game_dir) {
        Ok(stripped) => stripped.to_string_lossy().into_owned(),
        Err(_) => raw.to_string(),
    };
    let relative = relative.trim_start_matches("./").to_string();
    if !safe_relative(&relative) {
        return Err(RecordError::UnsafePath {
            path: raw.to_string(),
        });
    }
    Ok(relative)
}

fn missing_or_io(error: std::io::Error, installer: &'static str, path: &Path) -> RecordError {
    if error.kind() == std::io::ErrorKind::NotFound {
        RecordError::MissingRecord {
            installer,
            path: path.to_path_buf(),
        }
    } else {
        RecordError::Io {
            path: path.to_path_buf(),
            source: error,
        }
    }
}

/// Turn upstream's record into our ledger and write it into the game directory.
///
/// `pre_install_tree_hash` is the tree hash the caller took **before** the
/// installer ran (the record-after shape); [`install`] takes it for you.
pub fn derive_manifest(
    game_dir: &Path,
    mode: HelixsrMode,
    pre_install_tree_hash: &str,
) -> Result<ModManifest, DeriveError> {
    let files = record_files(game_dir, mode)?;
    ModManifest::record_after(game_dir, MOD_NAME, pre_install_tree_hash, &files).map_err(Into::into)
}

/// Why the derived ledger could not be written.
#[derive(Debug, thiserror::Error)]
pub enum DeriveError {
    #[error(transparent)]
    Record(#[from] RecordError),

    #[error(transparent)]
    Mod(#[from] ModError),
}

// ---------------------------------------------------------------------------
// The flow
// ---------------------------------------------------------------------------

/// One line the mod-installer relay produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayLine {
    /// The text the installer printed.
    pub text: String,
    /// Whether the relay surfaced it as a question waiting for a typed answer.
    pub question: bool,
}

/// A finished relay run.
#[derive(Debug, Clone, Default)]
pub struct RelayFinished {
    /// The installer exited `0` and was not cancelled or timed out.
    pub success: bool,
    /// The allowlisted env captured from its printed `%command%` lines.
    pub captured: CapturedEnv,
}

/// The mod-installer relay the HelixSR flow drives.
///
/// `stores::mod_install::InstallRun` implements this through the app's adapter
/// (and the tests' fake); the flow owns the prompt policy, the relay owns the
/// process. Keeping the seam here is what keeps `platform`'s **production** build
/// free of `stores` and SQLite — `stores` is only a dev-dependency, used to drive
/// this flow against the real PTY relay in the crate's own tests.
pub trait Relay {
    /// The next line, or `None` at the end of the stream.
    fn next_line(&self) -> Result<Option<RelayLine>, String>;

    /// Answer the question the last line asked.
    fn answer(&self, line: &str) -> Result<(), String>;

    /// Drain the run and report its verdict.
    fn finish(&self) -> Result<RelayFinished, String>;
}

/// What a finished HelixSR install produced.
#[derive(Debug, Clone)]
pub struct InstallOutcome {
    /// Whether the installer succeeded and a manifest was written.
    pub installed: bool,
    /// The derived ledger, when the install succeeded.
    pub manifest: Option<ModManifest>,
    /// The allowlisted env captured from the installer's printed lines.
    pub captured: CapturedEnv,
}

/// Why a HelixSR install could not run or could not be recorded.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    Plan(#[from] PlanError),

    #[error("the installer relay failed: {0}")]
    Relay(String),

    #[error(transparent)]
    Record(#[from] RecordError),

    #[error(transparent)]
    Mod(#[from] ModError),

    #[error("a mod is already recorded in {}; uninstall it first", .path.display())]
    AlreadyInstalled { path: PathBuf },

    #[error(
        "the installer asked a prompt Pita Launcher does not recognise, so it will not guess: {line}"
    )]
    UnrecognisedPrompt { line: String },
}

/// Drive a relay to the end of its stream, answering the mode and routine
/// prompts.
///
/// The mode prompt is answered with the pick whether the relay surfaced it as a
/// question or as plain output (upstream's prompt may not end in `:`/`?`). A
/// routine question (an acknowledgment, or a `[y/n]` consent) is answered with
/// upstream's default so the install does not stall. Any other **question**
/// stops the flow with [`InstallError::UnrecognisedPrompt`]: the flow never
/// guesses a real choice, so a reworded mode prompt is surfaced to the user
/// rather than answered with a default. Plain output is ignored.
pub fn drive<R: Relay>(relay: &R, mode: HelixsrMode) -> Result<(), InstallError> {
    while let Some(line) = relay.next_line().map_err(InstallError::Relay)? {
        // Answer only a question, or the mode prompt (which upstream may print
        // as plain output rather than a `:`/`?`-terminated question).
        if !line.question && !is_mode_prompt(&line.text) {
            continue;
        }
        match prompt_answer(&line.text, mode) {
            Some(answer) => relay.answer(&answer).map_err(InstallError::Relay)?,
            None => return Err(InstallError::UnrecognisedPrompt { line: line.text }),
        }
    }
    Ok(())
}

/// Run upstream's setup and derive our ledger.
///
/// Snapshots the game directory's tree hash, starts the relay via `start`,
/// answers the installer's prompts ([`drive`]), and — when it exits cleanly —
/// turns upstream's own record into a [`ModManifest`] and writes it into the game
/// directory. The relay is started *after* the snapshot so the record-after shape
/// has an honest pre-install hash, and a game that already carries a manifest is
/// refused before the installer runs.
pub fn install<R: Relay>(
    plan: &InstallPlan,
    start: impl FnOnce() -> Result<R, InstallError>,
) -> Result<InstallOutcome, InstallError> {
    if ModManifest::is_installed(&plan.game_dir) {
        return Err(InstallError::AlreadyInstalled {
            path: plan.game_dir.clone(),
        });
    }

    let pre = tree_hash(&plan.game_dir).map_err(InstallError::Mod)?;
    let relay = start()?;
    drive(&relay, plan.mode)?;
    let finished = relay.finish().map_err(InstallError::Relay)?;

    if !finished.success {
        return Ok(InstallOutcome {
            installed: false,
            manifest: None,
            captured: finished.captured,
        });
    }

    let files = record_files(&plan.game_dir, plan.mode)?;
    let manifest = ModManifest::record_after(&plan.game_dir, MOD_NAME, &pre, &files)?;
    Ok(InstallOutcome {
        installed: true,
        manifest: Some(manifest),
        captured: finished.captured,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// A package directory holding a fixture `helixsr-setup.sh`.
    fn package(dir: &Path) -> PathBuf {
        let package = dir.join("pkg");
        write(&package.join(SETUP_SCRIPT), b"#!/bin/sh\n");
        package
    }

    fn game_dir(dir: &Path) -> PathBuf {
        let game = dir.join("Game");
        fs::create_dir_all(&game).unwrap();
        write(&game.join("game.exe"), b"the game");
        game
    }

    // -- the plan -----------------------------------------------------------

    #[test]
    fn the_plan_composes_upstreams_setup_without_yes() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(dir.path());
        let game = game_dir(dir.path());

        let form = InstallForm::new(HelixsrMode::Scaler, &package, &game);
        let plan = plan(&form).unwrap();

        assert_eq!(plan.program, SETUP_SCRIPT);
        assert_eq!(plan.args, vec![game.to_string_lossy().into_owned()]);
        assert!(
            !plan.args.iter().any(|arg| arg == "--yes"),
            "the mode choice needs the prompt, so `--yes` is never passed"
        );
        assert_eq!(plan.cwd, package);
        assert_eq!(plan.mode, HelixsrMode::Scaler);
        assert_eq!(
            plan.path_env("/usr/bin"),
            format!("{}:/usr/bin", package.display())
        );
        assert_eq!(plan.path_env(""), package.display().to_string());
    }

    #[test]
    fn a_package_without_the_setup_script_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let game = game_dir(dir.path());

        let error = plan(&InstallForm::new(HelixsrMode::Scaler, &empty, &game)).unwrap_err();
        assert!(matches!(error, PlanError::MissingSetup { .. }));
        assert!(error.to_string().contains(SETUP_SCRIPT));
    }

    #[test]
    fn a_missing_game_directory_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(dir.path());
        let error = plan(&InstallForm::new(
            HelixsrMode::Scaler,
            &package,
            dir.path().join("gone"),
        ))
        .unwrap_err();
        assert!(matches!(error, PlanError::MissingGameDir { .. }));
    }

    // -- the prompt policy --------------------------------------------------

    #[test]
    fn the_mode_prompt_is_recognised_and_answered_with_the_pick() {
        assert!(is_mode_prompt("Install HelixSR? [s/f/r/n]:"));
        assert!(is_mode_prompt("  install? [s/f/n]"));
        assert!(!is_mode_prompt("Press ENTER to continue"));
        assert!(!is_mode_prompt("Downloading the NVIDIA network…"));

        assert_eq!(mode_answer(HelixsrMode::Scaler), "s");
        assert_eq!(mode_answer(HelixsrMode::Fsr31Dropin), "f");

        // A mode prompt gets the pick, and is never treated as routine.
        assert_eq!(
            prompt_answer("Install HelixSR? [s/f/r/n]:", HelixsrMode::Fsr31Dropin),
            Some("f".to_string())
        );
        assert!(!is_routine_prompt("Install HelixSR? [s/f/r/n]:"));
    }

    #[test]
    fn a_routine_prompt_is_answered_with_the_default() {
        // The two shapes upstream answers non-interactively under `--yes`: an
        // acknowledgment and a `[y/n]` consent question.
        assert!(is_routine_prompt("Press ENTER to continue"));
        assert!(is_routine_prompt("press return when ready"));
        assert!(is_routine_prompt("Download the NVIDIA network now? [y/n]:"));
        assert!(is_routine_prompt("[Y/n]"));

        // A routine prompt gets upstream's default (an empty line = ENTER).
        assert_eq!(
            prompt_answer("Download now? [y/n]:", HelixsrMode::Scaler),
            Some(String::new()),
            "a routine prompt is answered, not errored"
        );
        assert_eq!(
            prompt_answer("Press ENTER to continue", HelixsrMode::Scaler),
            Some(String::new())
        );
        // A question shape the flow does not recognise is not answered.
        assert_eq!(
            prompt_answer("Choose a render backend [a/b]:", HelixsrMode::Scaler),
            None
        );
    }

    // -- the record ---------------------------------------------------------

    #[test]
    fn the_scaler_record_lists_files_and_discovers_the_backups() {
        let dir = tempfile::tempdir().unwrap();
        let game = game_dir(dir.path());
        write(&game.join("dxgi.dll"), b"the mod's dll");
        write(
            &game.join(SCALER_BACKUP_DIR).join("dxgi.dll"),
            b"the original",
        );
        write(
            &game.join(SCALER_RECORD),
            b"dxgi.dll\nHelixSR-Scaler/helixsr.dll\n",
        );

        let files = record_files(&game, HelixsrMode::Scaler).unwrap();
        let by_path = |path: &str| files.iter().find(|f| f.path == path).unwrap();
        assert_eq!(
            by_path("dxgi.dll").backup.as_deref(),
            Some(game.join(SCALER_BACKUP_DIR).join("dxgi.dll").as_path())
        );
        assert_eq!(by_path("HelixSR-Scaler/helixsr.dll").backup, None);
        assert!(files.iter().any(|f| f.path == SCALER_RECORD));
    }

    #[test]
    fn the_dropin_record_reads_the_json_and_the_original_dll() {
        let dir = tempfile::tempdir().unwrap();
        let game = game_dir(dir.path());
        write(&game.join("amd_fidelityfx_dx12.dll"), b"helixsr drop-in");
        write(
            &game.join("amd_fidelityfx_dx12.dll.original.dll"),
            b"the game's fsr",
        );
        write(
            &game.join(DROPIN_RECORD),
            br#"{ "files": ["amd_fidelityfx_dx12.dll"], "note": "extra fields are fine" }"#,
        );

        let files = record_files(&game, HelixsrMode::Fsr31Dropin).unwrap();
        let dll = files
            .iter()
            .find(|f| f.path == "amd_fidelityfx_dx12.dll")
            .unwrap();
        assert_eq!(
            dll.backup.as_deref(),
            Some(game.join("amd_fidelityfx_dx12.dll.original.dll").as_path())
        );
        assert!(files.iter().any(|f| f.path == DROPIN_RECORD));
    }

    #[test]
    fn an_absolute_record_path_and_a_missing_record_are_handled() {
        let dir = tempfile::tempdir().unwrap();
        let game = game_dir(dir.path());
        // No record at all: a loud, named miss.
        let error = record_files(&game, HelixsrMode::Scaler).unwrap_err();
        assert!(
            matches!(error, RecordError::MissingRecord { .. }),
            "{error}"
        );

        // An absolute path under the game directory is normalised to relative.
        write(&game.join("dxgi.dll"), b"x");
        write(
            &game.join(SCALER_RECORD),
            format!("{}\n", game.join("dxgi.dll").display()).as_bytes(),
        );
        let files = record_files(&game, HelixsrMode::Scaler).unwrap();
        assert!(files.iter().any(|f| f.path == "dxgi.dll"));

        // A path that tries to escape is refused.
        write(&game.join(SCALER_RECORD), b"../escape.dll\n");
        let error = record_files(&game, HelixsrMode::Scaler).unwrap_err();
        assert!(matches!(error, RecordError::UnsafePath { .. }), "{error}");
    }

    #[test]
    fn a_malformed_dropin_record_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let game = game_dir(dir.path());
        write(&game.join(DROPIN_RECORD), b"not json");
        let error = record_files(&game, HelixsrMode::Fsr31Dropin).unwrap_err();
        assert!(
            matches!(error, RecordError::MalformedRecord { .. }),
            "{error}"
        );
    }

    #[test]
    fn derive_manifest_records_and_restores_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let game = game_dir(dir.path());
        // The game's own DLL, present before the install.
        write(&game.join("dxgi.dll"), b"the original");
        let pre = tree_hash(&game).unwrap();

        // Upstream installs: it moves dxgi.dll into its own backup dir, writes its
        // replacement, adds a file, and writes its record.
        fs::create_dir_all(game.join(SCALER_BACKUP_DIR)).unwrap();
        fs::rename(
            game.join("dxgi.dll"),
            game.join(SCALER_BACKUP_DIR).join("dxgi.dll"),
        )
        .unwrap();
        write(&game.join("dxgi.dll"), b"the mod's dll");
        write(&game.join("helixsr.ini"), b"[HelixSR]\n");
        write(&game.join(SCALER_RECORD), b"dxgi.dll\nhelixsr.ini\n");

        let manifest = derive_manifest(&game, HelixsrMode::Scaler, &pre).unwrap();
        assert_eq!(manifest.mod_name, MOD_NAME);
        assert_eq!(manifest.pre_install_tree_hash, pre);
        assert!(manifest.verify(&game).ok(), "{:?}", manifest.verify(&game));
        assert_eq!(
            fs::read(
                game.join(pitagames_mods::manifest::BACKUP_DIR)
                    .join("dxgi.dll")
            )
            .unwrap(),
            b"the original"
        );

        // Restore puts the game directory back byte-for-byte.
        let report = ModManifest::restore(&game).unwrap();
        assert!(report.tree_hash_ok, "{report:?}");
        assert_eq!(tree_hash(&game).unwrap(), pre);
        assert_eq!(fs::read(game.join("dxgi.dll")).unwrap(), b"the original");
        assert!(!game.join("helixsr.ini").exists());
        assert!(!game.join(SCALER_RECORD).exists());
    }

    // -- the flow, over a scripted relay ------------------------------------

    /// A relay that replays a scripted transcript and records what the flow types.
    struct Scripted {
        lines: Vec<RelayLine>,
        at: Mutex<usize>,
        answers: Mutex<Vec<String>>,
        success: bool,
    }

    impl Scripted {
        fn new(lines: Vec<RelayLine>, success: bool) -> Self {
            Self {
                lines,
                at: Mutex::new(0),
                answers: Mutex::new(Vec::new()),
                success,
            }
        }
    }

    impl Relay for Scripted {
        fn next_line(&self) -> Result<Option<RelayLine>, String> {
            let mut at = self.at.lock().unwrap();
            let line = self.lines.get(*at).cloned();
            *at += 1;
            Ok(line)
        }
        fn answer(&self, line: &str) -> Result<(), String> {
            self.answers.lock().unwrap().push(line.to_string());
            Ok(())
        }
        fn finish(&self) -> Result<RelayFinished, String> {
            Ok(RelayFinished {
                success: self.success,
                captured: CapturedEnv::default(),
            })
        }
    }

    fn question(text: &str) -> RelayLine {
        RelayLine {
            text: text.to_string(),
            question: true,
        }
    }

    fn output(text: &str) -> RelayLine {
        RelayLine {
            text: text.to_string(),
            question: false,
        }
    }

    #[test]
    fn the_flow_answers_the_routine_download_prompt() {
        // Story 13: the installer's routine prompts are answered for the gamer,
        // so a real install does not stall. A `[y/n]` consent gets the default.
        let relay = Scripted::new(
            vec![
                output("HelixSR setup"),
                question("Download the NVIDIA network now? [y/n]:"),
                output("Downloading…"),
                question("Install HelixSR? [s/f/r/n]:"),
                output("Done."),
            ],
            true,
        );
        drive(&relay, HelixsrMode::Fsr31Dropin).unwrap();

        let answers = relay.answers.lock().unwrap().clone();
        assert_eq!(
            answers,
            vec![String::new(), "f".to_string()],
            "the routine prompt gets the default; the mode prompt the pick"
        );
    }

    #[test]
    fn the_flow_answers_the_mode_prompt_and_ignores_plain_output() {
        let relay = Scripted::new(
            vec![
                output("HelixSR setup"),
                output("Downloading…"),
                question("Install HelixSR? [s/f/r/n]:"),
                output("Done."),
            ],
            true,
        );
        drive(&relay, HelixsrMode::Fsr31Dropin).unwrap();

        let answers = relay.answers.lock().unwrap().clone();
        assert_eq!(
            answers,
            vec!["f".to_string()],
            "only the mode prompt is answered; plain output is ignored"
        );
    }

    #[test]
    fn an_unrecognised_prompt_is_surfaced_rather_than_defaulted() {
        // A reworded mode prompt (or any question the flow cannot place) must
        // not be answered with ENTER — that would silently accept the
        // recommended mode, the very thing `--yes` was rejected for.
        let relay = Scripted::new(
            vec![
                output("HelixSR setup"),
                question("Choose the render backend [a/b]:"),
                output("Done."),
            ],
            true,
        );
        let error = drive(&relay, HelixsrMode::Scaler).unwrap_err();
        assert!(
            matches!(error, InstallError::UnrecognisedPrompt { .. }),
            "{error}"
        );
        assert!(
            relay.answers.lock().unwrap().is_empty(),
            "nothing was typed for the unrecognised prompt"
        );
    }

    #[test]
    fn the_flow_answers_a_mode_prompt_the_relay_reported_as_output() {
        // Upstream's prompt may not end in `:`/`?`, so the relay may hand it back
        // as a plain line; the flow still answers it.
        let relay = Scripted::new(vec![output("install? [s/f/n]")], true);
        drive(&relay, HelixsrMode::Scaler).unwrap();
        assert_eq!(relay.answers.lock().unwrap().clone(), vec!["s".to_string()]);
    }

    #[test]
    fn install_runs_the_relay_and_writes_the_derived_manifest() {
        /// A relay that asks the mode question once and, on `finish`, emulates
        /// upstream writing the tree and its record (the installer's side effect).
        struct Installing {
            game: PathBuf,
            asks: std::sync::atomic::AtomicUsize,
            answers: Mutex<Vec<String>>,
        }
        impl Relay for Installing {
            fn next_line(&self) -> Result<Option<RelayLine>, String> {
                if self.asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    Ok(Some(question("Install HelixSR? [s/f/r/n]:")))
                } else {
                    Ok(None)
                }
            }
            fn answer(&self, line: &str) -> Result<(), String> {
                self.answers.lock().unwrap().push(line.to_string());
                Ok(())
            }
            fn finish(&self) -> Result<RelayFinished, String> {
                write(&self.game.join("dxgi.dll"), b"the mod's dll");
                write(&self.game.join(SCALER_RECORD), b"dxgi.dll\n");
                Ok(RelayFinished {
                    success: true,
                    captured: CapturedEnv::default(),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let package = package(dir.path());
        let game = game_dir(dir.path());
        let plan = plan(&InstallForm::new(HelixsrMode::Scaler, &package, &game)).unwrap();
        let pre = tree_hash(&game).unwrap();

        let outcome = install(&plan, || {
            Ok(Installing {
                game: game.clone(),
                asks: std::sync::atomic::AtomicUsize::new(0),
                answers: Mutex::new(Vec::new()),
            })
        })
        .unwrap();

        assert!(outcome.installed);
        let manifest = outcome.manifest.expect("a manifest");
        assert_eq!(manifest.pre_install_tree_hash, pre);
        assert!(ModManifest::is_installed(&game));
        // The derived ledger restores the game directory.
        let report = ModManifest::restore(&game).unwrap();
        assert!(report.tree_hash_ok, "{report:?}");
        assert_eq!(tree_hash(&game).unwrap(), pre);
    }

    #[test]
    fn install_refuses_when_a_manifest_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(dir.path());
        let game = game_dir(dir.path());
        let plan = plan(&InstallForm::new(HelixsrMode::Scaler, &package, &game)).unwrap();

        let pre = tree_hash(&game).unwrap();
        write(&game.join("dxgi.dll"), b"x");
        write(&game.join(SCALER_RECORD), b"dxgi.dll\n");
        ModManifest::record_after(
            &game,
            MOD_NAME,
            &pre,
            &record_files(&game, HelixsrMode::Scaler).unwrap(),
        )
        .unwrap();

        let error = install(&plan, || Ok(Scripted::new(vec![], true))).unwrap_err();
        assert!(
            matches!(error, InstallError::AlreadyInstalled { .. }),
            "{error}"
        );
    }

    #[test]
    fn a_failed_install_writes_no_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(dir.path());
        let game = game_dir(dir.path());
        let plan = plan(&InstallForm::new(HelixsrMode::Scaler, &package, &game)).unwrap();

        let outcome = install(&plan, || Ok(Scripted::new(vec![output("boom")], false))).unwrap();
        assert!(!outcome.installed);
        assert!(outcome.manifest.is_none());
        assert!(!ModManifest::is_installed(&game));
    }
}
