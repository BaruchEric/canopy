//! The Rust wall a team's folders make (`src/scope.rs`) against the page's
//! own (`src/core/scope.ts`), recorded in `fixtures/scope.json` by
//! `bun run scope-fixture`. The page keeps to the TypeScript table and the
//! backend to this one, so a row that differs is a call the page never sends
//! or one the backend refuses. When a test here fails after a change to
//! `scope.ts`, make the same change in `scope.rs`. Never edit the fixture by
//! hand.

use canopy_core::people::{Role, Team};
use canopy_core::scope::{
    SCOPE_CLOSED, SCOPE_LANE_CLOSED, SCOPE_OUTSIDE, SCOPED_REPO_READS, SCOPED_REPO_WRITES,
    ScopeFrom, ScopeRule, ScopeView, has_cut, in_scope, scope_answer, scope_body_refusal,
    scope_event, scope_of, scope_rule, scoped_routes,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/scope.json")).unwrap()
}

fn rows<'a>(f: &'a Value, key: &str) -> &'a [Value] {
    f[key].as_array().unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn strings(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap()
}

/// Fails once, with every row that differs.
fn none_differ(what: &str, wrong: &[String]) {
    assert!(
        wrong.is_empty(),
        "{} {what} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A value cut to a line's length, since a frame can run to a screen.
fn short(v: &Value) -> String {
    let text = v.to_string();
    if text.chars().count() <= 200 {
        return text;
    }
    let head: String = text.chars().take(200).collect();
    format!("{head}...")
}

/// A rule the way the fixture writes it in a cell.
fn cell(rule: Option<ScopeRule>) -> Value {
    match rule {
        None => json!("-"),
        Some(ScopeRule::Any) => json!("any"),
        Some(ScopeRule::Own) => json!("own"),
        Some(ScopeRule::Filter) => json!("filter"),
        Some(ScopeRule::Ids {
            from,
            keys,
            maybe,
            self_run,
            fresh,
        }) => {
            let from = match from {
                ScopeFrom::Query => "query",
                ScopeFrom::Body => "body",
            };
            json!({"from": from, "keys": keys, "maybe": maybe, "self": self_run, "fresh": fresh})
        }
        Some(ScopeRule::PathId { id }) => json!({"path": id}),
    }
}

/// The scoped person the fixture's answers and events were cut for.
struct View {
    person: String,
    teams: Vec<String>,
    folders: Vec<String>,
    repos: Vec<String>,
    names: Vec<String>,
}

impl View {
    fn of(f: &Value) -> Self {
        let v = &f["view"];
        Self {
            person: s(&v["person"]).to_owned(),
            teams: strings(&v["teams"]),
            folders: strings(&v["folders"]),
            repos: strings(&v["repos"]),
            names: strings(&v["names"]),
        }
    }
}

impl ScopeView for View {
    fn person(&self) -> &str {
        &self.person
    }
    fn teams(&self) -> &[String] {
        &self.teams
    }
    fn folders(&self) -> &[String] {
        &self.folders
    }
    fn repo(&self, id: &str) -> bool {
        self.repos.iter().any(|r| r == id)
    }
    fn named(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }
}

#[test]
fn every_route_falls_under_the_rule_the_page_gives_it() {
    let f = fixture();
    let methods: Vec<&str> = rows(&f, "methods").iter().map(s).collect();
    let table = rows(&f, "table");
    assert!(table.len() > 1000, "the fixture lost its rows");
    let mut wrong = Vec::new();
    let mut filed = 0;
    for row in table {
        let path = s(&row[0]);
        let cells = row[1].as_array().unwrap();
        assert_eq!(cells.len(), methods.len(), "the cells of {path:?}");
        if cells.iter().any(|c| c != "-") {
            filed += 1;
        }
        for (method, want) in methods.iter().zip(cells) {
            let got = cell(scope_rule(method, path));
            if got != *want {
                wrong.push(format!("{method} {path:?}: want {want}, got {got}"));
            }
        }
    }
    assert!(filed >= 300, "only {filed} rows hold a filed route");
    none_differ("routes", &wrong);
}

#[test]
fn the_same_paths_have_a_cut() {
    let f = fixture();
    let cuts = strings(&f["cuts"]);
    assert!(!cuts.is_empty(), "the fixture lost its cuts");
    let paths: Vec<&str> = rows(&f, "table").iter().map(|row| s(&row[0])).collect();
    for cut in &cuts {
        assert!(paths.contains(&cut.as_str()), "{cut} is not in the table");
    }
    let mut wrong = Vec::new();
    for path in paths {
        let want = cuts.iter().any(|c| c == path);
        let got = has_cut(path);
        if got != want {
            wrong.push(format!("{path:?}: want {want}, got {got}"));
        }
    }
    none_differ("cuts", &wrong);
}

#[test]
fn the_lists_and_the_two_refusals_are_the_pages_own() {
    let f = fixture();
    let mut routes = scoped_routes();
    routes.sort_unstable();
    assert_eq!(routes, strings(&f["routes"]), "the filed routes");
    assert_eq!(SCOPED_REPO_READS, strings(&f["repoReads"]), "repo reads");
    assert_eq!(SCOPED_REPO_WRITES, strings(&f["repoWrites"]), "repo writes");
    assert_eq!(SCOPE_LANE_CLOSED, strings(&f["laneClosed"]), "lane closed");
    assert_eq!(SCOPE_CLOSED, s(&f["closed"]));
    assert_eq!(SCOPE_OUTSIDE, s(&f["outside"]));
}

#[test]
fn a_body_that_reaches_too_far_is_refused_in_the_same_words() {
    let f = fixture();
    let refusals = rows(&f, "refusals");
    assert!(!refusals.is_empty(), "the fixture lost its refusals");
    let mut wrong = Vec::new();
    for row in refusals {
        let (method, path, body) = (s(&row[0]), s(&row[1]), &row[2]);
        let want = &row[3];
        let got = json!(scope_body_refusal(method, path, body));
        if got != *want {
            wrong.push(format!("{method} {path} {body}: want {want}, got {got}"));
        }
    }
    none_differ("refusals", &wrong);
}

#[test]
fn the_same_people_are_held_to_the_same_folders() {
    let f = fixture();
    let teams: Vec<Team> = serde_json::from_value(f["teams"].clone()).unwrap();
    let scopes = rows(&f, "scopes");
    assert!(!scopes.is_empty(), "the fixture lost its scopes");
    let mut wrong = Vec::new();
    for row in scopes {
        let role: Role = serde_json::from_value(row[0].clone()).unwrap();
        let want = &row[2];
        let got = json!(scope_of(&teams, role, &strings(&row[1])));
        if got != *want {
            wrong.push(format!("{} on {}: want {want}, got {got}", row[0], row[1]));
        }
    }
    none_differ("scopes", &wrong);
}

#[test]
fn a_folder_holds_the_same_paths() {
    let f = fixture();
    let cases = rows(&f, "inScope");
    assert!(!cases.is_empty(), "the fixture lost its folders");
    let mut wrong = Vec::new();
    for row in cases {
        let path = s(&row[1]);
        let want = row[2].as_bool().unwrap();
        let got = in_scope(&strings(&row[0]), path);
        if got != want {
            wrong.push(format!("{path:?} in {}: want {want}, got {got}", row[0]));
        }
    }
    none_differ("paths", &wrong);
}

#[test]
fn every_answer_is_cut_as_the_page_cuts_it() {
    let f = fixture();
    let view = View::of(&f);
    let answers = rows(&f, "answers");
    assert!(answers.len() > 80, "the fixture lost its answers");
    let mut wrong = Vec::new();
    for (index, row) in answers.iter().enumerate() {
        let path = s(&row[0]);
        let want = &row[2];
        let got = scope_answer(path, &row[1], &view);
        if got != *want {
            wrong.push(format!(
                "row {index}, {path}: want {}, got {}",
                short(want),
                short(&got)
            ));
        }
    }
    none_differ("answers", &wrong);
}

#[test]
fn every_event_is_cut_or_kept_back_as_the_page_does() {
    let f = fixture();
    let view = View::of(&f);
    let events = rows(&f, "events");
    assert!(events.len() > 80, "the fixture lost its events");
    let mut wrong = Vec::new();
    for (index, row) in events.iter().enumerate() {
        let want = &row[1];
        // A null in the fixture is an event the person never hears.
        let got = scope_event(&row[0], &view);
        if got.as_ref() != (!want.is_null()).then_some(want) {
            let kind = &row[0]["type"];
            let got = got.map_or_else(|| "nothing".to_owned(), |v| short(&v));
            wrong.push(format!(
                "row {index}, {kind}: want {}, got {got}",
                short(want)
            ));
        }
    }
    none_differ("events", &wrong);
}
