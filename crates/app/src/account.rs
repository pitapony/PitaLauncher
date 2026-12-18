//! The Steam account view: API key, SteamID and the owned-games refresh.
//!
//! The key is optional. Without one the library is "installed only", which is
//! the M0 behaviour; with one the grid also lists games the account owns but
//! Steam has not installed, each with an Install button.
//!
//! Everything here goes through `crate::steam_account` (framework-free); the
//! view only renders and forwards clicks. The layout follows the Penpot
//! "Account" board: an intro bar with the owned-games summary pill, then a
//! two-column workspace with the account status card on the left and the
//! Steam Web API key card on the right.

use std::path::PathBuf;

use dioxus::prelude::*;
use pitagames_core::i18n::t;

use crate::MetadataQueue;
use crate::detail::DbHandle;
use crate::library::{Library, OwnedSummary};
use crate::steam_account::{self, Account};

#[derive(Props, Clone, PartialEq)]
pub struct AccountProps {
    /// The account as last loaded; `None` while the first read is running.
    pub account: Signal<Option<Account>>,
    /// The owned side of the library state (totals, warnings, in-flight flag).
    pub owned: OwnedSummary,
    /// Steam root, for `userdata` and the SteamID.
    pub steam_root: Option<PathBuf>,
    pub db: DbHandle,
    /// Queue for the background metadata worker.
    pub metadata: Signal<Option<MetadataQueue>>,
    /// The library, so a refresh can merge its rows without a rescan.
    pub library: Signal<Option<Library>>,
}

const PAGE: &str = "display:flex;flex-direction:column;gap:16px;padding:16px calc(64px * var(--ui-scale, 1)) 40px;box-sizing:border-box;font-family:var(--font-body);";

const INTRO_BAR: &str =
    "display:flex;align-items:flex-end;justify-content:space-between;gap:32px;flex-wrap:wrap;";
const INTRO_COPY: &str = "display:flex;flex-direction:column;gap:8px;flex:1;min-width:260px;";
const PAGE_TITLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.1;letter-spacing:-0.6px;color:var(--text);";
const PAGE_SUBTITLE: &str = "margin:0;font-family:var(--font-body);font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);";
const SUMMARY_PILL: &str = "flex:none;display:flex;align-items:center;justify-content:center;padding:12px 16px;border-radius:999px;background:var(--card);border:1px solid var(--border);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.5;color:var(--text);white-space:nowrap;";

const WORKSPACE: &str = "display:flex;flex-wrap:wrap;align-items:flex-start;gap:32px;";
const STATUS_CARD: &str = "display:flex;flex-direction:column;gap:16px;padding:16px 24px;background:var(--card);border:1px solid var(--border);border-radius:16px;box-sizing:border-box;flex:1 1 620px;min-width:0;";
const KEY_CARD: &str = "display:flex;flex-direction:column;gap:16px;padding:16px 24px;background:var(--card);border:1px solid var(--border);border-radius:16px;box-sizing:border-box;flex:1 1 420px;max-width:600px;min-width:0;";
const CARD_TITLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);";

const STATUS_ROW: &str = "display:flex;flex-direction:column;gap:4px;min-width:0;";
const ROW_LABEL: &str = "font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);";
const ROW_VALUE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);overflow-wrap:anywhere;";
const ROW_VALUE_LINE: &str =
    "display:flex;align-items:baseline;gap:10px;flex-wrap:wrap;min-width:0;";
const REFRESHING: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--accent);";

const REFRESH_ROW: &str = "display:flex;align-items:center;gap:16px;flex-wrap:wrap;";
const MUTED_NOTE: &str = "flex:1;min-width:200px;font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";

const INFO_BOX: &str = "display:flex;flex-direction:column;gap:4px;padding:8px 16px;border-radius:8px;background:var(--bg);border:1px solid var(--border);box-sizing:border-box;";
const INFO_TITLE: &str = "font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);";
const INFO_BODY: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);overflow-wrap:anywhere;";

const KEY_INPUT: &str = "width:100%;box-sizing:border-box;min-height:var(--hit-min);padding:8px 16px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;";
const KEY_ACTIONS: &str = "display:flex;align-items:center;gap:12px;flex-wrap:wrap;";
const WARNING: &str = "padding:10px 14px;border-radius:8px;border:1px solid #4a3a24;background:#2a2420;color:var(--warning);font-family:var(--font-body);font-size:var(--text-caption);line-height:1.5;overflow-wrap:anywhere;";

/// One screen: what the key unlocks, how to add it, and the owned-list state.
#[allow(non_snake_case)]
pub fn AccountView(props: AccountProps) -> Element {
    let mut account_state = props.account;
    let owned = props.owned;
    let steam_root = props.steam_root;
    let db = props.db.0;
    let metadata_queue = props.metadata;
    let library_state = props.library;

    let mut key_input = use_signal(String::new);
    let mut notice = use_signal(String::new);
    // Whether the latest notice is an error message (styled danger) rather
    // than a success status (muted).
    let mut notice_is_error = use_signal(|| false);

    let account = (*account_state.read()).clone();
    let configured = account.as_ref().is_some_and(Account::is_configured);
    let ready = account.as_ref().is_some_and(Account::is_ready);
    let warnings: Vec<String> = account
        .as_ref()
        .map(|account| account.status.warnings.clone())
        .unwrap_or_default()
        .into_iter()
        .chain(owned.warnings.iter().cloned())
        .collect();

    // Start a refresh for a specific account. The panel is shared by the
    // "Refresh" button (the loaded account) and "Save key" (the freshly saved
    // one), so the account is a parameter rather than captured state.
    let spawn_refresh = {
        let db = db.clone();
        move |account: &Account| {
            let (Some(key), Some(steam_id)) = (account.key().cloned(), account.steam_id.clone())
            else {
                return;
            };
            let mut state = library_state;
            if let Some(library) = state.write().as_mut() {
                library.owned.pending = true;
                library.owned.warnings.clear();
            }
            spawn(crate::refresh_owned(
                key,
                steam_id,
                state,
                db.clone(),
                (*metadata_queue.read()).clone(),
            ));
        }
    };

    let refresh_now = spawn_refresh.clone();
    let refresh_after_save = spawn_refresh.clone();

    // The two key buttons each own a copy: both are `move` closures.
    let save_root = steam_root.clone();
    let forget_root = steam_root.clone();

    let status_line = match &account {
        None => t("account.reading").to_string(),
        Some(account) => match account.masked_key() {
            Some(masked) => t("account.key_status")
                .replace("{masked}", &masked)
                .replace("{backend}", &account.backend_label()),
            None => t("account.installed_only").to_string(),
        },
    };
    let steam_id_line = match &account {
        None => t("account.reading").to_string(),
        Some(account) => match (&account.steam_id, &account.steam_id_source) {
            (Some(id), Some(source)) => t("account.steam_id_source")
                .replace("{id}", id)
                .replace("{source}", source),
            (Some(id), None) => t("account.steam_id").replace("{id}", id),
            (None, _) => t("account.no_steam_account").to_string(),
        },
    };
    let owned_line = match (owned.total, owned.fetched_at) {
        (None, _) => t("account.owned_not_fetched").to_string(),
        (Some(total), Some(_)) => {
            let age = owned.fetch_age(time::OffsetDateTime::now_utc());
            match age {
                Some(age) => t("account.owned_refreshed")
                    .replace("{count}", &total.to_string())
                    .replace("{when}", &crate::format::duration_ago(age)),
                None => t("account.owned").replace("{count}", &total.to_string()),
            }
        }
        (Some(total), None) => t("account.owned").replace("{count}", &total.to_string()),
    };
    let summary_line = match owned.total {
        Some(total) => t("account.owned").replace("{count}", &total.to_string()),
        None => t("account.owned_not_fetched").to_string(),
    };
    let notice_error = notice_is_error();

    rsx! {
        div {
            style: "{PAGE}",

            // Intro bar: page title + subtitle on the left, owned summary pill
            // on the right.
            div {
                style: "{INTRO_BAR}",
                div {
                    style: "{INTRO_COPY}",
                    h1 {
                        style: "{PAGE_TITLE}",
                        {t("account.title")}
                    }
                    p {
                        style: "{PAGE_SUBTITLE}",
                        {t("account.description")}
                    }
                }
                div {
                    style: "{SUMMARY_PILL}",
                    span { "{summary_line}" }
                }
            }

            // Two-column workspace: account status (left) and API key (right).
            div {
                style: "{WORKSPACE}",

                // Left card: what the launcher currently knows.
                div {
                    style: "{STATUS_CARD}",
                    h2 {
                        style: "{CARD_TITLE}",
                        {t("penpot.account.status_title")}
                    }

                    div {
                        style: "{STATUS_ROW}",
                        span {
                            style: "{ROW_LABEL}",
                            {t("penpot.account.row_key")}
                        }
                        div {
                            style: "{ROW_VALUE_LINE}",
                            span {
                                style: "{ROW_VALUE}",
                                "{status_line}"
                            }
                            if owned.pending {
                                span {
                                    style: "{REFRESHING}",
                                    {t("account.refreshing")}
                                }
                            }
                        }
                    }

                    div {
                        style: "{STATUS_ROW}",
                        span {
                            style: "{ROW_LABEL}",
                            {t("penpot.account.row_steam")}
                        }
                        span {
                            style: "{ROW_VALUE}",
                            "{steam_id_line}"
                        }
                    }

                    div {
                        style: "{STATUS_ROW}",
                        span {
                            style: "{ROW_LABEL}",
                            {t("penpot.account.row_owned")}
                        }
                        span {
                            style: "{ROW_VALUE}",
                            "{owned_line}"
                        }
                    }

                    div {
                        style: "{REFRESH_ROW}",
                        button {
                            disabled: !ready || owned.pending,
                            onclick: move |_| {
                                notice.set(String::new());
                                notice_is_error.set(false);
                                if let Some(account) = account.as_ref() {
                                    refresh_now(account);
                                }
                            },
                            style: refresh_style(ready && !owned.pending),
                            {t("account.refresh_owned")}
                        }
                        span {
                            style: "{MUTED_NOTE}",
                            {t("penpot.account.refresh_hint")}
                        }
                    }

                    div {
                        style: "{INFO_BOX}",
                        span {
                            style: "{INFO_TITLE}",
                            {t("penpot.account.key_info_title")}
                        }
                        span {
                            style: "{INFO_BODY}",
                            {t("penpot.account.key_info_body")}
                        }
                    }
                }

                // Right card: the Steam Web API key form.
                div {
                    style: "{KEY_CARD}",
                    h2 {
                        style: "{CARD_TITLE}",
                        {t("account.key_title")}
                    }

                    input {
                        "aria-label": t("account.key_title"),
                        placeholder: t("account.key_placeholder"),
                        value: "{key_input}",
                        oninput: move |event| key_input.set(event.value()),
                        style: "{KEY_INPUT}",
                    }

                    div {
                        style: "{KEY_ACTIONS}",
                        button {
                            disabled: key_input.read().trim().is_empty(),
                            onclick: move |_| {
                                notice.set(String::new());
                                notice_is_error.set(false);
                                match steam_account::save_key(&key_input(), save_root.as_deref()) {
                                    Ok(updated) => {
                                        let ready = updated.is_ready();
                                        let backend = updated.backend_label();
                                        account_state.set(Some(updated.clone()));
                                        key_input.set(String::new());
                                        notice.set(t("account.key_saved").replace("{backend}", &backend));
                                        if ready {
                                            refresh_after_save(&updated);
                                        }
                                    }
                                    Err(error) => {
                                        notice.set(error);
                                        notice_is_error.set(true);
                                    }
                                }
                            },
                            style: save_style(!key_input.read().trim().is_empty()),
                            {t("account.save_key")}
                        }
                        if configured {
                            button {
                                onclick: move |_| {
                                    notice.set(String::new());
                                    notice_is_error.set(false);
                                    match steam_account::forget_key(forget_root.as_deref()) {
                                        Ok(updated) => {
                                            account_state.set(Some(updated));
                                            if let Some(db) = db.clone() {
                                                let mut library_state = library_state;
                                                spawn(async move {
                                                    if let Err(error) = crate::persist::clear_owned(&db).await {
                                                        notice.set(error);
                                                        notice_is_error.set(true);
                                                    }
                                                    if let Some(library) = library_state.write().as_mut() {
                                                        library.drop_owned();
                                                    }
                                                });
                                            }
                                            notice.set(t("account.key_removed").to_string());
                                        }
                                        Err(error) => {
                                            notice.set(error);
                                            notice_is_error.set(true);
                                        }
                                    }
                                },
                                style: forget_style(),
                                {t("account.forget_key")}
                            }
                        }
                    }

                    if !notice.read().is_empty() {
                        span {
                            "aria-live": "polite",
                            style: notice_style(notice_error),
                            "{notice}"
                        }
                    }

                    span {
                        style: "{ROW_VALUE}",
                        {t("penpot.account.forget_note")}
                    }

                    div {
                        style: "{INFO_BOX}",
                        span {
                            style: "{INFO_TITLE}",
                            {t("penpot.account.key_help_title")}
                        }
                        span {
                            style: "{INFO_BODY}",
                            {t("account.key_help")}
                        }
                    }
                }
            }

            for warning in warnings {
                div {
                    key: "{warning}",
                    style: "{WARNING}",
                    "{warning}"
                }
            }
        }
    }
}

/// Cream pill for the owned-games refresh, dimmed while it cannot run.
fn refresh_style(enabled: bool) -> String {
    if enabled {
        "padding:12px 24px;border-radius:999px;border:1px solid var(--border);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;".to_string()
    } else {
        "padding:12px 24px;border-radius:999px;border:1px solid var(--border);background:var(--raised);color:var(--text-disabled);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.4;cursor:default;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;".to_string()
    }
}

/// Pink filled pill for saving the pasted key.
fn save_style(enabled: bool) -> String {
    if enabled {
        "padding:12px 16px;border-radius:999px;border:3px solid var(--sticker);background:var(--accent);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.5;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;".to_string()
    } else {
        "padding:12px 16px;border-radius:999px;border:3px solid var(--border);background:var(--raised);color:var(--text-disabled);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.5;cursor:default;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;".to_string()
    }
}

/// Pink-outlined pill for removing the key.
fn forget_style() -> String {
    "padding:12px 24px;border-radius:999px;border:1px solid var(--accent);background:var(--card);color:var(--accent);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;".to_string()
}

/// Status line under the key actions: muted on success, danger on error.
fn notice_style(error: bool) -> String {
    let color = if error {
        "var(--danger)"
    } else {
        "var(--text-muted)"
    };
    format!(
        "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:{color};overflow-wrap:anywhere;"
    )
}
