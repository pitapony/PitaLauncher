//! The HelixSR install flow, driven through the real PTY relay (ticket #53).
//!
//! `platform::helixsr_install` composes the command, answers upstream's prompts
//! and derives our ledger. The relay that actually runs the process is
//! [`stores::mod_install::InstallRun`] — the app's adapter implements
//! [`Relay`](pitagames_platform::helixsr_install::Relay) over it. This test wires
//! the two together with a **fake `helixsr-setup.sh` on `PATH`** (the house
//! fake-CLI pattern in `stores::cli`): it asserts the argv (the game directory
//! reached the script), the three-way prompt policy (an ENTER courtesy answered
//! by the relay, a routine `[y/n]` question answered with the default, the mode
//! answer, and an unrecognised question surfaced rather than guessed), and the
//! manifest derived from upstream's own record.
//!
//! A `tempfile` tree and POSIX `sh` only — no GPU, no game, no package download
//! and no network.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pitagames_mods::CapturedEnv;
use pitagames_mods::manifest::ModManifest;
use pitagames_platform::compat::HelixsrMode;
use pitagames_platform::helixsr_install::{
    InstallError, InstallForm, Relay, RelayFinished, RelayLine, SCALER_RECORD, install, plan,
};
use pitagames_stores::cli::CliOptions;
use pitagames_stores::mod_install::{InstallRun, InstallStep};

/// A fake upstream setup: it takes the game directory as `$1`, prints an ENTER
/// courtesy, a routine `[y/n]` consent question and the per-game mode question,
/// echoes the answers, then writes the tree and upstream's **own** record — the
/// Scaler's `.files` ledger, or the drop-in's JSON plus a `.original.dll`.
///
/// The courtesy ("press ENTER") is answered by the relay itself; the routine
/// question gets upstream's default and the mode prompt the pick. A shape the
/// flow cannot place is surfaced instead (see [`FAKE_SETUP_UNKNOWN_PROMPT`]).
const FAKE_SETUP: &str = r#"#!/bin/sh
game="$1"
echo "HelixSR setup target $game"
printf 'Press ENTER to continue'
read _enter
printf 'Download the NVIDIA network now? [y/n]: '
read download
echo "download=$download"
printf 'Install HelixSR? [s/f/r/n]: '
read mode
echo "you chose: $mode"
if [ "$mode" = "f" ]; then
  mv "$game/amd_fidelityfx_dx12.dll" "$game/amd_fidelityfx_dx12.dll.original.dll"
  echo "helixsr dropin" > "$game/amd_fidelityfx_dx12.dll"
  printf '{"files":["amd_fidelityfx_dx12.dll"]}\n' > "$game/helixsr-install.json"
else
  mkdir -p "$game/HelixSR-Scaler-backup"
  mv "$game/dxgi.dll" "$game/HelixSR-Scaler-backup/dxgi.dll"
  echo "helixsr scaler" > "$game/dxgi.dll"
  echo "[HelixSR]" > "$game/helixsr.ini"
  printf 'dxgi.dll\nhelixsr.ini\n' > "$game/HelixSR-Scaler.files"
fi
echo done
"#;

/// The app's adapter, in miniature: `InstallRun` behind the `Relay` seam.
struct RunAdapter {
    run: InstallRun,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Relay for RunAdapter {
    fn next_line(&self) -> Result<Option<RelayLine>, String> {
        self.run
            .next()
            .map(|step| {
                step.map(|step| {
                    let (text, question) = match step {
                        InstallStep::Line(text) | InstallStep::Continued(text) => (text, false),
                        InstallStep::Prompt { text, .. } => (text, true),
                    };
                    if let Ok(mut lines) = self.lines.lock() {
                        lines.push(text.clone());
                    }
                    RelayLine { text, question }
                })
            })
            .map_err(|error| error.to_string())
    }

    fn answer(&self, line: &str) -> Result<(), String> {
        self.run.answer(line).map_err(|error| error.to_string())
    }

    fn finish(&self) -> Result<RelayFinished, String> {
        self.run
            .finish()
            .map(|outcome| RelayFinished {
                success: outcome.success,
                captured: outcome.captured,
            })
            .map_err(|error| error.to_string())
    }
}

/// A fake upstream setup whose only question is one the flow does **not**
/// recognise — a reworded mode prompt. It must be surfaced rather than answered,
/// so the install fails instead of silently accepting the recommended mode.
const FAKE_SETUP_UNKNOWN_PROMPT: &str = r#"#!/bin/sh
echo "HelixSR setup target $1"
printf 'Choose the render backend [a/b]: '
read backend
echo "backend=$backend"
"#;

/// Write `script` as the package's own `helixsr-setup.sh`, executable, so the
/// bare program resolves through `PATH` (the house fake-CLI pattern).
fn package_with(dir: &Path, script: &str) -> PathBuf {
    let package = dir.join("pkg");
    fs::create_dir_all(&package).unwrap();
    let path = package.join("helixsr-setup.sh");
    fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
    }
    package
}

/// The package holding the happy-path [`FAKE_SETUP`].
fn package_with_fake(dir: &Path) -> PathBuf {
    package_with(dir, FAKE_SETUP)
}

/// A game directory carrying its own `dxgi.dll` (the Scaler's replace target) and
/// its own `amd_fidelityfx_dx12.dll` (the drop-in's).
fn game_dir(dir: &Path) -> PathBuf {
    let game = dir.join("Game");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("game.exe"), b"the game").unwrap();
    fs::write(game.join("dxgi.dll"), b"the game's own dxgi").unwrap();
    fs::write(game.join("amd_fidelityfx_dx12.dll"), b"the game's own fsr").unwrap();
    game
}

/// Options whose `PATH` starts with the package directory, so the bare
/// `helixsr-setup.sh` resolves to the fake (and the rest of `PATH` survives, so
/// the script's own `mkdir`/`mv` work). Logging is off so the transcript cannot
/// pollute the game tree the ledger is derived from.
fn options(plan: &pitagames_platform::helixsr_install::InstallPlan) -> CliOptions {
    let inherited = std::env::var("PATH").unwrap_or_default();
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), plan.path_env(&inherited));
    CliOptions {
        log_dir: None,
        env,
        cwd: Some(plan.cwd.clone()),
        idle_timeout: None,
        hard_timeout: Some(Duration::from_secs(30)),
    }
}

#[test]
fn the_flow_installs_through_the_pty_relay_and_writes_the_derived_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_with_fake(dir.path());
    let game = game_dir(dir.path());
    let plan = plan(&InstallForm::new(HelixsrMode::Scaler, &package, &game)).unwrap();
    let pre = pitagames_mods::manifest::tree_hash(&game).unwrap();

    let lines = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&lines);
    let outcome = install(&plan, || {
        let run = InstallRun::start(&plan.program, &plan.args, &options(&plan))
            .map_err(|error| InstallError::Relay(error.to_string()))?;
        Ok(RunAdapter {
            run,
            lines: capture,
        })
    })
    .unwrap();

    // The installer succeeded and our ledger was derived from its own record.
    assert!(outcome.installed, "{outcome:?}");
    let manifest = outcome.manifest.expect("a derived manifest");
    assert_eq!(manifest.pre_install_tree_hash, pre);
    assert!(ModManifest::is_installed(&game));
    assert!(manifest.verify(&game).ok(), "{:?}", manifest.verify(&game));

    // The argv carried the game directory: the script echoed its own `$1`.
    let collected = lines.lock().unwrap().clone();
    assert!(
        collected
            .iter()
            .any(|line| line.contains(&format!("HelixSR setup target {}", game.display()))),
        "the fake saw the game dir argv: {collected:?}"
    );
    // The mode prompt was answered with the pick; the routine `[y/n]` question
    // got upstream's default (an empty line), which is what keeps the install
    // from stalling (story 13). The ENTER courtesy was answered by the relay.
    assert!(
        collected.iter().any(|line| line.contains("you chose: s")),
        "the mode answer reached the installer: {collected:?}"
    );
    assert!(
        collected.iter().any(|line| line == "download="),
        "the routine prompt was answered with the default: {collected:?}"
    );

    // The derived ledger restores the game directory byte-for-byte.
    let report = ModManifest::restore(&game).unwrap();
    assert!(report.tree_hash_ok, "{report:?}");
    assert_eq!(pitagames_mods::manifest::tree_hash(&game).unwrap(), pre);
    assert_eq!(
        fs::read(game.join("dxgi.dll")).unwrap(),
        b"the game's own dxgi"
    );
    assert!(!game.join("helixsr.ini").exists());
    assert!(!game.join(SCALER_RECORD).exists());
}

#[test]
fn the_mode_prompt_selects_the_drop_in_letter() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_with_fake(dir.path());
    let game = game_dir(dir.path());
    let plan = plan(&InstallForm::new(HelixsrMode::Fsr31Dropin, &package, &game)).unwrap();

    let lines = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&lines);
    let outcome = install(&plan, || {
        let run = InstallRun::start(&plan.program, &plan.args, &options(&plan))
            .map_err(|error| InstallError::Relay(error.to_string()))?;
        Ok(RunAdapter {
            run,
            lines: capture,
        })
    })
    .unwrap();

    assert!(outcome.installed, "{outcome:?}");
    let collected = lines.lock().unwrap().clone();
    assert!(
        collected.iter().any(|line| line.contains("you chose: f")),
        "the drop-in pick reached the installer: {collected:?}"
    );
    // The captured env is surfaced (the fake prints no `%command%`, so it is empty).
    assert_eq!(outcome.captured, CapturedEnv::default());

    // Upstream's drop-in record (the JSON + the `.original.dll`) derived our
    // ledger, and it restores the game's own FSR DLL.
    let manifest = outcome.manifest.expect("a derived manifest");
    assert!(manifest.verify(&game).ok(), "{:?}", manifest.verify(&game));
    let pre = manifest.pre_install_tree_hash.clone();
    let report = ModManifest::restore(&game).unwrap();
    assert!(report.tree_hash_ok, "{report:?}");
    assert_eq!(
        fs::read(game.join("amd_fidelityfx_dx12.dll")).unwrap(),
        b"the game's own fsr"
    );
    assert!(!game.join("helixsr-install.json").exists());
    assert_eq!(pitagames_mods::manifest::tree_hash(&game).unwrap(), pre);
}

#[test]
fn an_unrecognised_prompt_surfaces_through_the_real_relay() {
    // The safety property #53's `--yes` rejection rests on: a prompt the flow
    // cannot place (a reworded mode prompt, say) stops the install instead of
    // being answered with ENTER, so the recommended mode is never accepted by
    // accident.
    let dir = tempfile::tempdir().unwrap();
    let package = package_with(dir.path(), FAKE_SETUP_UNKNOWN_PROMPT);
    let game = game_dir(dir.path());
    let plan = plan(&InstallForm::new(HelixsrMode::Scaler, &package, &game)).unwrap();

    let lines = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&lines);
    let error = install(&plan, || {
        let run = InstallRun::start(&plan.program, &plan.args, &options(&plan))
            .map_err(|error| InstallError::Relay(error.to_string()))?;
        Ok(RunAdapter {
            run,
            lines: capture,
        })
    })
    .unwrap_err();

    assert!(
        matches!(error, InstallError::UnrecognisedPrompt { .. }),
        "{error}"
    );
    // Nothing was typed for the question, and no manifest was written.
    assert!(
        !lines
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("backend=")),
        "the installer was answered for an unrecognised question"
    );
    assert!(!ModManifest::is_installed(&game));
}
