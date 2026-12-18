//! The History screen: every session PitaGames started, newest first.
//!
//! Rows come from `launch_history` (SQLite) and are written by the play worker
//! when a session ends — including a launch that never started, whose row says
//! why. Steam launches are absent by design: Steam starts its own games and
//! keeps their playtime, so there is no session for the launcher to record.
//!
//! Read-only apart from **Clear history**, which deletes these rows only (the
//! library and profiles are untouched) and is two clicks on purpose.
//!
//! The layout follows the Penpot History board: a Fredoka title and muted
//! description with the sessions summary pill, a toolbar with the summary and
//! the clear/refresh actions, an inline confirmation strip, and a surface card
//! holding the footer-aligned session table. Every colour and type step comes
//! from the root design tokens, so the console shell's scale and hit floor
//! apply without a separate branch.

use dioxus::prelude::*;
use pitagames_core::i18n::t;
use pitagames_db::{Db, HistoryRepository, StoredLaunch};
use time::OffsetDateTime;

use crate::copy::CopyButton;
use crate::detail::DbHandle;
use crate::format;
use crate::persist;

/// Sessions the screen asks for. More than a person scrolls through; the CLI
/// can page further with `history --limit`.
const HISTORY_LIMIT: usize = 200;

// Page layout: 64 px gutters on the 1920 board, scaled with the shell's UI
// scale so the console shell keeps its 10-foot spacing.
const PAGE_STYLE: &str = "display:flex;flex-direction:column;gap:16px;padding:16px calc(64px * var(--ui-scale, 1)) 40px;min-height:0;";

// Intro bar: title + description on the left, raised summary pill on the
// right, aligned to the bottom of the copy.
const INTRO_STYLE: &str =
    "display:flex;align-items:flex-end;justify-content:space-between;gap:32px;flex-wrap:wrap;";
const INTRO_COPY_STYLE: &str = "display:flex;flex-direction:column;gap:8px;min-width:0;flex:1;";
const TITLE_STYLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.1;letter-spacing:-0.6px;color:var(--text);";
const DESCRIPTION_STYLE: &str = "margin:0;font-family:var(--font-body);font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);";
const SUMMARY_PILL_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;flex:none;padding:12px 16px;border-radius:999px;border:1px solid var(--border);background:var(--card);color:var(--text);font-size:var(--text-caption);font-weight:600;line-height:1.5;";

// Toolbar: muted session summary on the left, pill actions on the right.
const TOOLBAR_STYLE: &str =
    "display:flex;align-items:center;justify-content:space-between;gap:16px;flex-wrap:wrap;";
const TOOLBAR_SUMMARY_STYLE: &str =
    "font-size:var(--text-body);font-weight:500;line-height:1.4;color:var(--text-muted);";
const TOOLBAR_ACTIONS_STYLE: &str =
    "display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-left:auto;";

// Pill buttons: outlined pink for destructive actions, cream for the primary
// action, all carrying the shell's hit floor.
const CLEAR_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:12px 24px;border-radius:999px;border:1px solid var(--accent);background:var(--card);color:var(--accent);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);";
const CLEAR_BUTTON_DISABLED_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:12px 24px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text-disabled);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.4;cursor:default;min-height:var(--hit-min);min-width:var(--hit-min);";
const REFRESH_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:12px 24px;border-radius:999px;border:1px solid var(--border);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);";
const CONFIRM_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:8px 16px;border-radius:999px;border:1px solid var(--accent);background:var(--bg);color:var(--accent);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);";
const KEEP_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;padding:8px 16px;border-radius:999px;border:1px solid var(--border);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);";

// Inline clear-confirmation strip: title + explanation on the left, the two
// decisions on the right.
const CONFIRM_STRIP_STYLE: &str = "display:flex;align-items:center;justify-content:space-between;gap:16px;flex-wrap:wrap;padding:12px 24px;border-radius:16px;border:1px solid var(--accent);background:var(--card);";
const CONFIRM_TEXT_STYLE: &str = "display:flex;flex-direction:column;gap:4px;min-width:0;flex:1;";
const CONFIRM_TITLE_STYLE: &str =
    "font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);";
const CONFIRM_HINT_STYLE: &str =
    "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";
const CONFIRM_ACTIONS_STYLE: &str =
    "display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-left:auto;";

// Error and empty states use the same surface card as the table so the screen
// never drops to a bare box.
const ERROR_STYLE: &str = "padding:12px 16px;border-radius:16px;border:1px solid var(--danger);background:var(--card);color:var(--danger);font-size:var(--text-caption);line-height:1.4;overflow-wrap:anywhere;";
const EMPTY_STYLE: &str = "padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);color:var(--text-muted);font-size:var(--text-body);line-height:1.5;";

// History table: one surface card with an uppercase header row and nested
// dark rows. The grid columns are shared by the head and every row so the
// values line up under their headings.
const TABLE_STYLE: &str = "display:flex;flex-direction:column;gap:8px;padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);min-width:0;";
const TABLE_HEAD_STYLE: &str = "display:grid;grid-template-columns:160px minmax(0,1fr) 110px minmax(180px,340px) 150px;gap:16px;align-items:center;padding:4px 16px;";
const COL_HEAD_STYLE: &str = "font-size:var(--text-micro);font-weight:600;line-height:1.4;letter-spacing:0.08em;text-transform:uppercase;color:var(--text-muted);";
const ROW_STYLE: &str = "display:grid;grid-template-columns:160px minmax(0,1fr) 110px minmax(180px,340px) 150px;gap:16px;align-items:center;padding:14px 16px;border-radius:12px;background:var(--bg);border:1px solid var(--border);min-width:0;";
const WHEN_STYLE: &str = "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--text-muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;";
const GAME_STYLE: &str = "display:flex;flex-direction:column;gap:4px;min-width:0;";
const GAME_TITLE_STYLE: &str = "font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;";
const GAME_KEY_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;";
const MODE_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;";
const OUTCOME_STYLE: &str = "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--text);overflow-wrap:anywhere;min-width:0;";
const OUTCOME_FAILURE_STYLE: &str = "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--accent);overflow-wrap:anywhere;min-width:0;";
const TRANSCRIPT_STYLE: &str = "display:flex;align-items:center;min-width:0;";
const NO_TRANSCRIPT_STYLE: &str =
    "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";

#[derive(Props, Clone, PartialEq)]
pub struct HistoryViewProps {
    pub db: DbHandle,
}

/// One rendered row, framework-free so the mapping is unit-tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    /// The database row id, used as the rsx key.
    pub key: i64,
    pub when: String,
    pub title: String,
    /// `epic/Gizmo` — the store's own identity, for a title that changed.
    pub game_key: String,
    pub mode: String,
    pub verdict: String,
    pub ok: bool,
    pub log: Option<String>,
}

/// Fold one stored session into the words the screen shows.
pub fn history_row(stored: &StoredLaunch, now: OffsetDateTime) -> HistoryRow {
    let record = &stored.record;
    HistoryRow {
        key: stored.id,
        when: format::log_time(record.started_at, now),
        title: record.title.clone(),
        game_key: format!("{}/{}", record.game.store, record.game.store_id),
        mode: record
            .mode
            .clone()
            .unwrap_or_else(|| t("history.not_started").to_string()),
        verdict: record
            .detail
            .clone()
            .unwrap_or_else(|| t("history.no_verdict").to_string()),
        ok: record.succeeded,
        log: record
            .log_path
            .as_ref()
            .map(|path| path.display().to_string()),
    }
}

/// The History screen.
#[allow(non_snake_case)]
pub fn HistoryView(props: HistoryViewProps) -> Element {
    let db: Option<Db> = props.db.0;
    // The history revision reaches this screen through the session handle, so a
    // recorded session reloads the list without a prop from `App`.
    let session = crate::context::use_session();
    let mut revision = session.read().history_revision();
    let stored = use_signal(Vec::<StoredLaunch>::new);
    let mut error = use_signal(String::new);
    let mut confirming = use_signal(|| false);

    // Load on mount and whenever a session lands; reading the revision is what
    // subscribes this future to it.
    let load_db = db.clone();
    use_future(move || {
        let db = load_db.clone();
        async move {
            let _ = revision();
            reload(db, stored, error).await;
        }
    });

    let now = OffsetDateTime::now_utc();
    let rows: Vec<HistoryRow> = stored().iter().map(|row| history_row(row, now)).collect();
    let total = rows.len();
    let failures = rows.iter().filter(|row| !row.ok).count();
    let error_text = error();
    let confirming_clear = confirming();

    let refresh_db = db.clone();
    let clear_db = db.clone();
    let summary = if total == 0 {
        t("history.empty").to_string()
    } else if failures == 0 {
        t("history.summary_all_ok").replace("{total}", &total.to_string())
    } else {
        t("history.summary_failures")
            .replace("{total}", &total.to_string())
            .replace("{failures}", &failures.to_string())
    };
    let summary_pill = summary.clone();

    rsx! {
        div {
            style: PAGE_STYLE,

            // Title, description and the raised session summary pill.
            div {
                style: INTRO_STYLE,
                div {
                    style: INTRO_COPY_STYLE,
                    h1 {
                        style: TITLE_STYLE,
                        {t("history.title")}
                    }
                    p {
                        style: DESCRIPTION_STYLE,
                        {t("history.description")}
                    }
                }
                div {
                    style: SUMMARY_PILL_STYLE,
                    "{summary_pill}"
                }
            }

            // Summary text and the two top-level actions.
            div {
                style: TOOLBAR_STYLE,
                span {
                    style: TOOLBAR_SUMMARY_STYLE,
                    "{summary}"
                }
                div {
                    style: TOOLBAR_ACTIONS_STYLE,
                    button {
                        disabled: total == 0,
                        onclick: move |_| confirming.set(true),
                        style: if total == 0 {
                            CLEAR_BUTTON_DISABLED_STYLE
                        } else {
                            CLEAR_BUTTON_STYLE
                        },
                        {t("history.clear")}
                    }
                    button {
                        onclick: move |_| {
                            let db = refresh_db.clone();
                            spawn(async move {
                                reload(db, stored, error).await;
                            });
                        },
                        style: REFRESH_BUTTON_STYLE,
                        {t("action.refresh")}
                    }
                }
            }

            // Two-click clear confirmation, inline between the toolbar and the
            // table so the destructive choice never hides the data it affects.
            if confirming_clear {
                div {
                    style: CONFIRM_STRIP_STYLE,
                    div {
                        style: CONFIRM_TEXT_STYLE,
                        span {
                            style: CONFIRM_TITLE_STYLE,
                            {t("penpot.history.confirm_title")}
                        }
                        span {
                            style: CONFIRM_HINT_STYLE,
                            {t("penpot.history.confirm_hint")}
                        }
                    }
                    div {
                        style: CONFIRM_ACTIONS_STYLE,
                        button {
                            onclick: move |_| {
                                let db = clear_db.clone();
                                spawn(async move {
                                    let Some(db) = db else {
                                        error.set(t("history.needs_db").to_string());
                                        return;
                                    };
                                    match db.clear_launches(None).await {
                                        Ok(removed) => {
                                            eprintln!("[pitagames] cleared {removed} history row(s)");
                                            confirming.set(false);
                                            revision.set(revision() + 1);
                                            reload(Some(db), stored, error).await;
                                        }
                                        Err(message) => error.set(
                                            t("history.clear_error").replace("{error}", &message.to_string()),
                                        ),
                                    }
                                });
                            },
                            style: CONFIRM_BUTTON_STYLE,
                            {t("history.confirm_clear")}
                        }
                        button {
                            onclick: move |_| confirming.set(false),
                            style: KEEP_BUTTON_STYLE,
                            {t("history.keep")}
                        }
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

            if rows.is_empty() {
                div {
                    style: EMPTY_STYLE,
                    {t("history.empty_hint")}
                }
            } else {
                div {
                    role: "table",
                    style: TABLE_STYLE,
                    div {
                        role: "row",
                        style: TABLE_HEAD_STYLE,
                        span {
                            role: "columnheader",
                            style: COL_HEAD_STYLE,
                            {t("penpot.history.col_when")}
                        }
                        span {
                            role: "columnheader",
                            style: COL_HEAD_STYLE,
                            {t("penpot.history.col_game")}
                        }
                        span {
                            role: "columnheader",
                            style: COL_HEAD_STYLE,
                            {t("penpot.history.col_mode")}
                        }
                        span {
                            role: "columnheader",
                            style: COL_HEAD_STYLE,
                            {t("penpot.history.col_outcome")}
                        }
                        span {
                            role: "columnheader",
                            style: COL_HEAD_STYLE,
                            {t("penpot.history.col_transcript")}
                        }
                    }
                    for row in rows {
                        div {
                            key: "{row.key}",
                            role: "row",
                            style: ROW_STYLE,
                            span {
                                role: "cell",
                                style: WHEN_STYLE,
                                "{row.when}"
                            }
                            div {
                                role: "cell",
                                style: GAME_STYLE,
                                span {
                                    style: GAME_TITLE_STYLE,
                                    "{row.title}"
                                }
                                span {
                                    style: GAME_KEY_STYLE,
                                    "{row.game_key}"
                                }
                            }
                            span {
                                role: "cell",
                                style: MODE_STYLE,
                                "{row.mode}"
                            }
                            span {
                                role: "cell",
                                style: if row.ok {
                                    OUTCOME_STYLE
                                } else {
                                    OUTCOME_FAILURE_STYLE
                                },
                                "{row.verdict}"
                            }
                            div {
                                role: "cell",
                                style: TRANSCRIPT_STYLE,
                                if let Some(log) = row.log.clone() {
                                    CopyButton { text: log, label: t("history.copy_log_path").to_string() }
                                } else {
                                    span {
                                        style: NO_TRANSCRIPT_STYLE,
                                        {t("penpot.history.no_transcript")}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Read the newest sessions, or report why the list cannot be read.
async fn reload(db: Option<Db>, mut stored: Signal<Vec<StoredLaunch>>, mut error: Signal<String>) {
    let Some(db) = db else {
        stored.set(Vec::new());
        error.set(t("history.needs_db").to_string());
        return;
    };
    match persist::recent_launches(&db, HISTORY_LIMIT).await {
        Ok(rows) => {
            error.set(String::new());
            stored.set(rows);
        }
        Err(message) => {
            error.set(message);
            stored.set(Vec::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitagames_core::{GameId, Store};
    use pitagames_db::LaunchRecord;
    use std::path::PathBuf;
    use std::time::Duration;

    fn stored(succeeded: bool) -> StoredLaunch {
        StoredLaunch {
            id: 7,
            record: LaunchRecord {
                game: GameId::new(Store::Epic, "Gizmo"),
                title: "Gizmo".to_string(),
                started_at: OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap(),
                ended_at: OffsetDateTime::from_unix_timestamp(1_760_003_725).unwrap(),
                duration: Duration::from_secs(3_725),
                mode: Some("umu".to_string()),
                exit_code: succeeded.then_some(0),
                signal: None,
                succeeded,
                log_path: Some(PathBuf::from("/logs/epic-Gizmo-1.log")),
                detail: Some(if succeeded {
                    "exited 0 after 1h 02m".to_string()
                } else {
                    "no Proton build was found".to_string()
                }),
            },
        }
    }

    #[test]
    fn a_session_is_named_by_its_store_and_title() {
        let now = OffsetDateTime::from_unix_timestamp(1_760_004_000).unwrap();
        let row = history_row(&stored(true), now);

        assert_eq!(row.key, 7);
        assert_eq!(row.title, "Gizmo");
        assert_eq!(row.game_key, "epic/Gizmo");
        assert_eq!(row.mode, "umu");
        assert_eq!(row.verdict, "exited 0 after 1h 02m");
        assert!(row.ok);
        assert_eq!(row.log.as_deref(), Some("/logs/epic-Gizmo-1.log"));
    }

    #[test]
    fn a_failure_reads_as_its_reason() {
        let now = OffsetDateTime::from_unix_timestamp(1_760_004_000).unwrap();
        let row = history_row(&stored(false), now);

        assert!(!row.ok);
        assert_eq!(row.verdict, "no Proton build was found");
    }

    #[test]
    fn a_session_with_no_shape_says_so_instead_of_leaving_blanks() {
        let mut session = stored(false);
        session.record.mode = None;
        session.record.detail = None;
        session.record.log_path = None;
        let now = OffsetDateTime::from_unix_timestamp(1_760_004_000).unwrap();
        let row = history_row(&session, now);

        assert_eq!(row.mode, "not started");
        assert_eq!(row.verdict, "no verdict recorded");
        assert_eq!(row.log, None);
    }
}
