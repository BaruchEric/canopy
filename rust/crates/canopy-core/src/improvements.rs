//! The improvements list in the config dir (`src/core/improvements.ts`,
//! amendment 5 of the incubator spec): `incubator/improvements.json` holds
//! every key a retro gave, with the sprouts that gave it and the user's
//! answer, and `incubator/improvements.md` is rendered from it for reading.
//! Both are written whole through a rename at 0600; every change goes one
//! after another, so two retros ending together never drop each other's advice.

use crate::fserr::{bun_message, bun_rename_message};
use crate::pathx::join;
use crate::retro::{
    Advice, AdviceEntry, AdviceOffer, KnownAdvice, decide as decide_advice, fold_advice,
    improvements_md, improvements_to_json, known_advice, offered_list, parse_improvements,
};
use crate::store::config_dir;
use crate::types::now_ms;
use rand::Rng as _;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::sync::Arc;
use tokio::sync::Mutex;

/// `incubatorDir()`: `<configDir>/incubator`.
pub fn incubator_dir() -> String {
    join(&config_dir(), "incubator")
}

type OnChangeFn = Arc<dyn Fn(Vec<AdviceOffer>) + Send + Sync>;
type NowFn = Arc<dyn Fn() -> f64 + Send + Sync>;
type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

/// `AdviceFiles`: reads and updates `incubator/improvements.json` and
/// `incubator/improvements.md` serially, notifying `on_change` on each write.
#[derive(Clone)]
pub struct AdviceFiles {
    dir: String,
    on_change: OnChangeFn,
    now: NowFn,
    log: LogFn,
    /// every write, one after another
    lock: Arc<Mutex<()>>,
}

impl Default for AdviceFiles {
    fn default() -> Self {
        Self::new(incubator_dir())
    }
}

impl AdviceFiles {
    pub fn new(dir: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            on_change: Arc::new(|_| {}),
            now: Arc::new(|| now_ms() as f64),
            log: Arc::new(|line| eprintln!("incubator: {line}")),
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn with_on_change<F>(mut self, f: F) -> Self
    where
        F: Fn(Vec<AdviceOffer>) + Send + Sync + 'static,
    {
        self.on_change = Arc::new(f);
        self
    }

    pub fn with_now<F>(mut self, f: F) -> Self
    where
        F: Fn() -> f64 + Send + Sync + 'static,
    {
        self.now = Arc::new(f);
        self
    }

    pub fn with_log<F>(mut self, f: F) -> Self
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        self.log = Arc::new(f);
        self
    }

    fn json_path(&self) -> String {
        join(&self.dir, "improvements.json")
    }

    /// The list as it is on disk; a missing file is empty, a broken one empty
    /// with a log line.
    pub async fn read(&self) -> Vec<AdviceEntry> {
        let path = self.json_path();
        let text = tokio::task::spawn_blocking({
            let path = path.clone();
            move || std::fs::read_to_string(&path).ok()
        })
        .await
        .ok()
        .flatten();
        let Some(text) = text else {
            return Vec::new();
        };
        match parse_improvements(&text) {
            Ok(Some(st)) => st,
            Ok(None) | Err(_) => {
                (self.log)(&format!(
                    "{path} is not an improvements list; it is read as empty and written over at the next retro"
                ));
                Vec::new()
            }
        }
    }

    async fn write(&self, entries: &[AdviceEntry]) -> Result<(), String> {
        let dir = self.dir.clone();
        let json_text = format!(
            "{}\n",
            serde_json::to_string_pretty(&improvements_to_json(entries))
                .map_err(|e| e.to_string())?
        );
        let md_text = improvements_md(entries);
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .map_err(|e| bun_message(&e, "mkdir", &dir))?;
            let put = |name: &str, text: &str| -> Result<(), String> {
                let mut rand_bytes = [0u8; 8];
                rand::rng().fill_bytes(&mut rand_bytes);
                let hex: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
                let tmp = join(
                    &dir,
                    &format!(".{name}.{}.{}.{hex}.tmp", std::process::id(), now_ms()),
                );
                let target = join(&dir, name);
                let result = (|| -> Result<(), String> {
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)
                        .map_err(|e| bun_message(&e, "open", &tmp))?;
                    file.write_all(text.as_bytes())
                        .map_err(|e| bun_message(&e, "write", &tmp))?;
                    std::fs::rename(&tmp, &target)
                        .map_err(|e| bun_rename_message(&e, &tmp, &target))
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                result
            };
            put("improvements.json", &json_text)?;
            put("improvements.md", &md_text)?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn known(&self) -> Vec<KnownAdvice> {
        known_advice(&self.read().await)
    }

    pub async fn offers(&self) -> Vec<AdviceOffer> {
        offered_list(&self.read().await)
    }

    /// A key on offer now, or None.
    pub async fn offer(&self, key: &str) -> Option<AdviceEntry> {
        let st = self.read().await;
        let entry = st.iter().find(|e| e.key == key)?;
        offered_list(&st)
            .iter()
            .any(|o| o.key == key)
            .then(|| entry.clone())
    }

    pub async fn fold(
        &self,
        advice: &[Advice],
        from_id: &str,
        from_title: &str,
    ) -> Result<(), String> {
        if advice.is_empty() {
            return Ok(());
        }
        let _guard = self.lock.lock().await;
        let st = self.read().await;
        let next = fold_advice(&st, advice, from_id, from_title, (self.now)());
        self.write(&next).await?;
        (self.on_change)(offered_list(&next));
        Ok(())
    }

    /// The user's answer on a key; false for a key not on the list.
    pub async fn decide(&self, key: &str, accept: bool) -> Result<bool, String> {
        let _guard = self.lock.lock().await;
        let st = self.read().await;
        let Some(next) = decide_advice(&st, key, accept, (self.now)()) else {
            return Ok(false);
        };
        self.write(&next).await?;
        (self.on_change)(offered_list(&next));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[tokio::test]
    async fn folds_renders_and_reads_back_at_0600_telling_each_change() {
        let dir = tempfile::tempdir().unwrap();
        let dir_str = dir.path().to_string_lossy().into_owned();
        let told: Arc<StdMutex<Vec<Vec<AdviceOffer>>>> = Arc::new(StdMutex::new(Vec::new()));
        let at = Arc::new(AtomicU64::new(10));
        let files = AdviceFiles::new(&dir_str)
            .with_on_change({
                let told = Arc::clone(&told);
                move |o| told.lock().unwrap().push(o)
            })
            .with_now({
                let at = Arc::clone(&at);
                move || at.load(Ordering::Relaxed) as f64
            });

        assert_eq!(files.offers().await, vec![]);
        files
            .fold(
                &[Advice {
                    key: "scout-reads-npm".into(),
                    lesson: "Scout reads npm.".into(),
                    file: Some("scout".into()),
                    edit: None,
                }],
                "sp_1",
                "One",
            )
            .await
            .unwrap();
        at.store(20, Ordering::Relaxed);
        files
            .fold(
                &[Advice {
                    key: "scout-reads-npm".into(),
                    lesson: "Scout reads npm.".into(),
                    file: None,
                    edit: None,
                }],
                "sp_2",
                "Two",
            )
            .await
            .unwrap();

        let offers = files.offers().await;
        assert_eq!(
            offers
                .iter()
                .map(|o| (o.key.as_str(), o.count, o.file.as_deref()))
                .collect::<Vec<_>>(),
            vec![("scout-reads-npm", 2, Some("scout"))]
        );
        assert_eq!(told.lock().unwrap().len(), 2);
        assert_eq!(
            files.known().await,
            vec![KnownAdvice {
                key: "scout-reads-npm".into(),
                lesson: "Scout reads npm.".into(),
                count: 2,
            }]
        );
        let md = std::fs::read_to_string(dir.path().join("improvements.md")).unwrap();
        assert!(md.contains("## scout-reads-npm"));
        assert_eq!(
            std::fs::metadata(dir.path().join("improvements.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(dir.path().join("improvements.md"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            files
                .offer("scout-reads-npm")
                .await
                .map(|e| e.key),
            Some("scout-reads-npm".into())
        );
        assert!(files.decide("scout-reads-npm", false).await.unwrap());
        assert_eq!(files.offers().await, vec![]);
        assert_eq!(files.offer("scout-reads-npm").await, None);
        assert!(!files.decide("nope", true).await.unwrap());
        assert_eq!(told.lock().unwrap().last().cloned(), Some(vec![]));
    }

    #[tokio::test]
    async fn two_folds_at_once_both_land() {
        let dir = tempfile::tempdir().unwrap();
        let files = AdviceFiles::new(dir.path().to_string_lossy().into_owned());
        let a = [Advice {
            key: "a".into(),
            lesson: "a".into(),
            file: None,
            edit: None,
        }];
        let b = [Advice {
            key: "b".into(),
            lesson: "b".into(),
            file: None,
            edit: None,
        }];
        let (r1, r2) = tokio::join!(files.fold(&a, "sp_1", "One"), files.fold(&b, "sp_2", "Two"));
        r1.unwrap();
        r2.unwrap();
        let mut keys: Vec<String> = files.offers().await.into_iter().map(|o| o.key).collect();
        keys.sort();
        assert_eq!(keys, vec!["a", "b"]);
    }

    #[tokio::test]
    async fn a_broken_file_reads_as_empty_with_a_log_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("improvements.json"), "{not json").unwrap();
        let logs: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let files = AdviceFiles::new(dir.path().to_string_lossy().into_owned()).with_log({
            let logs = Arc::clone(&logs);
            move |l| logs.lock().unwrap().push(l.to_string())
        });
        assert_eq!(files.offers().await, vec![]);
        assert!(logs.lock().unwrap()[0].contains("is not an improvements list"));
    }
}
