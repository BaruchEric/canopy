//! Intake and what the user does to a project: create, more inputs, the
//! answers, stop, the hand-off's yes or no, resume and dismiss; then
//! `restore`, the transcripts and the slow half of intake (`prepare`).

use super::{
    H, Incubator, IncubatorError, Intake, IntakeFile, SEED_MOVED, State, del, flow_active,
    last_flow, om, seen_key, set, text,
};
use crate::clips::{decode_utf8, js_slice};
use crate::js::{field, list_at, num, num_at, str_at, truthy_at};
use crate::pathx::{join, js_trim, js_trim_end, js_ws};
use crate::peersync::network_origin;
use crate::retro::{RETRO_TRIES, flow_digest};
use crate::scan::SEEDS_DIR;
use crate::sprout::{
    ANSWERS_FILE, INPUT_FILE_MAX, INPUT_TOTAL_MAX, RUNNING_STATUSES, SEED_FILES, answers_text,
    brief_text, first_line, github_repo, holds_slot, input_kind_of, input_type, inputs_index,
    is_build_workflow, judge_answers_text, one_line, repo_page, run_answer_record,
    run_answers_summary, safe_input_name, seed_answers_section, seed_answers_text, sprout_ended,
    sprout_slug, sprout_title, text_without_secrets, url_without_secret, work_refusal,
    workflow_status,
};
use serde_json::{Map, Value, json};

/// `/^https?:\/\/\S+$/i`
fn web_link(u: &str) -> bool {
    let after = |p: &str| {
        (u.len() >= p.len() && u.is_char_boundary(p.len()) && u[..p.len()].eq_ignore_ascii_case(p))
            .then(|| &u[p.len()..])
    };
    let Some(rest) = after("https://").or_else(|| after("http://")) else {
        return false;
    };
    !rest.is_empty() && !rest.chars().any(js_ws)
}

/// an input's fields as an intake names them, in the order the record keeps
fn entry_of(
    kind: &str,
    label: &str,
    media: &str,
    via: &str,
    summary: &str,
    processed: bool,
) -> Map<String, Value> {
    let mut e = Map::new();
    e.insert("kind".into(), kind.into());
    e.insert("label".into(), label.into());
    e.insert("type".into(), media.into());
    e.insert("via".into(), via.into());
    e.insert("summary".into(), summary.into());
    e.insert("processed".into(), processed.into());
    e
}

/// the inputs index, or the words a record no JSON number holds brings
fn index_of(s: &Value) -> Result<String, String> {
    inputs_index(list_at(s, "inputs"))
        .map_err(|_| "the inputs hold a time canopy cannot write as a date".to_string())
}

/// new input means clarify reads again, and a pick made before it no longer stands
pub(crate) fn reclarify(s: &mut Value) {
    set(s, "reclarify", true);
    del(s, "pick");
}

/// A clarify that was cut short (failed, stopped, or lost in a restart)
/// after an earlier one finished runs again: launch cleared `reclarify`
/// when it started, and without this the queue would go on to scout with
/// the new inputs never clarified.
fn clarify_again(s: &mut Value, entry: Option<&Value>) {
    if entry.and_then(|e| str_at(e, "workflow")) == Some("clarify") && truthy_at(s, "clarified") {
        reclarify(s);
    }
}

/// the audio inputs that came out with no transcript, made ready to be
/// tried again; how many there were
fn untranscribed(s: &mut Value) -> usize {
    let mut n = 0;
    let Some(inputs) = om(s).get_mut("inputs").and_then(Value::as_array_mut) else {
        return 0;
    };
    for e in inputs {
        let failed = str_at(e, "note").is_some_and(|x| x.starts_with("not transcribed"));
        if str_at(e, "kind") == Some("audio") && !truthy_at(e, "processed") && failed {
            del(e, "note");
            n += 1;
        }
    }
    n
}

fn put_wait(waits: &mut Vec<(String, f64)>, id: &str, at: f64) {
    match waits.iter_mut().find(|(x, _)| x == id) {
        Some(slot) => slot.1 = at,
        None => waits.push((id.to_string(), at)),
    }
}

impl Incubator {
    /* ---------- intake ---------- */

    /// the intake as canopy takes it: links and the repo url checked, every
    /// file's type normalized, the size caps applied on top of `already`
    fn check_intake(
        &self,
        intake: Intake,
        already: usize,
        allow_repo: bool,
    ) -> Result<(Intake, Option<String>), IncubatorError> {
        let mut given: Vec<String> = intake
            .urls
            .iter()
            .map(|u| js_trim(u).to_string())
            .filter(|u| !u.is_empty())
            .collect();
        let mut clone_from = intake
            .repo
            .as_deref()
            .map(js_trim)
            .filter(|r| !r.is_empty())
            .map(str::to_string);
        if clone_from.is_some() && !allow_repo {
            return Err(IncubatorError::new(
                400,
                "a repo is given when a project starts, not later",
            ));
        }
        // A page inside a GitHub repo pasted as the repo (a file's url, a
        // folder's): git answers "repository not found" for it. The repo it sits
        // in is the one to clone, and the page stays a link, so clarify reads
        // what the user pointed at.
        if let Some((repo, page)) = clone_from.as_deref().and_then(repo_page) {
            clone_from = Some(repo);
            let shown = url_without_secret(&page);
            if !given.iter().any(|u| url_without_secret(u) == shown) {
                given.push(page);
            }
        }
        for u in &given {
            if !web_link(u) {
                return Err(IncubatorError::new(
                    400,
                    format!("not a web link: {}", url_without_secret(u)),
                ));
            }
        }
        // a token in a link is never stored or shown
        let urls: Vec<String> = given.iter().map(|u| url_without_secret(u)).collect();
        if let Some(from) = clone_from.as_deref().filter(|f| !network_origin(f)) {
            return Err(IncubatorError::new(
                400,
                format!(
                    "not a git url canopy can clone: {}",
                    url_without_secret(from)
                ),
            ));
        }
        let repo = clone_from.as_deref().map(url_without_secret);
        // nor is one in a link inside the idea's words, which become the title,
        // the slug, the brief and the vault note
        let words = text_without_secrets(&intake.text);
        let mut total = already + words.len();
        // a link is stored as a file of its own, so it counts like one
        for u in urls.iter().chain(repo.iter()) {
            total += u.len() + 1;
        }
        let mut files = Vec::new();
        for f in intake.files {
            let Some(media) = input_type(&f.media_type, &f.label) else {
                return Err(IncubatorError::new(
                    415,
                    format!(
                        "{}: canopy takes audio, images, pdf, text and markdown",
                        f.label
                    ),
                ));
            };
            if f.data.len() > INPUT_FILE_MAX {
                return Err(IncubatorError::new(
                    413,
                    format!("{} is over 25 MB", f.label),
                ));
            }
            if f.data.is_empty() {
                return Err(IncubatorError::new(400, format!("{} is empty", f.label)));
            }
            total += f.data.len();
            files.push(IntakeFile {
                media_type: media,
                ..f
            });
        }
        if total > INPUT_TOTAL_MAX {
            return Err(IncubatorError::new(
                413,
                "a project's inputs come to over 100 MB",
            ));
        }
        if js_trim(&words).is_empty() && urls.is_empty() && files.is_empty() && repo.is_none() {
            return Err(IncubatorError::new(
                400,
                "give an idea, a link, a file or a repo",
            ));
        }
        let clean = Intake {
            text: words,
            urls,
            files,
            repo,
            via: intake.via,
        };
        Ok((clean, clone_from))
    }

    /// one input written under inputs/ and added to the record
    pub(crate) async fn add_entry(
        &self,
        h: &H,
        e: Map<String, Value>,
        file: &str,
        data: Vec<u8>,
    ) -> Result<Value, String> {
        let (entry, name) = {
            let mut sect = self.lock();
            let at = self.now();
            let s = sect.sp(h);
            let n = list_at(s, "inputs")
                .iter()
                .filter_map(|x| num_at(x, "n"))
                .fold(0.0, f64::max)
                + 1.0;
            let name = safe_input_name(n as u64, file);
            let mut entry = e;
            entry.insert("n".into(), num(n));
            entry.insert("name".into(), name.clone().into());
            entry.insert("at".into(), num(at));
            entry.insert("bytes".into(), json!(data.len()));
            let entry = Value::Object(entry);
            // claimed before the write awaits, so an intake running beside this one takes the next number
            let mut inputs = list_at(s, "inputs").to_vec();
            inputs.push(entry.clone());
            set(s, "inputs", Value::Array(inputs));
            (entry, name)
        };
        let store = &self.deps().store;
        let mut wrote = store.write_input(&h.id, &name, data.clone()).await;
        // A file already under this number is what a try cut short left
        // behind: written, and the server gone before the record that names
        // it was saved. No entry holds the number, so the file is no input
        // of the project's, and this write takes its place. Left there, it
        // failed every later try at the same number for good.
        if wrote.as_ref().is_err_and(|err| err.starts_with("EEXIST:")) {
            wrote = match store.remove_input(&h.id, &name).await {
                Ok(()) => store.write_input(&h.id, &name, data).await,
                Err(err) => Err(err),
            };
        }
        if let Err(err) = wrote {
            self.drop_entry(h, &entry);
            return Err(err);
        }
        Ok(entry)
    }

    /// `s.inputs = s.inputs.filter((x) => x !== entry)`: an entry is its number and its name
    fn drop_entry(&self, h: &H, entry: &Value) {
        let mut sect = self.lock();
        let s = sect.sp(h);
        let same = |x: &Value| x.get("n") == entry.get("n") && x.get("name") == entry.get("name");
        let kept: Vec<Value> = list_at(s, "inputs")
            .iter()
            .filter(|x| !same(x))
            .cloned()
            .collect();
        set(s, "inputs", Value::Array(kept));
    }

    async fn take_inputs(&self, h: &H, intake: Intake) -> Result<(), String> {
        let via = intake.via.as_str();
        if !js_trim(&intake.text).is_empty() {
            let e = entry_of(
                "text",
                "text",
                "text/markdown",
                via,
                &first_line(&intake.text, 120),
                true,
            );
            self.add_entry(h, e, "text.md", intake.text.clone().into_bytes())
                .await?;
        }
        for u in &intake.urls {
            let e = entry_of("url", u, "text/uri-list", via, "", false);
            self.add_entry(h, e, "link.url", format!("{u}\n").into_bytes())
                .await?;
        }
        if let Some(repo) = &intake.repo {
            let summary = "the repo to start from, cloned into the seed";
            let e = entry_of("url", repo, "text/uri-list", via, summary, true);
            self.add_entry(h, e, "repo.url", format!("{repo}\n").into_bytes())
                .await?;
        }
        for f in intake.files {
            let e = entry_of(
                input_kind_of(&f.media_type),
                &f.label,
                &f.media_type,
                via,
                "",
                false,
            );
            self.add_entry(h, e, &f.label, f.data).await?;
        }
        Ok(())
    }

    pub async fn create(&self, intake: Intake) -> Result<Value, IncubatorError> {
        let (clean, clone_from) = self.check_intake(intake, 0, true)?;
        let id = (self.deps().new_id)();
        let seeds_dir = join(&self.deps().root, SEEDS_DIR);
        let (h, slug) = {
            let mut sect = self.lock();
            let repo_name = clean.repo.as_deref().map_or("", |r| {
                let bare = r.strip_suffix(".git").unwrap_or(r);
                bare.rsplit(['/', ':']).next().unwrap_or("")
            });
            let first = [js_trim(&clean.text), repo_name]
                .into_iter()
                .find(|x| !x.is_empty())
                .or_else(|| clean.urls.first().map(String::as_str))
                .unwrap_or("");
            // with no words of the user's, a GitHub repo is titled as people say it, until clarify names the project
            let repo_word = clean.repo.as_deref().map(|r| match github_repo(r) {
                Some(gh) => format!("{}/{}", gh.owner, gh.name),
                None => r.to_string(),
            });
            let slugs: Vec<String> = sect
                .handles()
                .iter()
                .map(|x| text(sect.at(x), "slug"))
                .collect();
            let taken = |slug: &str| {
                sect.reserved.contains(slug)
                    || self.deps().seeds.exists(&join(&seeds_dir, slug))
                    || slugs.iter().any(|x| x == slug)
            };
            // claimed before the first await, and given back once the sprout holds it or the intake failed
            let slug = sprout_slug(first, &id, &taken);
            sect.reserved.insert(slug.clone());
            let at = self.now();
            let fallback = repo_word
                .or_else(|| clean.urls.first().cloned())
                .or_else(|| clean.files.first().map(|f| f.label.clone()))
                .unwrap_or_default();
            let mut s = Map::new();
            s.insert("id".into(), id.clone().into());
            s.insert("slug".into(), slug.clone().into());
            s.insert("title".into(), sprout_title(&clean.text, &fallback).into());
            s.insert("status".into(), "queued".into());
            s.insert("repoId".into(), format!("{SEEDS_DIR}/{slug}").into());
            s.insert("seedPath".into(), join(&seeds_dir, &slug).into());
            if let Some(repo) = &clean.repo {
                s.insert("repo".into(), repo.clone().into());
            }
            s.insert("prepared".into(), false.into());
            s.insert("inputs".into(), json!([]));
            s.insert("clarified".into(), false.into());
            s.insert("reclarify".into(), false.into());
            s.insert("flows".into(), json!([]));
            s.insert("spent".into(), json!({ "runs": 0, "workMs": 0 }));
            s.insert("createdAt".into(), num(at));
            s.insert("updatedAt".into(), num(at));
            (sect.alloc(Value::Object(s)), slug)
        };
        let shown_repo = clean.repo.clone();
        let took = self.take_inputs(&h, clean).await;
        let c = {
            let mut sect = self.lock();
            if took.is_ok() {
                sect.enlist(&h);
                if let Some(from) = clone_from.filter(|f| Some(f) != shown_repo.as_ref()) {
                    sect.clone_from.insert(id.clone(), from);
                }
            }
            sect.reserved.remove(&slug);
            took.map_err(IncubatorError::threw)?;
            self.changed_a(&mut sect, &h, Some("started"))
        };
        self.changed_b(c).await;
        let mut sect = self.lock();
        let (me, hh) = (self.clone(), h.clone());
        self.serial(&mut sect, &h, async move {
            me.prepare(&hh).await;
            Ok(())
        });
        Ok(sect.at(&h).clone())
    }

    /// `detail()`: the sprout with what its seed says of it
    pub async fn detail(&self, id: &str) -> Result<Value, IncubatorError> {
        let (h, seed, prepared) = {
            let sect = self.lock();
            let h = self.need(&sect, id)?;
            let s = sect.at(&h);
            (h.clone(), text(s, "seedPath"), truthy_at(s, "prepared"))
        };
        // a refused read (a planted link) shows as nothing rather than failing the sheet
        let read = |rel: &'static str| {
            let reading = prepared.then(|| self.deps().seeds.read(&seed, rel));
            async move {
                match reading {
                    Some(r) => r.await.unwrap_or(None),
                    None => None,
                }
            }
        };
        let (brief, intent, research, retro) = futures_util::join!(
            read(".canopy/brief.md"),
            read(".canopy/intent.md"),
            read(".canopy/research.md"),
            read(".canopy/retro.md")
        );
        let sect = self.lock();
        let s = sect.at(&h);
        let index = index_of(s).map_err(IncubatorError::threw)?;
        Ok(
            json!({ "sprout": s, "brief": brief, "intent": intent, "inputsIndex": index, "research": research, "retro": retro }),
        )
    }

    /// the clarify batch answered, or skipped with None ("go on assumptions")
    pub async fn answer(
        &self,
        id: &str,
        answers: Option<Map<String, Value>>,
    ) -> Result<Value, IncubatorError> {
        let (h, questions, asked_at, seed, words, summary) = {
            let mut sect = self.lock();
            let h = self.need(&sect, id)?;
            let s = sect.sp(&h);
            let questions = list_at(s, "questions").to_vec();
            if str_at(s, "status") != Some("clarifying") || questions.is_empty() {
                return Err(IncubatorError::new(
                    409,
                    "this project has no open questions",
                ));
            }
            let asked_at = s.get("questionsAt").cloned();
            // taken at once, so a second answer racing this one finds none
            del(s, "questions");
            del(s, "questionsAt");
            let words = answers_text(&questions, answers.as_ref(), self.now());
            let n = questions.len();
            let summary = match &answers {
                Some(_) => format!(
                    "answered {n} {}",
                    if n == 1 { "question" } else { "questions" }
                ),
                None => "went on assumptions".to_string(),
            };
            let seed = text(s, "seedPath");
            (h, questions, asked_at, seed, words, summary)
        };
        let mut entry: Option<Value> = None;
        let wrote: Result<(), String> = async {
            let seeds = &self.deps().seeds;
            let intent = seeds
                .read(&seed, ".canopy/intent.md")
                .await?
                .unwrap_or_default();
            let e = entry_of(
                "answers",
                "answers",
                "text/markdown",
                "answer",
                &summary,
                true,
            );
            entry = Some(
                self.add_entry(&h, e, "answers.md", words.clone().into_bytes())
                    .await?,
            );
            let index = index_of(self.lock().at(&h))?;
            self.deps().store.write_index(id, &index).await?;
            seeds.write(&seed, ".canopy/inputs.md", &index).await?;
            // last, so a retry after any throw above appends the answers once
            let next = if js_trim(&intent).is_empty() {
                words.clone()
            } else {
                format!("{}\n\n{words}", js_trim_end(&intent))
            };
            seeds.write(&seed, ".canopy/intent.md", &next).await
        }
        .await;
        if let Err(err) = wrote {
            // the answers input goes with the failed attempt, so a retry adds one, not a second
            if let Some(taken) = &entry {
                self.drop_entry(&h, taken);
                let name = text(taken, "name");
                if let Err(e) = self.deps().store.remove_input(id, &name).await {
                    let slug = text(self.lock().at(&h), "slug");
                    self.log(&format!("{slug}: could not take back {name}: {e}"));
                }
            }
            // a stop that landed meanwhile keeps the questions dropped
            let mut sect = self.lock();
            let s = sect.sp(&h);
            if !sprout_ended(s) {
                set(s, "questions", Value::Array(questions));
                if let Some(at) = asked_at {
                    set(s, "questionsAt", at);
                }
            }
            return Err(IncubatorError::threw(err));
        }
        // The commit waits for the seeds to go quiet, up to two hours on an
        // unisolated backend while any stage runs, and the route must not wait
        // with it. The answers are safe already: the input in canopy's store,
        // the record saved below, intent.md in the seed. So the answer returns
        // now and the commit runs as the sprout's slow work, which the queue
        // waits for before the next stage; a refused commit parks the sprout,
        // as it did. A restart before the commit leaves intent.md for the next
        // stage's own commit, which takes the seed's files.
        let saved = {
            let mut sect = self.lock();
            // a stop that landed while the answers were written stays a stop
            if sprout_ended(sect.at(&h)) {
                return Ok(sect.at(&h).clone());
            }
            set(sect.sp(&h), "status", "queued");
            let c = self.changed_a(&mut sect, &h, None);
            let me = self.clone();
            let saved = futures_util::FutureExt::shared(Box::pin(
                async move { me.changed_b(c).await },
            ) as super::BoxFut<()>);
            // busy from here, before anything awaits, so no pump starts the next
            // stage; the commit goes after the save, so a park it brings is saved last.
            // A dismiss does not wait for it (seed_commit).
            let (me, hh, wait) = (self.clone(), h.clone(), saved.clone());
            self.serial(&mut sect, &h, async move {
                wait.await;
                let (committer, at) = (me.clone(), hh.clone());
                let commit = async move {
                    let title = text(committer.lock().at(&at), "title");
                    committer
                        .commit(&at, &format!("answers: {title}"), "answers")
                        .await;
                };
                me.seed_commit(&hh, commit).await;
                Ok(())
            });
            saved
        };
        saved.await;
        Ok(self.lock().at(&h).clone())
    }

    /// An answer the user gave to a question a stage's run asked (through
    /// AskUserQuestion): an input of its own, written at once to answers.md,
    /// which the judge reads, and the inputs index. It is part of the stage
    /// that asked, so it never sends the chain back to clarify. False when no
    /// sprout's current stage holds the run (a retro's flow is never in
    /// `flows`, and its runs deny every question anyway).
    pub fn run_answered(
        &self,
        run_id: &str,
        questions: &[Value],
        answers: &Map<String, Value>,
    ) -> bool {
        if self.detached() || questions.is_empty() {
            return false;
        }
        let mut sect = self.lock();
        for h in sect.handles() {
            let s = sect.at(&h);
            let Some((_, entry)) = last_flow(s) else {
                continue;
            };
            if truthy_at(entry, "outcome") || sprout_ended(s) {
                continue;
            }
            let flow = str_at(entry, "flowId").and_then(|f| self.deps().flows.get(f));
            let step = flow.as_ref().and_then(|f| {
                list_at(f, "steps")
                    .iter()
                    .find(|st| str_at(st, "runId") == Some(run_id))
            });
            let Some(step) = step else { continue };
            let place = format!("{}, {}", field(entry, "workflow"), field(step, "name"));
            let at = self.now();
            let (me, hh) = (self.clone(), h.clone());
            let (questions, answers) = (questions.to_vec(), answers.clone());
            self.serial(&mut sect, &h, async move {
                me.log_answers(&hh, &place, &questions, &answers, at).await
            });
            return true;
        }
        false
    }

    async fn log_answers(
        &self,
        h: &H,
        place: &str,
        questions: &[Value],
        answers: &Map<String, Value>,
        at: f64,
    ) -> Result<(), String> {
        let record = run_answer_record(place, questions, answers, at);
        let store = &self.deps().store;
        // the whole answer, the user's own words too, in canopy's store alone
        let mut all = store.read_run_answers(&h.id).await?;
        all.push(record.clone());
        store.write_run_answers(&h.id, all.clone()).await?;
        // the input, the index, the vault note and the seed get the summary:
        // the questions and the labels picked, never the user's own words
        let summary = run_answers_summary(&record);
        let e = entry_of(
            "answers",
            "answers",
            "text/markdown",
            "answer",
            &summary,
            true,
        );
        self.add_entry(
            h,
            e,
            "answers.md",
            seed_answers_section(&record).into_bytes(),
        )
        .await?;
        let (index, seed, prepared) = {
            let sect = self.lock();
            let s = sect.at(h);
            (index_of(s)?, text(s, "seedPath"), truthy_at(s, "prepared"))
        };
        store.write_index(&h.id, &index).await?;
        if prepared {
            // rewritten whole from the store, so nothing a stage put in the file survives
            let seeds = &self.deps().seeds;
            seeds
                .write(&seed, ANSWERS_FILE, &seed_answers_text(&all))
                .await?;
            seeds.write(&seed, ".canopy/inputs.md", &index).await?;
        }
        self.changed(h, Some("input")).await;
        Ok(())
    }

    fn at_seed(&self, seed_path: &str) -> Option<(H, Value)> {
        let sect = self.lock();
        let h = sect
            .listed()
            .into_iter()
            .find(|h| str_at(sect.at(h), "seedPath") == Some(seed_path))?;
        let s = sect.at(&h).clone();
        Some((h, s))
    }

    /// The judge's answers.md for the seed at `seed_path`, built from
    /// canopy's own records at the gate, never read from the seed: the
    /// inner None when the sprout has none, the outer None when no sprout
    /// of this server's is there.
    pub async fn answers_evidence(
        &self,
        seed_path: &str,
    ) -> Result<Option<Option<String>>, String> {
        let Some((h, _)) = self.at_seed(seed_path) else {
            return Ok(None);
        };
        let records = self.deps().store.read_run_answers(&h.id).await?;
        Ok(Some(judge_answers_text(&records)))
    }

    /// Why canopy would refuse `p` once scout's judge had passed it, asked
    /// by scout's own check (`@pick-check`) so research hears it first: a
    /// host this backend cannot deploy, a seed already rebuilt for another
    /// source, or what GitHub says of the target or the license. The inner
    /// None when nothing here refuses it; the outer None when no sprout of
    /// this server's is at `seed_path`. Nothing is rebuilt; the build
    /// checks GitHub again.
    pub async fn would_refuse(&self, seed_path: &str, p: &Value) -> Option<Option<String>> {
        let (_, s) = self.at_seed(seed_path)?;
        if let Some(held) = work_refusal(s.get("work"), p) {
            return Some(Some(held));
        }
        let kind = str_at(p, "kind").unwrap_or("");
        if kind != "extend" {
            let why = match &self.deps().ship {
                Some(ship) => ship.ready(str_at(p, "host").unwrap_or("")),
                None => Some("this backend has no deploy set up".to_string()),
            };
            if why.is_some() {
                return Some(why);
            }
        }
        // a seed rebuilt for this source was checked when it was rebuilt
        if kind == "new" || crate::js::truthy(s.get("work")) {
            return Some(None);
        }
        let Some(source) = &self.deps().source else {
            return Some(Some(
                "this backend cannot rebuild a seed for a renovate or extend pick".into(),
            ));
        };
        let target = js_trim(str_at(p, "target").unwrap_or("")).to_string();
        if kind == "extend" {
            return Some(source.extend_target(target).await.err());
        }
        Some(match source.upstream_license(target.clone()).await {
            Err(err) => Some(err),
            Ok(None) => Some(format!(
                "GitHub names no license for {target}, so canopy will not renovate it"
            )),
            Ok(Some(license)) if Some(license.as_str()) != str_at(p, "license") => Some(format!(
                "GitHub says {target} is {license}, not the {} scout read",
                str_at(p, "license").unwrap_or("license")
            )),
            Ok(Some(_)) => None,
        })
    }

    /// more inputs; after clarify has looked, clarify looks again before the next stage
    pub async fn add_inputs(&self, id: &str, intake: Intake) -> Result<Value, IncubatorError> {
        let (h, clean) = {
            let sect = self.lock();
            let h = self.need(&sect, id)?;
            let s = sect.at(&h);
            if sprout_ended(s) {
                return Err(IncubatorError::new(
                    409,
                    "this project has ended; start a new one",
                ));
            }
            // a deploy cannot take the new input in, and would go live over it
            if str_at(s, "status") == Some("deploying") {
                return Err(IncubatorError::new(
                    409,
                    "this project is deploying; add to it once the deploy ends",
                ));
            }
            if str_at(s, "status") == Some("approving") {
                return Err(IncubatorError::new(
                    409,
                    "this project's branch waits for your yes; push it or decline it before adding to it",
                ));
            }
            let already: f64 = list_at(s, "inputs")
                .iter()
                .filter_map(|e| num_at(e, "bytes"))
                .sum();
            let (clean, _) = self.check_intake(intake, already as usize, false)?;
            (h.clone(), clean)
        };
        self.take_inputs(&h, clean)
            .await
            .map_err(IncubatorError::threw)?;
        let c = {
            let mut sect = self.lock();
            // a clarify still under way (running, waiting or parked at a gate) has
            // not read these, so another follows it whenever it ends
            let s = sect.sp(&h);
            let open_clarify = last_flow(s).is_some_and(|(_, last)| {
                str_at(last, "workflow") == Some("clarify") && !truthy_at(last, "outcome")
            });
            if truthy_at(s, "clarified")
                || str_at(s, "status") == Some("clarifying")
                || open_clarify
            {
                reclarify(s);
            }
            // a scout or a build under way works on the pick this input voids: it
            // stops now, and clarify reads the input next
            if self.supersede(&mut sect, &h) {
                let s = sect.sp(&h);
                del(s, "parked");
                set(s, "status", "queued");
            }
            let s = sect.sp(&h);
            if str_at(s, "status") == Some("clarifying") && truthy_at(s, "questions") {
                del(s, "questions");
                del(s, "questionsAt");
                set(s, "status", "queued");
            }
            // A sprout canopy parked, with no flow of it alive, goes back in the
            // queue so clarify reads what came in. One parked at a live gate stays
            // parked: its flow waits on the human.
            let mut requeued = false;
            if str_at(sect.at(&h), "status") == Some("parked")
                && !self
                    .current_flow(sect.at(&h))
                    .is_some_and(|f| flow_active(&f))
            {
                let s = sect.sp(&h);
                del(s, "parked");
                set(s, "status", "queued");
                requeued = true;
            }
            // the sprout is busy from here, so the queue waits for the new inputs to be read
            let (me, hh) = (self.clone(), h.clone());
            self.serial(&mut sect, &h, async move { me.after_inputs(&hh).await });
            if requeued && !truthy_at(sect.at(&h), "prepared") {
                let (me, hh) = (self.clone(), h.clone());
                self.serial(&mut sect, &h, async move {
                    me.prepare(&hh).await;
                    Ok(())
                });
            }
            self.changed_a(&mut sect, &h, Some("input"))
        };
        self.changed_b(c).await;
        Ok(self.lock().at(&h).clone())
    }

    /// Stops the scout or build flow under way, running or parked at a gate,
    /// when new input has voided the pick it works on: true when there was
    /// one. Its end goes on record first, so the flow's own broadcast of the
    /// stop changes nothing.
    fn supersede(&self, st: &mut State, h: &H) -> bool {
        let s = st.at(h);
        let Some((at, entry)) = last_flow(s) else {
            return false;
        };
        let workflow = str_at(entry, "workflow").unwrap_or("");
        if truthy_at(entry, "outcome") || (workflow != "scout" && !is_build_workflow(workflow)) {
            return false;
        }
        let Some(f) = str_at(entry, "flowId").and_then(|id| self.deps().flows.get(id)) else {
            return false;
        };
        if !flow_active(&f) {
            return false;
        }
        self.close_entry(st, h, at, "superseded", &f);
        self.stop_flow(st, &f);
        true
    }

    /// a stage's end on record: its outcome, its digest, and what it spent
    pub(crate) fn close_entry(&self, st: &mut State, h: &H, at: usize, outcome: &str, f: &Value) {
        let s = st.sp(h);
        if let Some(entry) = om(s)
            .get_mut("flows")
            .and_then(Value::as_array_mut)
            .and_then(|flows| flows.get_mut(at))
        {
            set(entry, "outcome", outcome);
            set(entry, "digest", flow_digest(f));
        }
        let spent = |k: &str| {
            s.get("spent").and_then(|x| num_at(x, k)).unwrap_or(0.0)
                + f.get("spent").and_then(|x| num_at(x, k)).unwrap_or(0.0)
        };
        let next = json!({ "runs": num(spent("runs")), "workMs": num(spent("workMs")) });
        set(s, "spent", next);
    }

    pub(crate) async fn after_inputs(&self, h: &H) -> Result<(), String> {
        // a transcript clarify has not read means it reads again
        let added = self.transcribe_all(h).await?;
        let (index, seed, prepared) = {
            let mut sect = self.lock();
            let s = sect.sp(h);
            if added > 0 && truthy_at(s, "clarified") {
                reclarify(s);
            }
            (index_of(s)?, text(s, "seedPath"), truthy_at(s, "prepared"))
        };
        self.deps().store.write_index(&h.id, &index).await?;
        if prepared {
            self.deps()
                .seeds
                .write(&seed, ".canopy/inputs.md", &index)
                .await?;
            // a stage may be running, so a refusal parks nothing: the next stage's own commit says it
            let (me, hh) = (self.clone(), h.clone());
            let committing = async move {
                let (title, slug) = {
                    let sect = me.lock();
                    (text(sect.at(&hh), "title"), text(sect.at(&hh), "slug"))
                };
                if let Err(err) = me
                    .commit_files(&hh, SEED_FILES, &format!("inputs: {title}"))
                    .await
                {
                    me.log(&format!("{slug}: could not commit the inputs index: {err}"));
                }
            };
            self.seed_commit(h, committing).await;
        }
        self.changed(h, None).await;
        Ok(())
    }

    /// The one way canopy commits its files in a seed. None lands on an
    /// extend's branch: there the notes are plain files git does not see,
    /// and this commits nothing.
    pub(crate) async fn commit_files(
        &self,
        h: &H,
        rels: &[&str],
        message: &str,
    ) -> Result<Option<String>, String> {
        let commit = {
            let sect = self.lock();
            let s = sect.at(h);
            if s.get("work").and_then(|w| str_at(w, "kind")) == Some("extend") {
                return Ok(None);
            }
            let rels = rels.iter().map(|r| r.to_string()).collect();
            self.deps()
                .seeds
                .commit(&text(s, "seedPath"), rels, message)
        };
        commit.await
    }

    /// the seed's files committed as canopy; a refusal (a planted link) parks the sprout
    pub(crate) async fn commit(&self, h: &H, message: &str, what: &str) -> bool {
        match self.commit_files(h, SEED_FILES, message).await {
            Ok(_) => true,
            Err(err) => {
                self.park(
                    h,
                    &format!("could not commit the {what}: {err}"),
                    true,
                    None,
                )
                .await;
                false
            }
        }
    }

    pub async fn stop(&self, id: &str) -> Result<Value, IncubatorError> {
        let (h, c) = {
            let mut sect = self.lock();
            let h = self.need(&sect, id)?;
            if sprout_ended(sect.at(&h)) {
                return Ok(sect.at(&h).clone());
            }
            // the status first, so the flow's own broadcast finds the sprout stopped
            let s = sect.sp(&h);
            set(s, "status", "stopped");
            for k in ["parked", "questions", "questionsAt", "handOff"] {
                del(s, k);
            }
            let f = last_flow(s)
                .and_then(|(_, cur)| str_at(cur, "flowId"))
                .and_then(|f| self.deps().flows.get(f));
            if let Some(f) = f {
                self.stop_flow(&mut sect, &f);
            }
            let c = self.changed_a(&mut sect, &h, Some("stopped"));
            (h, c)
        };
        self.changed_b(c).await;
        self.pump();
        Ok(self.lock().at(&h).clone())
    }

    /// The user's answer to a hand-off waiting in the inbox. A yes names
    /// the head it saw, and holds for that commit and remote alone; a no
    /// parks the project with the reason, and nothing is pushed.
    pub async fn approve_hand_off(
        &self,
        id: &str,
        approve: bool,
        head: &str,
        reason: &str,
    ) -> Result<Value, IncubatorError> {
        let (h, c) = {
            let mut sect = self.lock();
            let h = self.need(&sect, id)?;
            let s = sect.sp(&h);
            let review = s
                .get("handOff")
                .filter(|r| crate::js::truthy(Some(r)))
                .cloned();
            let Some(review) = review.filter(|_| str_at(s, "status") == Some("approving")) else {
                return Err(IncubatorError::new(
                    409,
                    "this project has no hand-off waiting for an answer",
                ));
            };
            if approve {
                let at = text(&review, "head");
                if head != at {
                    return Err(IncubatorError::new(
                        409,
                        format!(
                            "the branch is at {} now, not {}; look at it again",
                            js_slice(&at, 12),
                            js_slice(head, 12)
                        ),
                    ));
                }
                set(super::change::sub(s, "handOff"), "approved", true);
                set(s, "status", "queued");
                (h.clone(), Some(self.changed_a(&mut sect, &h, None)))
            } else {
                del(s, "handOff");
                (h.clone(), None)
            }
        };
        match c {
            Some(c) => {
                self.changed_b(c).await;
                self.pump();
            }
            None => {
                let why = one_line(reason, 300);
                let tail = if why.is_empty() {
                    String::new()
                } else {
                    format!(": {why}")
                };
                let reason = format!("the hand-off was declined{tail}; resume to look at it again");
                self.park(&h, &reason, true, None).await;
            }
        }
        Ok(self.lock().at(&h).clone())
    }

    /// a parked sprout goes on: its gated flow resumed, else its stage run again
    pub async fn resume(&self, id: &str, choice: &str) -> Result<Value, IncubatorError> {
        let (h, c, requeued) = {
            let mut sect = self.lock();
            let h = self.need(&sect, id)?;
            if str_at(sect.at(&h), "status") != Some("parked") {
                return Err(IncubatorError::new(409, "only a parked project resumes"));
            }
            let flows = &self.deps().flows;
            // a look back at the park is moot once the project goes on: its retro stops, never holding the stage back
            let pr = sect.at(&h).get("retro").cloned().filter(|r| {
                str_at(r, "for") == Some("park") && str_at(r, "state") == Some("running")
            });
            if let Some(pr) = pr {
                sect.retro_drop(&h);
                if let Some(rf) = str_at(&pr, "flowId").and_then(|f| flows.get(f)) {
                    sect.retro_waiting.remove(&text(&rf, "id"));
                    self.stop_flow(&mut sect, &rf);
                }
            }
            let reason = str_at(sect.at(&h), "parked").map(str::to_string);
            // the user's word that the seed as it is now is the one to ship
            if reason.as_deref().is_some_and(|r| r.starts_with(SEED_MOVED)) {
                del(sect.sp(&h), "builtHead");
            }
            // a memo the speech model failed on is tried again
            let retry = untranscribed(sect.sp(&h));
            let cur = last_flow(sect.at(&h)).map(|(_, e)| e.clone());
            let f = cur
                .as_ref()
                .filter(|e| !truthy_at(e, "outcome"))
                .and_then(|e| str_at(e, "flowId"))
                .and_then(|f| flows.get(f))
                .filter(flow_active);
            let again = retry > 0 && truthy_at(sect.at(&h), "prepared");
            let after = |sect: &mut State| {
                if again {
                    let (me, hh) = (self.clone(), h.clone());
                    self.serial(sect, &h, async move { me.after_inputs(&hh).await });
                }
            };
            if let (Some(cur), Some(f)) = (&cur, &f) {
                let fid = text(f, "id");
                // the status first, so the flow's own broadcast finds it running
                let s = sect.sp(&h);
                let status = workflow_status(str_at(cur, "workflow").unwrap_or(""));
                set(s, "status", status.unwrap_or("researching"));
                del(s, "parked");
                if str_at(f, "status") == Some("gated") {
                    // whatever the flow says next is news: a check run again alone goes
                    // from this gate back to the same gate with nothing said in
                    // between, and that park has to reach the sprout
                    let was = sect.seen.remove(&fid);
                    let resumed = flows.resume(&fid, choice);
                    self.drain(&mut sect);
                    if let Err(err) = resumed {
                        if let Some(was) = was {
                            sect.seen.insert(fid, was);
                        }
                        let s = sect.sp(&h);
                        set(s, "status", "parked");
                        if let Some(reason) = reason {
                            set(s, "parked", reason);
                        }
                        return Err(IncubatorError::new(409, err));
                    }
                } else if str_at(f, "status") == Some("waiting") {
                    // the prompt the backstop parked on still waits: its clock starts
                    // over, so the project parks again if no one answers it
                    let now = self.now();
                    put_wait(&mut sect.stage_waiting, &fid, now);
                }
                after(&mut sect);
                // a flow still running is followed again rather than started a second time
                (h.clone(), self.changed_a(&mut sect, &h, None), false)
            } else {
                let s = sect.sp(&h);
                del(s, "parked");
                set(s, "status", "queued");
                clarify_again(s, cur.as_ref());
                // the queue waits for a retried memo before the stage starts
                after(&mut sect);
                (h.clone(), self.changed_a(&mut sect, &h, None), true)
            }
        };
        self.changed_b(c).await;
        let mut sect = self.lock();
        if requeued {
            if truthy_at(sect.at(&h), "prepared") {
                self.pump_in(&mut sect);
            } else {
                let (me, hh) = (self.clone(), h.clone());
                self.serial(&mut sect, &h, async move {
                    me.prepare(&hh).await;
                    Ok(())
                });
            }
        }
        Ok(sect.at(&h).clone())
    }

    /// an ended sprout off the list; its seed and vault note stay, and the
    /// leftovers sweep deletes its record and raw inputs two weeks later
    pub async fn dismiss(&self, id: &str) -> Result<(), IncubatorError> {
        let (h, notes, work) = {
            let mut sect = self.lock();
            let h = self.need(&sect, id)?;
            if !sprout_ended(sect.at(&h)) {
                return Err(IncubatorError::new(409, "stop the project first"));
            }
            // a retro still looking back on it goes with it
            let retro_flow = sect
                .at(&h)
                .get("retro")
                .and_then(|r| str_at(r, "flowId"))
                .and_then(|f| self.deps().flows.get(f));
            if let Some(f) = retro_flow {
                self.stop_flow(&mut sect, &f);
            }
            // off the list first, so no write starts; then the writes under way finish
            // before the record moves, so none of them puts it back. A seed commit
            // in the slow work is let go of, not waited for (seed_commit).
            sect.unlist(id);
            if let Some(go) = sect.let_go.remove(id) {
                let _ = go.send(());
            }
            (
                h.clone(),
                sect.note_chain.get(id).cloned(),
                sect.work_chain.get(id).cloned(),
            )
        };
        if let Some(chain) = notes {
            chain.await;
        }
        if let Some(chain) = work {
            chain.await;
        }
        if let Err(err) = self.deps().store.dismiss(id).await {
            self.lock().enlist(&h);
            return Err(IncubatorError::threw(err));
        }
        {
            let mut sect = self.lock();
            sect.note_chain.remove(id);
            sect.work_chain.remove(id);
            sect.clone_from.remove(id);
        }
        let seeds_dir = join(&self.deps().root, SEEDS_DIR);
        if let Err(err) = self.deps().share.forget(&seeds_dir, id).await {
            (self.deps().log)(&format!("shared copies of {id} not removed: {err}"));
        }
        let mut sect = self.lock();
        let s = sect.at(&h).clone();
        for f in list_at(&s, "flows") {
            sect.seen.remove(str_at(f, "flowId").unwrap_or(""));
        }
        if let Some(f) = s.get("retro").and_then(|r| str_at(r, "flowId")) {
            sect.seen.remove(f);
        }
        drop(h);
        sect.sweep();
        (self.deps().on_gone)(id);
        Ok(())
    }

    /// The sprouts the last server left, after its flows were restored (a
    /// flow keeps its id): a stage whose flow came back is followed again,
    /// one whose flow is gone runs again, one caught before its seed was
    /// made is prepared again, and open questions wait as they were.
    pub async fn restore(&self) {
        let records = match self.deps().store.list().await {
            Ok(records) => records,
            Err(err) => {
                self.log(&format!("could not read the sprout records: {err}"));
                return;
            }
        };
        // Every record and every flow's status is taken in before the first
        // await, so a flow broadcast that lands while restore writes is a
        // transition from what restore saw, handled once by on_flow.
        let mut requeued: Vec<H> = Vec::new();
        let mut moves: Vec<(H, usize, Value)> = Vec::new();
        let mut retro_moves: Vec<(H, Value)> = Vec::new();
        {
            let mut sect = self.lock();
            let flows = &self.deps().flows;
            let hs: Vec<H> = records
                .into_iter()
                .map(|s| {
                    let h = sect.alloc(s);
                    sect.enlist(&h);
                    h
                })
                .collect();
            for h in hs {
                // a retro under way: its flow followed again, or the retro due again
                let running = sect
                    .at(&h)
                    .get("retro")
                    .cloned()
                    .filter(|r| str_at(r, "state") == Some("running"));
                if let Some(r) = running {
                    match str_at(&r, "flowId").and_then(|f| flows.get(f)) {
                        Some(rf) => {
                            sect.seen.insert(text(&rf, "id"), seen_key(&rf));
                            retro_moves.push((h.clone(), rf));
                        }
                        None => {
                            let now = self.now();
                            let r = super::change::sub(sect.sp(&h), "retro");
                            let tries = num_at(r, "tries").unwrap_or(0.0);
                            if tries >= RETRO_TRIES as f64 {
                                set(r, "state", "failed");
                                let said =
                                    format!("the retro was cut short {} times", field(r, "tries"));
                                set(r, "reason", said);
                                set(r, "endedAt", num(now));
                            } else {
                                set(r, "state", "due");
                            }
                            del(r, "flowId");
                            requeued.push(h.clone());
                        }
                    }
                }
                let s = sect.at(&h);
                if sprout_ended(s) {
                    continue;
                }
                if !truthy_at(s, "prepared") {
                    if str_at(s, "status") == Some("queued") {
                        let (me, hh) = (self.clone(), h.clone());
                        self.serial(&mut sect, &h, async move {
                            me.prepare(&hh).await;
                            Ok(())
                        });
                    }
                    continue;
                }
                let entry = last_flow(s).map(|(at, e)| (at, e.clone()));
                let flow = entry
                    .as_ref()
                    .filter(|(_, e)| !truthy_at(e, "outcome"))
                    .and_then(|(_, e)| str_at(e, "flowId"))
                    .and_then(|f| flows.get(f));
                if let (Some((at, _)), Some(flow)) = (&entry, flow) {
                    let status = str_at(&flow, "status").unwrap_or("");
                    let running = matches!(status, "working" | "waiting");
                    let own = str_at(s, "status").unwrap_or("");
                    // a parked sprout behind a gated flow, or a running one behind a running flow, is as it was
                    let settled = if own == "parked" {
                        status == "gated"
                    } else {
                        RUNNING_STATUSES.contains(&own) && running
                    };
                    sect.seen.insert(text(&flow, "id"), seen_key(&flow));
                    if !settled {
                        moves.push((h.clone(), *at, flow));
                    }
                    continue;
                }
                // a stage in progress with no flow left to follow (or whose end was
                // never taken in) runs again
                if holds_slot(s, None) {
                    let s = sect.sp(&h);
                    set(s, "status", "queued");
                    del(s, "parked");
                    clarify_again(s, entry.as_ref().map(|(_, e)| e));
                    requeued.push(h.clone());
                }
            }
        }
        for h in &requeued {
            self.changed(h, None).await;
        }
        for (h, at, flow) in moves {
            // on_flow already took in a newer status while restore was writing
            if self.lock().seen.get(&text(&flow, "id")) != Some(&seen_key(&flow)) {
                continue;
            }
            self.flow_moved(h, at, flow).await;
        }
        for (h, flow) in retro_moves {
            if self.lock().seen.get(&text(&flow, "id")) != Some(&seen_key(&flow)) {
                continue;
            }
            self.retro_moved(h, flow).await;
        }
        self.pump();
    }

    /// every audio input not yet tried, into a transcript entry of its own;
    /// answers how many transcripts it added
    async fn transcribe_all(&self, h: &H) -> Result<usize, String> {
        let mut added = 0;
        let todo: Vec<Value> = list_at(self.lock().at(h), "inputs")
            .iter()
            .filter(|e| {
                str_at(e, "kind") == Some("audio")
                    && !truthy_at(e, "processed")
                    && !truthy_at(e, "note")
            })
            .cloned()
            .collect();
        // an input is its number: what is said of one lands on the record's own entry
        let mark = |n: &Value, change: &dyn Fn(&mut Value)| {
            let mut sect = self.lock();
            let entry = om(sect.sp(h))
                .get_mut("inputs")
                .and_then(Value::as_array_mut)
                .and_then(|inputs| inputs.iter_mut().find(|x| x.get("n") == Some(n)));
            if let Some(entry) = entry {
                change(entry);
            }
        };
        for e in todo {
            let n = e.get("n").cloned().unwrap_or(Value::Null);
            let note = |words: String| mark(&n, &|x| set(x, "note", words.clone()));
            let Some(transcribe) = &self.deps().transcribe else {
                note("not transcribed: this backend has no speech model set up".into());
                continue;
            };
            let name = text(&e, "name");
            let heard = match self.deps().store.read_input(&h.id, &name).await {
                Ok(data) => transcribe(data, text(&e, "label"), text(&e, "type")).await,
                Err(err) => Err(err),
            };
            let words = match heard {
                Ok(words) => js_trim(&words).to_string(),
                Err(err) => {
                    note(format!("not transcribed: {err}"));
                    continue;
                }
            };
            if words.is_empty() {
                note("not transcribed: the speech model heard nothing".into());
                continue;
            }
            // `.replace(/^\d+-/, "").replace(/\.[^.]*$/, "")`
            let digits = name.bytes().take_while(u8::is_ascii_digit).count();
            let base = match name[digits..].strip_prefix('-') {
                Some(rest) if digits > 0 => rest,
                _ => name.as_str(),
            };
            let base = base.rfind('.').map_or(base, |dot| &base[..dot]);
            // The words stay in the inputs folder: a transcript's words never go
            // to the vault (the spec), so the note and inputs.md say "not
            // summarized yet", the line clarify's prompt tells it to fill in
            let label = format!("{} (transcript)", field(&e, "label"));
            let mut t = entry_of(
                "transcript",
                &label,
                "text/plain",
                str_at(&e, "via").unwrap_or(""),
                "",
                true,
            );
            t.insert("from".into(), n.clone());
            let t = self
                .add_entry(h, t, &format!("{base}.txt"), words.into_bytes())
                .await?;
            // clarify reads the transcript, never the recording, so the recording's
            // line says where its words went rather than waiting on a summary
            let said = format!("a voice memo; its words are in [{}]", field(&t, "n"));
            mark(&n, &|x| {
                set(x, "processed", true);
                set(x, "summary", said.clone());
            });
            added += 1;
            // on record now, not when prepare ends: a server that stops before
            // then finds this memo done, and does not send it to the speech
            // model a second time
            let save = {
                let sect = self.lock();
                (!self.detached() && !sect.gone(h)).then(|| self.deps().store.save(sect.at(h)))
            };
            if let Some(save) = save
                && let Err(err) = save.await
            {
                self.log(&format!("could not save {}: {err}", h.id));
            }
        }
        Ok(added)
    }

    /// the slow half of intake, behind the route's answer
    pub(crate) async fn prepare(&self, h: &H) {
        // each step parks with its own name, so the reason says which one failed
        let failed = |label: &'static str, err: String| async move {
            self.park(h, &format!("could not {label}: {err}"), true, None)
                .await;
        };
        if let Err(err) = self.transcribe_all(h).await {
            return failed("transcribe", err).await;
        }
        let index = index_of(self.lock().at(h));
        let index = match index {
            Ok(index) => index,
            Err(err) => return failed("write the inputs index", err).await,
        };
        if let Err(err) = self.deps().store.write_index(&h.id, &index).await {
            return failed("write the inputs index", err).await;
        }
        if let Err(err) = self.make_seed(h, &index).await {
            return failed("make the seed", err).await;
        }
        // the token, if there was one, is not needed again; a failed clone keeps it for the retry
        self.lock().clone_from.remove(&*h.id);
        if let Err(err) = (self.deps().rescan)().await {
            return failed("rescan for the seed", err).await;
        }
        let c = {
            let mut sect = self.lock();
            if self.detached() || str_at(sect.at(h), "status") != Some("queued") {
                return;
            }
            set(sect.sp(h), "prepared", true);
            // the work chain moves the queue once this is done
            self.changed_a(&mut sect, h, None)
        };
        self.changed_b(c).await;
    }

    async fn make_seed(&self, h: &H, index: &str) -> Result<(), String> {
        let (seed, title, first) = {
            let sect = self.lock();
            let s = sect.at(h);
            let first = list_at(s, "inputs")
                .iter()
                .find(|e| str_at(e, "kind") == Some("text"))
                .map(|t| text(t, "name"));
            (text(s, "seedPath"), text(s, "title"), first)
        };
        if self.deps().seeds.exists(&seed) {
            return Ok(());
        }
        let words = match first {
            Some(name) => decode_utf8(&self.deps().store.read_input(&h.id, &name).await?),
            None => String::new(),
        };
        // a project taken in before intake split a repo's page from its repo
        // (`repo_page`) still holds the page as its repo, and its clone parked
        // on "repository not found": a retry clones the repo the page sits in
        let make = {
            let mut sect = self.lock();
            let held = str_at(sect.at(h), "repo")
                .filter(|r| !r.is_empty())
                .map(str::to_string);
            let from = sect
                .clone_from
                .get(&*h.id)
                .cloned()
                .or_else(|| held.clone());
            let page = from.as_deref().and_then(repo_page);
            if let (Some((repo, _)), Some(_)) = (&page, &held) {
                set(sect.sp(h), "repo", url_without_secret(repo));
            }
            let files = vec![
                (".canopy/brief.md".to_string(), brief_text(&title, &words)),
                (".canopy/inputs.md".to_string(), index.to_string()),
            ];
            let clone = page.map(|(repo, _)| repo).or(from);
            self.deps().seeds.make(&seed, files, clone, &h.id)
        };
        make.await
    }
}
