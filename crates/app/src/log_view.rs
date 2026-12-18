//! The Logs screen: list `<data>/logs`, tail one file, filter the tail.
//!
//! Reading and tailing live in `platform::logs` (framework-free); this module
//! only renders and forwards clicks. Everything is read-only — the screen never
//! writes, rotates or deletes a log.
//!
//! The layout follows the Penpot "Logs" board: a Fredoka title and muted
//! description with the log-file summary pill, a toolbar with the directory path
//! and its actions, then a two-column workspace with the file-list card on the
//! left and the log viewer card on the right. Every colour and type step comes
//! from the root design tokens, so the console shell's scale and hit floor apply
//! without a separate branch.

use std::path::{Path, PathBuf};

use dioxus::prelude::*;
use pitagames_core::i18n::t;
use pitagames_core::paths;

use pitagames_platform::logs::{self, LogFile, Tail};

use crate::copy::CopyButton;
use crate::format;

/// Lines read from the end of a file.
const TAIL_LINES: usize = 2000;
/// Lines rendered before the "showing the last …" note appears.
const MAX_SHOWN: usize = 400;

// Page layout: 64 px gutters on the 1920 board, scaled with the shell's UI
// scale so the console shell keeps its 10-foot spacing.
const PAGE_STYLE: &str = "display:flex;flex-direction:column;gap:16px;padding:16px calc(64px * var(--ui-scale, 1)) 24px;height:100%;min-height:0;box-sizing:border-box;font-family:var(--font-body);";

// Intro bar: title + description on the left, raised file-count pill on the
// right, aligned to the bottom of the copy.
const INTRO_STYLE: &str =
    "display:flex;align-items:flex-end;justify-content:space-between;gap:32px;flex-wrap:wrap;";
const INTRO_COPY_STYLE: &str = "display:flex;flex-direction:column;gap:8px;flex:1;min-width:260px;";
const TITLE_STYLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.1;letter-spacing:-0.6px;color:var(--text);";
const DESCRIPTION_STYLE: &str = "margin:0;font-family:var(--font-body);font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);";
const SUMMARY_PILL_STYLE: &str = "flex:none;display:inline-flex;align-items:center;justify-content:center;padding:12px 16px;border-radius:999px;background:var(--card);border:1px solid var(--border);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.5;color:var(--text);white-space:nowrap;";

// Toolbar: the log directory on the left, its pill actions on the right.
const TOOLBAR_STYLE: &str =
    "display:flex;align-items:center;justify-content:space-between;gap:16px;flex-wrap:wrap;";
const TOOLBAR_PATH_GROUP_STYLE: &str =
    "display:flex;align-items:center;gap:12px;flex-wrap:wrap;flex:1;min-width:0;";
const TOOLBAR_PATH_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-body);font-weight:500;line-height:1.4;color:var(--text-muted);overflow-wrap:anywhere;";
const TOOLBAR_ACTIONS_STYLE: &str =
    "display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-left:auto;";

// Pill buttons: outlined for secondary actions, cream filled for the primary
// one, all carrying the shell's hit floor.
const OUTLINED_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:12px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;";
const FILLED_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:12px 24px;border-radius:999px;border:1px solid var(--border);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;";

// Error banner: one surface strip in the danger tone.
const ERROR_STYLE: &str = "padding:12px 16px;border-radius:16px;border:1px solid var(--danger);background:var(--card);color:var(--danger);font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;overflow-wrap:anywhere;";

// Two-column workspace: file list card on the left, viewer card on the right.
const WORKSPACE_STYLE: &str = "display:flex;align-items:stretch;gap:24px;flex:1;min-height:0;";
const LIST_CARD_STYLE: &str = "display:flex;flex-direction:column;gap:12px;width:400px;flex:0 0 400px;padding:16px 24px;background:var(--card);border:1px solid var(--border);border-radius:16px;box-sizing:border-box;min-height:0;";
const CARD_HEAD_STYLE: &str =
    "display:flex;align-items:center;justify-content:space-between;gap:16px;min-width:0;";
const CARD_TITLE_STYLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);";
const CARD_CAPTION_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);white-space:nowrap;";
const FILE_LIST_STYLE: &str =
    "display:flex;flex-direction:column;gap:12px;flex:1;min-height:0;overflow-y:auto;";
const EMPTY_NOTE_STYLE: &str = "padding:24px 0;font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.5;color:var(--text-muted);";
const FILE_NAME_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);overflow-wrap:anywhere;";
const FILE_META_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";
const LIST_NOTE_STYLE: &str = "margin-top:auto;font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";

const VIEWER_CARD_STYLE: &str = "display:flex;flex-direction:column;gap:12px;flex:1;min-width:0;min-height:0;padding:16px 24px;background:var(--card);border:1px solid var(--border);border-radius:16px;box-sizing:border-box;";
const VIEWER_HEAD_STYLE: &str = "display:flex;align-items:center;justify-content:space-between;gap:16px;flex-wrap:wrap;min-width:0;";
const VIEWER_PATH_STYLE: &str = "flex:1;min-width:0;font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);overflow-wrap:anywhere;";
const FILTER_ROW_STYLE: &str =
    "display:flex;align-items:center;gap:16px;flex-wrap:wrap;min-width:0;";
const FILTER_INPUT_STYLE: &str = "flex:1;min-width:180px;box-sizing:border-box;min-height:var(--hit-min);padding:8px 16px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;outline:none;";
const FILTER_STATUS_STYLE: &str = "flex:none;font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";
const LOG_BOX_STYLE: &str = "flex:1;min-height:260px;margin:0;overflow:auto;box-sizing:border-box;padding:16px;border-radius:16px;background:var(--bg);border:1px solid var(--border);color:var(--text-secondary);font-family:monospace;font-size:var(--text-caption);line-height:1.5;white-space:pre-wrap;overflow-wrap:anywhere;user-select:text;";
const READONLY_NOTE_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";

#[derive(Props, Clone, PartialEq)]
pub struct LogsViewProps {
    /// `<data>/logs`; `None` when there is no data directory (`HOME` unset).
    pub dir: Option<PathBuf>,
}

/// The log directory, a file list, and the tail of the selected file.
#[allow(non_snake_case)]
pub fn LogsView(props: LogsViewProps) -> Element {
    let dir = props.dir.clone();

    let files = use_signal(Vec::<LogFile>::new);
    let mut selected = use_signal(|| None::<String>);
    let tail = use_signal(|| None::<Tail>);
    let mut filter = use_signal(String::new);
    let error = use_signal(String::new);

    // Load once, on mount; a later Refresh re-runs the same read.
    let dir_future = dir.clone();
    use_future(move || {
        let dir = dir_future.clone();
        async move {
            if let Some(dir) = dir.as_deref() {
                reload(dir, selected, files, tail, error);
            }
        }
    });

    let dir_display = dir
        .as_ref()
        .map(|dir| dir.display().to_string())
        .unwrap_or_else(|| t("logs.no_data_dir").to_string());
    let dir_path_display = dir
        .as_deref()
        .map(display_path)
        .unwrap_or_else(|| t("logs.no_data_dir").to_string());
    let file_rows = files();
    let file_count = file_rows.len();
    let current = selected();
    let error_text = error();
    let needle = filter().to_lowercase();

    let file_count_pill = if file_count == 1 {
        t("penpot.logs.file_count_one").to_string()
    } else {
        t("penpot.logs.file_count_other").replace("{count}", &file_count.to_string())
    };
    let files_caption = if file_count == 1 {
        t("penpot.logs.files_caption_one").to_string()
    } else {
        t("penpot.logs.files_caption_other").replace("{count}", &file_count.to_string())
    };
    let selected_path = match (dir.as_deref(), current.as_deref()) {
        (Some(dir), Some(name)) => display_path(&dir.join(name)),
        (Some(dir), None) => display_path(dir),
        (None, _) => dir_path_display.clone(),
    };

    // Filter in memory: `tail` already read a bounded window from disk.
    let mut lines: Vec<String> = tail
        .read()
        .as_ref()
        .map(|value| {
            value
                .lines
                .iter()
                .filter(|line| needle.is_empty() || line.to_lowercase().contains(&needle))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let matched = lines.len();
    if lines.len() > MAX_SHOWN {
        lines = lines.split_off(lines.len() - MAX_SHOWN);
    }
    let shown = lines.len();
    let tail_text = lines.join("\n");
    let truncated = tail.read().as_ref().is_some_and(|value| value.truncated);
    let summary = if current.is_none() {
        t("logs.select").to_string()
    } else if shown == 0 {
        if needle.is_empty() {
            t("logs.empty").to_string()
        } else {
            t("logs.no_match").replace("{query}", &filter())
        }
    } else if shown < matched || truncated {
        t("logs.showing_last").replace("{shown}", &shown.to_string())
    } else {
        t("logs.lines").replace("{shown}", &shown.to_string())
    };

    let refresh_dir = dir.clone();
    let open_dir = dir.clone();
    let now = time::OffsetDateTime::now_utc();

    rsx! {
        div {
            style: PAGE_STYLE,

            // Intro bar: page title + subtitle on the left, file-count pill on
            // the right.
            div {
                style: INTRO_STYLE,
                div {
                    style: INTRO_COPY_STYLE,
                    h1 {
                        style: TITLE_STYLE,
                        {t("logs.title")}
                    }
                    p {
                        style: DESCRIPTION_STYLE,
                        {t("logs.description")}
                    }
                }
                div {
                    style: SUMMARY_PILL_STYLE,
                    "{file_count_pill}"
                }
            }

            // Toolbar: the log directory (with its copy action) on the left and
            // Open folder / Refresh on the right.
            div {
                style: TOOLBAR_STYLE,
                div {
                    style: TOOLBAR_PATH_GROUP_STYLE,
                    span {
                        style: TOOLBAR_PATH_STYLE,
                        "{dir_path_display}"
                    }
                    CopyButton { text: dir_display.clone() }
                }
                div {
                    style: TOOLBAR_ACTIONS_STYLE,
                    if dir.is_some() {
                        button {
                            onclick: move |_| {
                                if let Some(dir) = open_dir.as_deref() {
                                    open_folder(dir, error);
                                }
                            },
                            style: OUTLINED_BUTTON_STYLE,
                            {t("logs.open_folder")}
                        }
                    }
                    button {
                        onclick: move |_| {
                            if let Some(dir) = refresh_dir.as_deref() {
                                reload(dir, selected, files, tail, error);
                            }
                        },
                        style: FILLED_BUTTON_STYLE,
                        {t("action.refresh")}
                    }
                }
            }

            if !error_text.is_empty() {
                div {
                    role: "alert",
                    style: ERROR_STYLE,
                    "{error_text}"
                }
            }

            // Workspace: the log-file list card on the left, the viewer card on
            // the right. The empty state stays inside the same two cards so the
            // layout never collapses to a bare box.
            div {
                style: WORKSPACE_STYLE,

                div {
                    style: LIST_CARD_STYLE,
                    div {
                        style: CARD_HEAD_STYLE,
                        h2 {
                            style: CARD_TITLE_STYLE,
                            {t("penpot.logs.files_title")}
                        }
                        span {
                            style: CARD_CAPTION_STYLE,
                            "{files_caption}"
                        }
                    }

                    div {
                        style: FILE_LIST_STYLE,
                        if file_rows.is_empty() {
                            div {
                                style: EMPTY_NOTE_STYLE,
                                {t("logs.no_logs")}
                            }
                        } else {
                            for file in file_rows {
                                {
                                    let name = file.name.clone();
                                    let is_current = current.as_deref() == Some(name.as_str());
                                    let read_dir = dir.clone();
                                    let modified = file
                                        .modified
                                        .map(time::OffsetDateTime::from)
                                        .map(|at| format::log_time(at, now))
                                        .unwrap_or_else(|| t("logs.unknown_time").to_string());
                                    let size = format::human_bytes(file.size);
                                    let kind = file.kind.label();
                                    rsx! {
                                        button {
                                            key: "{name}",
                                            onclick: move |_| {
                                                if let Some(dir) = read_dir.as_deref() {
                                                    read_tail(dir, &name, tail, error);
                                                }
                                                selected.set(Some(name.clone()));
                                            },
                                            style: file_style(is_current),
                                            span {
                                                style: FILE_NAME_STYLE,
                                                "{file.name}"
                                            }
                                            span {
                                                style: FILE_META_STYLE,
                                                "{kind} · {size} · {modified}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    span {
                        style: LIST_NOTE_STYLE,
                        {t("penpot.logs.list_note")}
                    }
                }

                div {
                    style: VIEWER_CARD_STYLE,

                    div {
                        style: VIEWER_HEAD_STYLE,
                        span {
                            style: VIEWER_PATH_STYLE,
                            "{selected_path}"
                        }
                        CopyButton { text: tail_text.clone(), label: t("logs.copy_tail").to_string() }
                    }

                    div {
                        style: FILTER_ROW_STYLE,
                        input {
                            "aria-label": t("logs.filter"),
                            placeholder: t("logs.filter"),
                            value: "{filter}",
                            oninput: move |event| filter.set(event.value()),
                            style: FILTER_INPUT_STYLE,
                        }
                        span {
                            "aria-live": "polite",
                            style: FILTER_STATUS_STYLE,
                            "{summary}"
                        }
                    }

                    pre {
                        style: LOG_BOX_STYLE,
                        "{tail_text}"
                    }

                    span {
                        style: READONLY_NOTE_STYLE,
                        {t("penpot.logs.readonly_note")}
                    }
                }
            }
        }
    }
}

/// Re-list the directory and keep the selection when it still exists.
fn reload(
    dir: &Path,
    mut selected: Signal<Option<String>>,
    mut files: Signal<Vec<LogFile>>,
    mut tail: Signal<Option<Tail>>,
    mut error: Signal<String>,
) {
    let listed = logs::list(dir);
    let keep = selected.read().clone();
    let name = keep
        .filter(|name| listed.iter().any(|file| &file.name == name))
        .or_else(|| listed.first().map(|file| file.name.clone()));
    files.set(listed);
    selected.set(name.clone());

    match name {
        Some(name) => read_tail(dir, &name, tail, error),
        None => {
            tail.set(None);
            error.set(String::new());
        }
    }
}

/// Read one file's tail, turning a read failure into a visible message.
fn read_tail(dir: &Path, name: &str, mut tail: Signal<Option<Tail>>, mut error: Signal<String>) {
    let path = dir.join(name);
    match logs::tail(&path, TAIL_LINES, None) {
        Ok(value) => {
            tail.set(Some(value));
            error.set(String::new());
        }
        Err(source) => {
            tail.set(None);
            error.set(
                t("logs.read_error")
                    .replace("{path}", &path.display().to_string())
                    .replace("{error}", &source.to_string()),
            );
        }
    }
}

/// Ask the desktop to open the log folder; a missing file manager is a message.
fn open_folder(dir: &Path, mut error: Signal<String>) {
    match std::process::Command::new("xdg-open").arg(dir).spawn() {
        Ok(_) => error.set(String::new()),
        Err(source) => error.set(
            t("logs.open_error")
                .replace("{path}", &dir.display().to_string())
                .replace("{error}", &source.to_string()),
        ),
    }
}

/// Show a path under `$HOME` as `~/…`, matching the rest of the launcher's
/// display paths while keeping the real path for copy and open actions.
fn display_path(path: &Path) -> String {
    if let Some(home) = paths::home_dir()
        && let Ok(rest) = path.strip_prefix(&home)
    {
        if rest.as_os_str().is_empty() {
            return "~".to_string();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

/// A nested file row: dark at rest, raised with a cream border when selected.
fn file_style(current: bool) -> &'static str {
    if current {
        "display:flex;flex-direction:column;gap:4px;align-items:flex-start;text-align:left;width:100%;box-sizing:border-box;padding:10px 14px;border-radius:12px;border:2px solid var(--sticker);background:var(--raised);cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);font-family:var(--font-body);"
    } else {
        "display:flex;flex-direction:column;gap:4px;align-items:flex-start;text-align:left;width:100%;box-sizing:border-box;padding:10px 14px;border-radius:12px;border:1px solid var(--border);background:var(--bg);cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);font-family:var(--font-body);"
    }
}
