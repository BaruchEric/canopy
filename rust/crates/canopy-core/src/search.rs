//! Search a checkout's tracked text files (src/core/search.ts).
use crate::{
    exec::git_with,
    js::{num, number_of},
    pathx::{js_trim, js_trim_start},
};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use serde_json::{Value, value::RawValue};

pub const GREP_LIMIT: usize = 500;
pub const LINE_CLIP: usize = 240;

#[derive(Serialize)]
pub struct GrepHit {
    pub file: String,
    pub line: Value,
    pub col: Value,
    pub text: Box<RawValue>,
}

#[derive(Default, Serialize)]
pub struct GrepResult {
    pub hits: Vec<GrepHit>,
    pub truncated: bool,
}

fn grep_args(query: &str) -> [&str; 10] {
    [
        "grep", "-n", "-I", "--column", "-z", "-i", "-F", "-e", query, "--",
    ]
}

fn clip_line(text: &str, col: f64, width: usize) -> (Box<RawValue>, f64) {
    let length = text.encode_utf16().count();
    if length <= width {
        return (serde_json::value::to_raw_value(text).unwrap(), col);
    }
    if col.is_nan() {
        return (serde_json::value::to_raw_value("").unwrap(), col);
    }
    let start = (col - 1.0 - (width / 3) as f64).clamp(0.0, (length - width) as f64);
    let end = (start + width as f64).min(length as f64);
    let mut units = Vec::with_capacity(width + 2);
    if start > 0.0 {
        units.push('…' as u16);
    }
    units.extend(
        text.encode_utf16()
            .skip(start as usize)
            .take(end as usize - start as usize),
    );
    if end < length as f64 {
        units.push('…' as u16);
    }
    (
        crate::jsjson::quote_units(&units),
        col - start + f64::from(start > 0.0),
    )
}

fn parse_grep(out: &str, limit: usize) -> GrepResult {
    let mut result = GrepResult::default();
    for record in out.split('\n').filter(|s| !s.is_empty()) {
        if result.hits.len() >= limit {
            result.truncated = true;
            break;
        }
        let mut fields = record.splitn(4, '\0');
        let (Some(file), Some(line), Some(column)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let raw = fields.next().unwrap_or_default();
        let text = js_trim_start(raw);
        let indent = raw[..raw.len() - text.len()].encode_utf16().count();
        let col = number_of(column) - indent as f64;
        let (text, col) = clip_line(text, if col < 1.0 { 1.0 } else { col }, LINE_CLIP);
        result.hits.push(GrepHit {
            file: file.into(),
            line: num(number_of(line)),
            col: num(col),
            text,
        });
    }
    result
}

pub async fn search_repo(
    path: &str,
    query: &str,
    limit: usize,
    timeout_ms: u64,
) -> Result<GrepResult, String> {
    let result = git_with(path, &grep_args(query), timeout_ms.into(), &[]).await;
    if result.code != 0 && result.code != 1 {
        let error = js_trim(&result.stderr);
        return Err(if error.is_empty() {
            format!("git grep exited {}", result.code)
        } else {
            error.into()
        });
    }
    Ok(parse_grep(&result.stdout, limit))
}

/// Start the next job as soon as any slot is free, preserving the callers' input order.
pub async fn map_pool<T, R, F: Future<Output = R>>(
    items: Vec<T>,
    n: usize,
    run: impl Fn(T) -> F,
) -> Vec<R> {
    let mut results = stream::iter(items.into_iter().enumerate())
        .map(|(index, item)| {
            let work = run(item);
            async move { (index, work.await) }
        })
        .buffer_unordered(n.max(1))
        .collect::<Vec<_>>()
        .await;
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn idle_workers_take_the_next_repo_and_the_results_keep_input_order() {
        let (started, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let holds: Vec<_> = (0..4).map(|_| tokio::sync::oneshot::channel()).collect();
        let (releases, waits): (Vec<_>, Vec<_>) = holds.into_iter().unzip();
        let jobs = waits.into_iter().enumerate().collect();
        let run = tokio::spawn(async move {
            map_pool(jobs, 2, |(id, wait)| {
                let started = started.clone();
                async move {
                    started.send(id).unwrap();
                    wait.await.unwrap();
                    id
                }
            })
            .await
        });
        assert_eq!(observed.recv().await, Some(0));
        assert_eq!(observed.recv().await, Some(1));
        assert!(observed.try_recv().is_err());
        let mut releases = releases.into_iter();
        let first = releases.next().unwrap();
        for next in [2, 3] {
            releases.next().unwrap().send(()).unwrap();
            assert_eq!(observed.recv().await, Some(next));
        }
        releases.next().unwrap().send(()).unwrap();
        first.send(()).unwrap();
        assert_eq!(run.await.unwrap(), [0, 1, 2, 3]);
    }

    #[test]
    fn fixed_strings_and_null_delimited_records_keep_their_paths_and_columns() {
        assert_eq!(&grep_args("-rf")[7..], ["-e", "-rf", "--"]);
        let out = "docs/a: b.md\x003\x0011\x00        needle\nx\x001\x001\x00another\n";
        let result = parse_grep(out, 1);
        assert!(result.truncated);
        assert_eq!(result.hits[0].file, "docs/a: b.md");
        assert_eq!(result.hits[0].col, 3);
        assert_eq!(result.hits[0].text.get(), r#""needle""#);
        assert!(!parse_grep(out, 2).truncated);
        assert!(parse_grep("", 1).hits.is_empty());
    }

    #[test]
    fn clip_centers_matches_and_preserves_utf16_slice_edges() {
        let text = format!("{}needle{}", "a".repeat(300), "b".repeat(300));
        let (text, column) = clip_line(&text, 301., 80);
        let clipped: String = serde_json::from_str(text.get()).unwrap();
        assert!(clipped.starts_with('…') && clipped.ends_with('…'));
        assert_eq!(
            &clipped
                .chars()
                .skip(column as usize - 1)
                .take(6)
                .collect::<String>(),
            "needle"
        );
        assert_eq!(clip_line("a😀z", 1., 2).0.get(), r#""a\ud83d…""#);
        assert_eq!(clip_line("a😀z", 3., 2).0.get(), r#""…\ude00z""#);
    }
}
