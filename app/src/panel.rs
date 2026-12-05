// What the tray panel shows, from the status: the band, the facts and the buttons (the page draws it).
use crate::news::News;
use crate::status::{self, Nutrition, State, Status};
use crate::tailscale::PhoneStatus;
use serde::Serialize;

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct Button {
    /// The action the page sends back: open, restart, start, log, phone, install, quit, uninstall,
    /// open-nutrition, nutrition-setup, nutrition-log.
    pub id: &'static str,
    pub label: String,
}

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct Row {
    pub key: &'static str,
    pub label: &'static str,
    pub value: String,
    pub action: Option<Button>,
}

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct AppTile {
    pub id: &'static str,
    pub name: &'static str,
    /// ok, warn or down.
    pub kind: &'static str,
    pub status: String,
    pub action: Button,
}

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct PanelState {
    /// checking, ok, warn or down.
    pub kind: &'static str,
    pub title: String,
    pub sub: String,
    pub apps: Vec<AppTile>,
    pub rows: Vec<Row>,
    pub main: Button,
    pub second: Vec<Button>,
    /// What's new since the last update the user saw; the page shows it as a card.
    pub news: Vec<News>,
}

fn button(id: &'static str, label: &str) -> Button {
    Button { id, label: label.into() }
}

/// Local "HH:MM" of a unix time.
pub fn clock(t: u64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(t as i64, 0).single().map_or_else(String::new, |d| d.format("%H:%M").to_string())
}

/// `bad_since`: when the checks started failing (the tray keeps it), for "… at 12:31".
pub fn panel_state(s: Option<&Status>, phone: &PhoneStatus, bad_since: Option<u64>, today: &str, now: u64, news: Vec<News>) -> PanelState {
    let (open, log) = (button("open", "Open openGym"), button("log", "Show log"));
    let Some(s) = s else {
        return PanelState { kind: "checking", title: "Checking…".into(), sub: String::new(), apps: vec![], rows: vec![], main: open, second: vec![log], news };
    };
    let row = |key, label, value: String, action| Row { key, label, value, action };
    let phone_row = match (s.state, phone) {
        (State::Down, _) => ("Unreachable while offline".into(), None),
        (_, PhoneStatus::On(a)) => (a.trim_start_matches("https://").split(['.', '/', ':']).next().unwrap_or_default().to_string(), None),
        (_, PhoneStatus::Ready) => ("Off".into(), Some(button("phone", "Turn on…"))),
        (_, PhoneStatus::NoTailscale) => ("Needs Tailscale".into(), Some(button("phone", "How…"))),
        (_, PhoneStatus::NotReady(m)) => (m.clone(), Some(button("phone", "How…"))),
    };
    let mut rows = vec![
        row("sync", "Last sync", s.last_sync.map_or("None yet".into(), |t| status::ago(t, now)), None),
        row("backup", "Last backup", s.last_backup.as_deref().map_or("None yet".into(), |d| if d == today { "Today".into() } else { d.to_string() }), None),
        row("phone", "Phone", phone_row.0, phone_row.1),
    ];
    // Offered once it is downloaded and checked; the build's run number is left out.
    if let Some(u) = s.update.as_deref().filter(|_| s.update_ready) {
        rows.push(row("update", "Update", u.split('-').next().unwrap_or(u).into(), Some(button("install", "Install…"))));
    }
    let apps = if let Some(n) = &s.nutrition {
        let gym_kind = match s.state {
            State::Up => "ok",
            State::Partial => "warn",
            State::Down => "down",
        };
        let gym_status = if s.state == State::Down { "Offline" } else { "Open" };
        // On the phone with openGym but without an address of its own: say so.
        let no_phone = s.phone.is_some() && !s.nutrition_address.as_deref().is_some_and(|a| a.starts_with("https://"));
        let (nut_kind, nut_status, nut_action) = match n {
            Nutrition::Up if no_phone => ("warn", "Local only".to_string(), button("open-nutrition", "Open")),
            Nutrition::Up => ("ok", "Open".to_string(), button("open-nutrition", "Open")),
            Nutrition::NotSetUp => ("warn", "Set up…".to_string(), button("nutrition-setup", "Set up…")),
            Nutrition::Down => ("down", "Stopped".to_string(), button("nutrition-log", "Log")),
            Nutrition::Held(_) => ("warn", "Backup wait".to_string(), button("nutrition-log", "Log")),
        };
        vec![
            AppTile { id: "gym", name: "openGym", kind: gym_kind, status: gym_status.into(), action: button("open", "Open") },
            AppTile { id: "nutrition", name: "openNutrition", kind: nut_kind, status: nut_status, action: nut_action },
        ]
    } else {
        vec![]
    };
    rows.push(row("version", "Version", format!("{} · unofficial", status::version_label(s)), None));
    let at = |text: &str| bad_since.map_or(text.to_string(), |t| format!("{text} at {}", clock(t)));
    let (kind, title, sub, main, second) = match s.state {
        State::Up => ("ok", "Online", "Everything is running".to_string(), open, vec![log, button("restart", "Restart…")]),
        State::Partial => ("warn", "Partly running", at(s.problem.as_deref().unwrap_or("Part of it stopped answering")), button("restart", "Restart the server…"), vec![open, log]),
        State::Down => (
            "down",
            "Offline",
            bad_since.map_or("It retries by itself".into(), |t| format!("Stopped at {} · it retries by itself", clock(t))),
            button("start", "Start server"),
            vec![log, open],
        ),
    };
    PanelState { kind, title: title.into(), sub, apps, rows, main, second, news }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{State, Status};
    use crate::tailscale::PhoneStatus;

    const NOW: u64 = 1_790_000_000;

    fn status(state: State) -> Status {
        Status {
            state,
            version: "1.4.5".into(),
            build: Some("2.0.0-2".into()),
            last_sync: Some(NOW - 300),
            last_backup: Some("2026-11-29".into()),
            phone: Some("https://m.ts.net".into()),
            update: None,
            update_ready: false,
            flow_problem: None,
            problem: None,
            nutrition: None,
            nutrition_version: None,
            nutrition_address: None,
        }
    }

    fn b(id: &'static str, label: &str) -> Button {
        Button { id, label: label.into() }
    }

    fn row<'a>(p: &'a PanelState, key: &str) -> &'a Row {
        p.rows.iter().find(|r| r.key == key).unwrap_or_else(|| panic!("no {key} row in {:?}", p.rows))
    }

    #[test]
    fn online_state() {
        // The phone row shows the machine's name; the whole address is too long for the panel.
        let p = panel_state(Some(&status(State::Up)), &PhoneStatus::On("https://my-mac.tail1234.ts.net/".into()), None, "2026-11-29", NOW, vec![]);
        assert_eq!((p.kind, p.title.as_str(), p.sub.as_str()), ("ok", "Online", "Everything is running"));
        let rows: Vec<(&str, &str)> = p.rows.iter().map(|r| (r.key, r.value.as_str())).collect();
        assert_eq!(rows, [("sync", "5 minutes ago"), ("backup", "Today"), ("phone", "my-mac"), ("version", "2.0.0 · openGym 1.4.5 · unofficial")]);
        assert_eq!(row(&p, "sync").label, "Last sync");
        assert_eq!(row(&p, "backup").label, "Last backup");
        assert_eq!(p.main, b("open", "Open openGym"));
        assert_eq!(p.second, [b("log", "Show log"), b("restart", "Restart…")]);
    }

    #[test]
    fn partly_state_says_what_and_when() {
        let mut s = status(State::Partial);
        s.problem = Some("The web page stopped answering".into());
        let t = NOW - 120;
        let p = panel_state(Some(&s), &PhoneStatus::On("https://m.ts.net".into()), Some(t), "2026-11-29", NOW, vec![]);
        assert_eq!((p.kind, p.title.as_str()), ("warn", "Partly running"));
        assert_eq!(p.sub, format!("The web page stopped answering at {}", clock(t)));
        assert_eq!(p.main, b("restart", "Restart the server…"));
        assert_eq!(p.second, [b("open", "Open openGym"), b("log", "Show log")]);
        let p = panel_state(Some(&s), &PhoneStatus::Ready, None, "2026-11-29", NOW, vec![]);
        assert_eq!(p.sub, "The web page stopped answering");
    }

    #[test]
    fn offline_state() {
        let t = NOW - 600;
        let p = panel_state(Some(&status(State::Down)), &PhoneStatus::On("https://m.ts.net".into()), Some(t), "2026-11-29", NOW, vec![]);
        assert_eq!((p.kind, p.title.as_str()), ("down", "Offline"));
        assert_eq!(p.sub, format!("Stopped at {} · it retries by itself", clock(t)));
        assert_eq!(row(&p, "phone").value, "Unreachable while offline");
        assert_eq!(row(&p, "phone").action, None);
        assert_eq!(p.main, b("start", "Start server"));
        assert_eq!(p.second, [b("log", "Show log"), b("open", "Open openGym")]);
        let p = panel_state(Some(&status(State::Down)), &PhoneStatus::Ready, None, "2026-11-29", NOW, vec![]);
        assert_eq!(p.sub, "It retries by itself");
    }

    #[test]
    fn rows_with_actions() {
        let mut s = status(State::Up);
        s.update = Some("1.4.6-15".into());
        s.last_sync = None;
        s.last_backup = Some("2026-11-20".into());
        // Not downloaded yet: nothing to offer.
        let p = panel_state(Some(&s), &PhoneStatus::Ready, None, "2026-11-29", NOW, vec![]);
        assert!(p.rows.iter().all(|r| r.key != "update"), "{:?}", p.rows);
        s.update_ready = true;
        let p = panel_state(Some(&s), &PhoneStatus::Ready, None, "2026-11-29", NOW, vec![]);
        assert_eq!((row(&p, "phone").value.as_str(), &row(&p, "phone").action), ("Off", &Some(b("phone", "Turn on…"))));
        assert_eq!((row(&p, "update").value.as_str(), &row(&p, "update").action), ("1.4.6", &Some(b("install", "Install…"))));
        let keys: Vec<&str> = p.rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, ["sync", "backup", "phone", "update", "version"]);
        assert_eq!(row(&p, "sync").value, "None yet");
        assert_eq!(row(&p, "backup").value, "2026-11-20");
        s.last_backup = None;
        let p = panel_state(Some(&s), &PhoneStatus::NoTailscale, None, "2026-11-29", NOW, vec![]);
        assert_eq!(row(&p, "backup").value, "None yet");
        assert_eq!((row(&p, "phone").value.as_str(), &row(&p, "phone").action), ("Needs Tailscale", &Some(b("phone", "How…"))));
        let p = panel_state(Some(&s), &PhoneStatus::NotReady("Sign in to Tailscale".into()), None, "2026-11-29", NOW, vec![]);
        assert_eq!((row(&p, "phone").value.as_str(), &row(&p, "phone").action), ("Sign in to Tailscale", &Some(b("phone", "How…"))));
    }

    #[test]
    fn panel_has_nutrition_apps_strip() {
        let mut s = status(State::Up);
        let p = |s: &Status| panel_state(Some(s), &PhoneStatus::Ready, None, "2026-11-29", NOW, vec![]);
        assert!(p(&s).apps.is_empty(), "a copy without openNutrition");
        s.nutrition = Some(Nutrition::Up);
        s.phone = None;
        let state = p(&s);
        assert_eq!(state.apps.len(), 2);
        assert_eq!((state.apps[0].id, state.apps[0].kind, state.apps[0].status.as_str()), ("gym", "ok", "Open"));
        assert_eq!((state.apps[1].id, state.apps[1].kind, state.apps[1].status.as_str(), &state.apps[1].action), ("nutrition", "ok", "Open", &b("open-nutrition", "Open")));
        s.phone = Some("https://m.ts.net".into());
        assert_eq!((p(&s).apps[1].kind, p(&s).apps[1].status.as_str()), ("warn", "Local only"));
        s.nutrition_address = Some("https://m.ts.net:8443".into());
        assert_eq!((p(&s).apps[1].kind, p(&s).apps[1].status.as_str()), ("ok", "Open"));
        s.nutrition = Some(Nutrition::NotSetUp);
        assert_eq!((p(&s).apps[1].kind, p(&s).apps[1].status.as_str(), &p(&s).apps[1].action), ("warn", "Set up…", &b("nutrition-setup", "Set up…")));
        s.nutrition = Some(Nutrition::Down);
        assert_eq!((p(&s).apps[1].kind, p(&s).apps[1].status.as_str(), &p(&s).apps[1].action), ("down", "Stopped", &b("nutrition-log", "Log")));
        s.nutrition = Some(Nutrition::Held("x".into()));
        assert_eq!((p(&s).apps[1].kind, p(&s).apps[1].status.as_str(), &p(&s).apps[1].action), ("warn", "Backup wait", &b("nutrition-log", "Log")));
        let keys: Vec<&str> = p(&s).rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, ["sync", "backup", "phone", "version"]);
    }

    #[test]
    fn news_passes_through() {
        let n = vec![crate::news::News { version: "2.0.1".into(), lines: vec!["New: x".into()] }];
        assert_eq!(panel_state(Some(&status(State::Up)), &PhoneStatus::Ready, None, "2026-11-29", NOW, n.clone()).news, n);
        assert_eq!(panel_state(None, &PhoneStatus::Ready, None, "2026-11-29", NOW, n.clone()).news, n, "also while checking");
    }

    #[test]
    fn checking_before_first_look() {
        let p = panel_state(None, &PhoneStatus::NoTailscale, None, "2026-11-29", NOW, vec![]);
        assert_eq!((p.kind, p.title.as_str(), p.rows.len()), ("checking", "Checking…", 0));
        assert_eq!(p.main, b("open", "Open openGym"));
    }

    #[test]
    fn serialises_for_the_page() {
        let p = panel_state(Some(&status(State::Up)), &PhoneStatus::Ready, None, "2026-11-29", NOW, vec![]);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["main"]["id"], "open");
        assert_eq!(v["rows"][2]["action"]["label"], "Turn on…");
        assert_eq!(v["rows"][0]["action"], serde_json::Value::Null);
    }
}
