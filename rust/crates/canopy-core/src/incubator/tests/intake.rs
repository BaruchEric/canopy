//! `describe("intake")`

use super::*;

fn names(s: &Value) -> Vec<Value> {
    list_at(s, "inputs")
        .iter()
        .map(|e| json!([e["n"], e["kind"], e["name"]]))
        .collect()
}

#[tokio::test]
async fn text_makes_a_sprout_a_seed_a_rescan_then_clarify_with_the_inputs_readable() {
    let w = world();
    let made = Intake {
        text: "A coin counter for the laundromat\nwith a log".into(),
        urls: vec!["https://example.com/coins".into()],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    assert_eq!(s["status"], "queued");
    assert_eq!(s["slug"], "coin-counter-laundromat-log");
    assert_eq!(s["repoId"], "_incubator/coin-counter-laundromat-log");
    assert_eq!(
        json!(names(&s)),
        json!([[1, "text", "001-text.md"], [2, "url", "002-link.url"]])
    );
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(after["prepared"], true);
    assert_eq!(after["status"], "clarifying");
    assert_eq!(
        w.seeds.made.get(),
        vec![Made {
            path: "/root/_incubator/coin-counter-laundromat-log".into(),
            clone: None,
            id: id.clone(),
        }]
    );
    let seed = text_of(&after, "seedPath");
    assert_eq!(
        w.seeds.file(&seed, ".canopy/brief.md").unwrap(),
        "# A coin counter for the laundromat\n\nA coin counter for the laundromat\nwith a log\n"
    );
    let index = w.seeds.file(&seed, ".canopy/inputs.md").unwrap();
    assert!(index.contains("- [2] url 002-link.url: not summarized yet"));
    assert_eq!(w.rescans(), 1);
    let started = w.flows.started.get();
    assert_eq!(started.len(), 1);
    let run = &started[0];
    let tools = list_at(&run.workflow["steps"][0], "tools");
    assert!(tools.contains(&json!(format!(
        "Read(//root/_incubator/.shared/inputs/{id}/**)"
    ))));
    assert!(
        run.note
            .contains(&format!("/root/_incubator/.shared/inputs/{id}"))
    );
    assert_eq!(
        after["flows"],
        json!([{ "workflow": "clarify", "flowId": "flow1" }])
    );
    // the record, the note and the daily line
    assert_eq!(w.store.record(&id).unwrap()["status"], "clarifying");
    let puts = w.notes.puts.get();
    assert_eq!(
        puts.last().unwrap().path,
        "02 - Dev/incubator/coin-counter-laundromat-log.md"
    );
    let lines = w.notes.lines.get();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].1.contains("started in canopy's incubator"));
    assert_eq!(after["noteRev"], puts.len().to_string());
}

#[tokio::test]
async fn a_voice_memo_alone_with_no_speech_model_named_from_the_id_marked_not_transcribed_still_clarified()
 {
    let w = world();
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    assert_eq!(s["slug"], "idea-000000");
    assert_eq!(s["inputs"][0]["type"], "audio/webm");
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(
        after["inputs"][0]["note"],
        "not transcribed: this backend has no speech model set up"
    );
    assert_eq!(after["status"], "clarifying");
    assert!(
        w.store
            .index(&id)
            .unwrap()
            .contains("- [1] audio 001-voice.webm: not transcribed")
    );
}

#[tokio::test]
async fn a_voice_memo_with_a_speech_model_gets_a_transcript_entry_of_its_own() {
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(|_, _, _| {
            after(Ok("count the quarters\nand the dimes".to_string()))
        }));
    });
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    let after = w.now(&id);
    let rows: Vec<Value> = list_at(&after, "inputs")
        .iter()
        .map(|e| json!([e["n"], e["kind"], e["name"], e.get("from")]))
        .collect();
    assert_eq!(
        json!(rows),
        json!([
            [1, "audio", "001-voice.webm", null],
            [2, "transcript", "002-voice.txt", 1]
        ])
    );
    assert_eq!(after["inputs"][0]["processed"], true);
    assert_eq!(
        after["inputs"][0]["summary"],
        "a voice memo; its words are in [2]"
    );
    let index = w.store.index(&id).unwrap();
    assert!(index.contains("- [1] audio 001-voice.webm: a voice memo; its words are in [2]"));
    // the words stay in the inputs folder; the record, the index and the vault say only what it is
    assert_eq!(after["inputs"][1]["summary"], "");
    assert!(index.contains("- [2] transcript 002-voice.txt: not summarized yet"));
    assert!(!index.contains("count the quarters"));
    let notes: Vec<String> = w.notes.puts.get().into_iter().map(|p| p.text).collect();
    assert!(!notes.join("\n").contains("count the quarters"));
    assert_eq!(
        w.store.input_text(&id, "002-voice.txt").unwrap(),
        "count the quarters\nand the dimes"
    );
}

#[tokio::test]
async fn a_transcript_file_left_by_a_try_the_server_did_not_live_to_record_is_written_over_incubator_review_p1()
 {
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(|_, _, _| {
            after(Ok("count the quarters".to_string()))
        }));
    });
    // a server that stopped between the transcript's write and the record's save left this
    w.store
        .put_input("sp_000000000001", "002-voice.txt", b"count the");
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    assert_eq!(id, "sp_000000000001");
    w.inc.idle().await;
    let after = w.now(&id);
    assert!(after.get("parked").is_none());
    assert_eq!(after["status"], "clarifying");
    assert_eq!(
        json!(names(&after)),
        json!([
            [1, "audio", "001-voice.webm"],
            [2, "transcript", "002-voice.txt"]
        ])
    );
    assert_eq!(
        w.store.input_text(&id, "002-voice.txt").unwrap(),
        "count the quarters"
    );
}

#[tokio::test]
async fn each_transcript_is_on_record_before_the_next_memo_goes_to_the_speech_model_incubator_review_p1()
 {
    let on_record: Arc<Held<Vec<i64>>> = Arc::default();
    let seen = on_record.clone();
    let w = world_with(|d, p| {
        let store = p.store.clone();
        d.transcribe = Some(Arc::new(move |_, _, _| {
            let count = store.record("sp_000000000001").map_or(-1, |s| {
                let inputs = list_at(&s, "inputs");
                inputs.iter().filter(|e| e["kind"] == "transcript").count() as i64
            });
            seen.with(|o| o.push(count));
            after(Ok("words".to_string()))
        }));
    });
    let made = Intake {
        files: vec![audio("a.webm"), audio("b.webm")],
        ..intake()
    };
    w.inc.create(made).await.unwrap();
    w.inc.idle().await;
    assert_eq!(on_record.get(), vec![0, 1]);
}

#[tokio::test]
async fn a_speech_model_that_fails_leaves_the_audio_raw_with_the_reason() {
    let w = world_with(|d, _| {
        d.transcribe = Some(Arc::new(|_, _, _| {
            after(Err(
                "the speech model answered 404: no such model".to_string()
            ))
        }));
    });
    let made = Intake {
        files: vec![audio("voice.webm")],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&text_of(&s, "id"))["inputs"][0]["note"],
        "not transcribed: the speech model answered 404: no such model"
    );
}

#[tokio::test]
async fn a_repo_is_cloned_into_the_seed() {
    let w = world();
    let made = Intake {
        repo: Some("https://github.com/someone/coins.git".into()),
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    assert_eq!(s["slug"], "coins");
    w.inc.idle().await;
    assert_eq!(
        w.seeds.made.get()[0].clone.as_deref(),
        Some("https://github.com/someone/coins.git")
    );
}

/// `now(w, id).field = value`: the sprout the incubator holds, changed from outside it
fn poke(w: &World, id: &str, change: impl FnOnce(&mut Value)) {
    let mut sect = w.inc.lock();
    let h = sect.handle(id).unwrap_or_else(|| panic!("no sprout {id}"));
    change(sect.sp(&h));
}

/// each input file's words, in the order written
fn input_texts(w: &World, id: &str) -> Vec<String> {
    w.store.inputs.with(|m| {
        let files = m.get(id).map(Vec::as_slice).unwrap_or_default();
        files
            .iter()
            .map(|f| String::from_utf8_lossy(&f.1).into_owned())
            .collect()
    })
}

/// everything canopy stored or showed of a sprout, as one text; `note` words each vault put
fn stored(w: &World, id: &str, after: &Value, note: impl Fn(&PutCall) -> String) -> String {
    let record = w.store.record(id).unwrap_or(Value::Null);
    let seed = text_of(after, "seedPath");
    let seed_files: Vec<String> = w.seeds.files.with(|m| {
        let files = m.get(&seed).and_then(Value::as_object);
        files
            .map(|o| {
                o.values()
                    .map(|v| v.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default()
    });
    let mut all = vec![
        crate::jsjson::stringify_compact(&record),
        crate::jsjson::stringify_compact(after),
    ];
    all.extend(input_texts(w, id));
    all.push(w.store.index(id).unwrap_or_default());
    all.extend(seed_files);
    all.extend(w.notes.puts.get().iter().map(note));
    all.extend(w.notes.lines.get().into_iter().map(|l| l.1));
    all.extend(w.flows.started.get().into_iter().map(|f| f.note));
    all.join("\n")
}

#[tokio::test]
async fn a_page_inside_a_github_repo_given_as_the_repo_clones_the_repo_and_stays_a_link() {
    let w = world();
    let page = "https://github.com/drowzeys/Imagination-Studio/blob/main/TUTORIAL.md";
    let made = Intake {
        repo: Some(page.into()),
        urls: vec!["https://github.com/drowzeys/Imagination-Studio".into()],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    // named for the repo, never for the file
    assert_eq!(s["slug"], "imagination-studio");
    assert_eq!(s["title"], "drowzeys/Imagination-Studio");
    assert_eq!(s["repo"], "https://github.com/drowzeys/Imagination-Studio");
    let rows: Vec<Value> = list_at(&s, "inputs")
        .iter()
        .map(|e| json!([e["name"], e["label"], e["summary"]]))
        .collect();
    assert_eq!(
        json!(rows),
        json!([
            [
                "001-link.url",
                "https://github.com/drowzeys/Imagination-Studio",
                ""
            ],
            ["002-link.url", page, ""],
            [
                "003-repo.url",
                "https://github.com/drowzeys/Imagination-Studio",
                "the repo to start from, cloned into the seed"
            ],
        ])
    );
    w.inc.idle().await;
    assert_eq!(
        w.seeds.made.get()[0].clone.as_deref(),
        Some("https://github.com/drowzeys/Imagination-Studio")
    );
    assert_eq!(w.now(&text_of(&s, "id"))["status"], "clarifying");
}

#[tokio::test]
async fn a_project_parked_before_the_split_whose_repo_is_still_a_page_clones_the_repo_on_a_retry() {
    let w = world();
    w.seeds
        .fail_make
        .set(Some("git clone failed: fatal: repository not found".into()));
    let made = Intake {
        repo: Some("https://github.com/drowzeys/Imagination-Studio".into()),
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "parked");
    // as an older canopy stored it
    poke(&w, &id, |s| {
        let page = "https://github.com/drowzeys/Imagination-Studio/blob/main/TUTORIAL.md";
        set(s, "repo", page);
    });
    w.seeds.fail_make.set(None);
    w.inc.resume(&id, "retry").await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.seeds.made.get()[0].clone.as_deref(),
        Some("https://github.com/drowzeys/Imagination-Studio")
    );
    assert_eq!(
        w.now(&id)["repo"],
        "https://github.com/drowzeys/Imagination-Studio"
    );
    assert_eq!(w.now(&id)["status"], "clarifying");
}

#[tokio::test]
async fn a_page_given_as_the_repo_and_as_a_link_too_is_one_link_and_its_token_goes_to_the_clone_alone()
 {
    let w = world();
    let page = "https://x:tok3n@github.com/eric/clms/tree/main/docs";
    let made = Intake {
        repo: Some(page.into()),
        urls: vec!["https://github.com/eric/clms/tree/main/docs".into()],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.seeds.made.get()[0].clone.as_deref(),
        Some("https://x:tok3n@github.com/eric/clms")
    );
    let after = w.now(&text_of(&s, "id"));
    assert_eq!(after["repo"], "https://github.com/eric/clms");
    let labels: Vec<Value> = list_at(&after, "inputs")
        .iter()
        .map(|e| e["label"].clone())
        .collect();
    assert_eq!(
        json!(labels),
        json!([
            "https://github.com/eric/clms/tree/main/docs",
            "https://github.com/eric/clms"
        ])
    );
    let mut shown = vec![after.clone()];
    shown.extend(
        w.notes
            .puts
            .get()
            .into_iter()
            .map(|p| Value::String(p.text)),
    );
    assert!(!crate::jsjson::stringify_compact(&Value::Array(shown)).contains("tok3n"));
}

#[tokio::test]
async fn a_repo_with_no_text_is_titled_by_its_owner_and_name_not_its_url() {
    let w = world();
    let github = Intake {
        repo: Some("https://github.com/someone/coins.git".into()),
        ..intake()
    };
    assert_eq!(
        w.inc.create(github).await.unwrap()["title"],
        "someone/coins"
    );
    // another host keeps its url: only GitHub's layout is known
    let other = Intake {
        repo: Some("https://git.example.com/a/b/c.git".into()),
        ..intake()
    };
    assert_eq!(
        w.inc.create(other).await.unwrap()["title"],
        "https://git.example.com/a/b/c.git"
    );
    // the user's own words win
    let worded = Intake {
        repo: Some("https://github.com/someone/coins2".into()),
        ..text_intake("Coins, again")
    };
    assert_eq!(w.inc.create(worded).await.unwrap()["title"], "Coins, again");
}

#[tokio::test]
async fn a_token_in_a_repo_url_or_a_link_is_cloned_with_but_never_stored_or_shown() {
    let w = world();
    let made = Intake {
        repo: Some("https://x:tok3n@github.com/someone/coins.git".into()),
        urls: vec!["https://u:pa55@example.com/spec".into()],
        ..intake()
    };
    let s = w.inc.create(made).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    // the clone may need it
    assert_eq!(
        w.seeds.made.get()[0].clone.as_deref(),
        Some("https://x:tok3n@github.com/someone/coins.git")
    );
    let after = w.now(&id);
    assert_eq!(after["repo"], "https://github.com/someone/coins.git");
    let labels: Vec<Value> = list_at(&after, "inputs")
        .iter()
        .map(|e| e["label"].clone())
        .collect();
    assert_eq!(
        json!(labels),
        json!([
            "https://example.com/spec",
            "https://github.com/someone/coins.git"
        ])
    );
    let stored = stored(&w, &id, &after, |p| p.text.clone());
    assert!(!stored.contains("tok3n"));
    assert!(!stored.contains("pa55"));
}

#[tokio::test]
async fn a_token_in_a_link_inside_the_idea_s_words_reaches_neither_the_title_the_slug_the_brief_the_inputs_nor_the_vault_note()
 {
    let w = world();
    let s = w
        .inc
        .create(text_intake(
            "https://x:tok3n@github.com/someone/coins fix the counter",
        ))
        .await
        .unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    w.inc
        .add_inputs(&id, text_intake("and see https://u:pa55@example.com/spec"))
        .await
        .unwrap();
    w.inc.idle().await;
    let after = w.now(&id);
    assert_eq!(
        after["title"],
        "https://github.com/someone/coins fix the counter"
    );
    assert_eq!(after["slug"], "https-github-com-someone-coins-fix");
    let files = input_texts(&w, &id);
    assert!(
        files
            .iter()
            .any(|f| f == "and see https://example.com/spec")
    );
    let stored = stored(&w, &id, &after, |p| format!("{}\n{}", p.path, p.text));
    assert!(!stored.contains("tok3n"));
    assert!(!stored.contains("pa55"));
}

#[tokio::test]
async fn the_intake_refuses_nothing_a_bad_link_a_local_repo_a_zip_and_an_oversized_file() {
    let w = world();
    // a refusal's status, 0 for none and -1 for a plain error
    let status = |made: Result<Value, IncubatorError>| match made {
        Ok(_) => 0,
        Err(e) if e.status == 0 => -1,
        Err(e) => i64::from(e.status),
    };
    let file = |label: &str, media: &str, data: Vec<u8>| Intake {
        files: vec![IntakeFile {
            label: label.into(),
            media_type: media.into(),
            data,
        }],
        ..intake()
    };
    assert_eq!(status(w.inc.create(text_intake("  ")).await), 400);
    let bad_link = Intake {
        urls: vec!["ftp://x".into()],
        ..intake()
    };
    assert_eq!(status(w.inc.create(bad_link).await), 400);
    let local = Intake {
        repo: Some("/home/eric/secret".into()),
        ..intake()
    };
    assert_eq!(status(w.inc.create(local).await), 400);
    let zip = file("a.zip", "application/zip", vec![1]);
    assert_eq!(status(w.inc.create(zip).await), 415);
    let big = file("big.png", "image/png", vec![0; 25 * 1024 * 1024 + 1]);
    assert_eq!(status(w.inc.create(big).await), 413);
    assert_eq!(w.inc.list(), Vec::<Value>::new());
}

#[tokio::test]
async fn a_link_counts_toward_the_100_mb_a_project_s_inputs_may_come_to() {
    let w = world();
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    assert!(!list_at(&w.now(&id), "inputs").is_empty(), "no input");
    // as if the inputs so far came to just under the cap
    poke(&w, &id, |s| {
        set(&mut s["inputs"][0], "bytes", 100 * 1024 * 1024 - 20)
    });
    let long = Intake {
        urls: vec!["https://example.com/a-long-enough-link".into()],
        ..intake()
    };
    assert_eq!(w.inc.add_inputs(&id, long).await.unwrap_err().status, 413);
    let short = Intake {
        urls: vec!["https://a.b".into()],
        ..intake()
    };
    w.inc.add_inputs(&id, short).await.unwrap();
}

#[tokio::test]
async fn a_seed_that_cannot_be_made_parks_the_sprout_with_why() {
    let w = world();
    w.seeds
        .fail_make
        .set(Some("git clone failed: Repository not found.".into()));
    let s = w.inc.create(text_intake("x")).await.unwrap();
    let id = text_of(&s, "id");
    w.inc.idle().await;
    assert_eq!(w.now(&id)["status"], "parked");
    assert_eq!(
        w.now(&id)["parked"],
        "could not make the seed: git clone failed: Repository not found."
    );
    let lines = w.notes.lines.get();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].1.contains("started"));
    assert!(lines[1].1.contains("parked: could not make the seed"));
}

#[tokio::test]
async fn a_seed_the_scan_does_not_find_parks_it() {
    let w = world_with(|d, _| {
        d.rescan = Arc::new(|| after(Ok(())));
    });
    let s = w.inc.create(text_intake("x")).await.unwrap();
    w.inc.idle().await;
    assert_eq!(
        w.now(&text_of(&s, "id"))["parked"],
        "the seed folder is gone"
    );
}
