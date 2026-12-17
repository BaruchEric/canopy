//! A file sent with a message to a run (FR-092). The page uploads it, the
//! server files it under `pastes/` in the config dir beside a shell's pasted
//! images, and the message names it as `@path`, which is how a person names a
//! file at the terminal. Claude Code reads an `@path` itself, a picture too.
//! Codex and Antigravity take a picture as an input of its own, so their
//! drivers look the message over for the pictures it names.

use crate::pathx::join;
use regex::Regex;
use std::sync::{LazyLock, Mutex};

/// The largest file the server takes (25 MB, as the clipboard's).
pub const ATTACH_MAX: usize = 25 * 1024 * 1024;

/// How much of a file's own name is kept.
const NAME_MAX: usize = 80;

/// The pictures an agent reads, by extension.
const IMAGES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

/// A picture's media type by its name, or `None` for any other file.
pub fn image_type(name: &str) -> Option<&'static str> {
    let (_, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    IMAGES.iter().find_map(|&(e, t)| (e == ext).then_some(t))
}

/// `name` with nothing in it a shell, a path or an `@` mention would read:
/// its last part, letters and digits with `.`, `_` and `-`, a dash for any
/// run of the rest, the extension kept when it is cut.
fn plain_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out = String::new();
    for c in last.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches(['.', '-']);
    if out.len() <= NAME_MAX {
        return if out.is_empty() {
            "file".into()
        } else {
            out.into()
        };
    }
    match out.rsplit_once('.') {
        Some((stem, ext)) if ext.len() < 12 => {
            let room = NAME_MAX - ext.len() - 1;
            format!("{}.{ext}", &stem[..room.min(stem.len())])
        }
        _ => out[..NAME_MAX].into(),
    }
}

/// The file `name` sent to run `run` at `now` is saved as:
/// `<run>-<ms>-<name>`. Photos picked together share a name and a moment, so
/// each takes a millisecond of its own.
pub fn attach_name(run: &str, name: &str, now: i64) -> String {
    static LAST: Mutex<i64> = Mutex::new(0);
    let at = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        *last = now.max(*last + 1);
        *last
    };
    format!("{run}-{at}-{}", plain_name(name))
}

/// Whether `file` is a name `attach_name` gave a file of `run`'s, and so one
/// the run's page may read back.
pub fn attached_to(run: &str, file: &str) -> bool {
    !run.is_empty()
        && !file.contains(['/', '\\'])
        && file
            .strip_prefix(run)
            .and_then(|rest| rest.strip_prefix('-'))
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(at, name)| {
                !at.is_empty() && at.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty()
            })
}

/// The words a message names the file by: `@path`, quoted when the path has
/// a space in it.
pub fn attach_text(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

static MENTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(^|\s)@(?:"([^"\n]+)"|(\S+))"#).expect("a fixed pattern"));

/// The files under `dir` a message names, in order.
pub fn attached_in(text: &str, dir: &str) -> Vec<String> {
    MENTION
        .captures_iter(text)
        .filter_map(|c| c.get(2).or_else(|| c.get(3)))
        .map(|m| m.as_str())
        .filter(|p| is_file_of(p, dir))
        .map(str::to_string)
        .collect()
}

fn is_file_of(path: &str, dir: &str) -> bool {
    path.rsplit_once('/')
        .is_some_and(|(at, name)| at == dir && !name.is_empty() && name != "..")
}

/// The message without the files it names under `dir`: what a run is named
/// from. A message that is files alone gives nothing.
pub fn words_in(text: &str, dir: &str) -> String {
    let out = MENTION.replace_all(text, |c: &regex::Captures| {
        let path = c.get(2).or_else(|| c.get(3)).map_or("", |m| m.as_str());
        if is_file_of(path, dir) {
            c.get(1).map_or("", |m| m.as_str()).to_string()
        } else {
            c[0].to_string()
        }
    });
    crate::pathx::js_trim(&out).to_string()
}

/// `attached_in` canopy's own folder, the pictures alone, each with its type.
pub fn attached_images(text: &str) -> Vec<(String, &'static str)> {
    // most messages name no file, and those ask nothing of the config dir
    if !text.contains('@') {
        return vec![];
    }
    attached_in(text, &crate::paste::paste_dir())
        .into_iter()
        .filter_map(|p| image_type(&p).map(|t| (p, t)))
        .collect()
}

/// `words_in` canopy's own folder.
pub fn words_of(text: &str) -> String {
    if !text.contains('@') {
        return text.to_string();
    }
    words_in(text, &crate::paste::paste_dir())
}

/// Whether a message is a command as Claude Code reads one: `/` and a name
/// as its first word. A path has a second slash, so it is not one.
pub fn is_command(message: &str) -> bool {
    static COMMAND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/[A-Za-z0-9][A-Za-z0-9:_.-]*(\s|$)").expect("a fixed pattern")
    });
    COMMAND.is_match(crate::pathx::js_trim(message))
}

/// What stands for the run in the name of a file sent before its run began:
/// the one a chat's start carries.
pub const NOT_STARTED: &str = "new";

/// Where a saved file of a run's is, for the route that reads it back.
pub fn attach_path_in(config: &str, file: &str) -> String {
    join(&crate::paste::paste_dir_in(config), file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = "/c/pastes";

    #[test]
    fn a_files_name_keeps_nothing_a_path_or_a_mention_would_read() {
        for (name, plain) in [
            ("IMG 2041.jpeg", "IMG-2041.jpeg"),
            ("../../etc/passwd", "passwd"),
            ("C:\\x\\a b.pdf", "a-b.pdf"),
            ("café @ noon.png", "caf-noon.png"),
            (".env", "env"),
            ("", "file"),
            ("写真", "file"),
        ] {
            assert_eq!(plain_name(name), plain, "{name}");
        }
        let long = plain_name(&format!("{}.png", "a".repeat(300)));
        assert_eq!(long.len(), 80);
        assert!(long.ends_with(".png"));
    }

    #[test]
    fn photos_picked_together_get_names_of_their_own() {
        let a = attach_name("f951f3b1", "image.jpg", 5);
        let b = attach_name("f951f3b1", "image.jpg", 5);
        assert_ne!(a, b);
        assert!(attached_to("f951f3b1", &a));
        assert!(attached_to("f951f3b1", &b));
    }

    #[test]
    fn a_run_reads_back_its_own_files_and_no_others() {
        assert!(attached_to("ab12", "ab12-17-a.png"));
        for (run, file) in [
            ("ab12", "ab13-17-a.png"),
            ("ab12", "ab12-17-../x"),
            ("ab12", "ab12-x-a.png"),
            ("ab12", "ab12-17-"),
            ("ab12", "ab12"),
            ("", "-17-a.png"),
        ] {
            assert!(!attached_to(run, file), "{run} {file}");
        }
    }

    #[test]
    fn a_message_gives_up_the_files_it_names() {
        let text = "what is wrong here?\n\n@/c/pastes/r-1-a.png\n@/c/pastes/r-2-b.pdf see @src/app.ts and @/c/pastes/../x";
        assert_eq!(
            attached_in(text, DIR),
            ["/c/pastes/r-1-a.png", "/c/pastes/r-2-b.pdf"]
        );
        assert_eq!(
            words_in("look\n\n@/c/pastes/r-1-a.png", DIR),
            "look",
            "a run is named from the words alone"
        );
        assert_eq!(words_in("@/c/pastes/r-1-a.png", DIR), "");
        assert_eq!(words_in("see @src/app.ts", DIR), "see @src/app.ts");
        let spaced = attach_text("/my config/pastes/r-1-a.png");
        assert_eq!(spaced, "@\"/my config/pastes/r-1-a.png\"");
        assert_eq!(
            attached_in(&spaced, "/my config/pastes"),
            ["/my config/pastes/r-1-a.png"]
        );
    }

    #[test]
    fn pictures_are_told_by_extension() {
        assert_eq!(image_type("a.PNG"), Some("image/png"));
        assert_eq!(image_type("a.jpeg"), Some("image/jpeg"));
        assert_eq!(image_type("a.svg"), None);
        assert_eq!(image_type("png"), None);
    }

    #[test]
    fn a_command_is_a_slash_and_a_name() {
        for yes in [
            "/commit",
            "  /review the last change",
            "/superpowers:brainstorming x",
        ] {
            assert!(is_command(yes), "{yes}");
        }
        for no in ["/Users/eric/x is broken", "/", "commit", "a /commit", "//x"] {
            assert!(!is_command(no), "{no}");
        }
    }
}
