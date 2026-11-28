//! `new Bun.Glob(pattern).match(path)`, the matcher the review rules'
//! `approve` globs go through (core/review.ts). Built as a regex over the
//! whole path, with Bun's rules as Bun printed them for each case in the
//! test below:
//!
//! - `*` and `?` stop at `/`; dotfiles match (Bun's `dot` is on).
//! - `**` as a whole segment crosses folders: `**/` takes zero or more
//!   segments, a trailing `/**` one `/` and anything after, so `docs/**`
//!   is not `docs`; a `**` inside a segment is a `*`.
//! - `[abc]`, `[a-z]`, `[!a]` and `[^a]`, a `]` first in a class taken
//!   literally, a class that never closes taken as a `[`.
//! - `{a,b}`, nested, `{}` the empty string, an unmatched brace literal.
//! - a leading `!` (each one) turns the answer over.
//! - `\` before one of `*?[]{}!\` is that character; before anything else
//!   Bun matches nothing, and neither does this.

use regex::Regex;

const SPECIAL: &str = "*?[]{}!\\";

/// a class that matches no character
const NOTHING: &str = "[a&&b]";

struct Conv<'a> {
    s: &'a [char],
    i: usize,
}

impl Conv<'_> {
    /// at the start of a segment: the pattern's start, after `/`, or right
    /// after a brace's `{` or `,` that itself follows one
    fn segment_start(&self, start: usize, seg_open: bool) -> bool {
        (self.i == start && seg_open) || (self.i > 0 && self.s[self.i - 1] == '/')
    }

    /// a class from `[`, or None when it never closes
    fn class(&mut self) -> Option<String> {
        let mut j = self.i + 1;
        let mut out = String::from("[");
        if matches!(self.s.get(j), Some('!') | Some('^')) {
            out.push('^');
            j += 1;
        }
        let first = j;
        loop {
            let c = *self.s.get(j)?;
            if c == ']' && j > first {
                break;
            }
            if c == '\\' {
                let n = *self.s.get(j + 1)?;
                out.push_str(&regex::escape(&n.to_string()));
                j += 2;
                continue;
            }
            if c == '-' && j > first && self.s.get(j + 1).is_some_and(|n| *n != ']') {
                out.push('-');
                j += 1;
                continue;
            }
            out.push_str(&regex::escape(&c.to_string()));
            j += 1;
        }
        out.push(']');
        self.i = j + 1;
        Some(out)
    }

    /// the index of the brace closing the one at `self.i`, if any
    fn brace_end(&self) -> Option<usize> {
        let mut depth = 0;
        let mut j = self.i;
        while j < self.s.len() {
            match self.s[j] {
                '\\' => j += 1,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(j);
                    }
                }
                _ => {}
            }
            j += 1;
        }
        None
    }

    /// The regex for `s[start..end]`; `seg_open` when `start` begins a segment.
    fn run(&mut self, end: usize, seg_open: bool, in_brace: bool) -> String {
        let start = self.i;
        let mut out = String::new();
        while self.i < end {
            let c = self.s[self.i];
            match c {
                '*' => {
                    let double = self.s.get(self.i + 1) == Some(&'*');
                    let at_start = self.segment_start(start, seg_open);
                    let after = self.s.get(self.i + 2).copied();
                    let ends =
                        self.i + 2 >= end || (in_brace && matches!(after, Some(',') | Some('}')));
                    if double && at_start && after == Some('/') && self.i + 2 < end {
                        out.push_str("(?:.*/)?");
                        self.i += 3;
                    } else if double && at_start && ends {
                        out.push_str(".*");
                        self.i += 2;
                    } else {
                        out.push_str("[^/]*");
                        self.i += if double { 2 } else { 1 };
                    }
                }
                '?' => {
                    out.push_str("[^/]");
                    self.i += 1;
                }
                '[' => match self.class() {
                    Some(cls) => out.push_str(&cls),
                    None => {
                        out.push_str(r"\[");
                        self.i += 1;
                    }
                },
                '{' => match self.brace_end().filter(|e| *e < end) {
                    Some(close) => {
                        let open_seg = self.segment_start(start, seg_open);
                        let mut alts = vec![];
                        let mut j = self.i + 1;
                        let mut part = j;
                        let mut depth = 0;
                        while j < close {
                            match self.s[j] {
                                '\\' => j += 1,
                                '{' => depth += 1,
                                '}' => depth -= 1,
                                ',' if depth == 0 => {
                                    alts.push((part, j));
                                    part = j + 1;
                                }
                                _ => {}
                            }
                            j += 1;
                        }
                        alts.push((part, close));
                        let mut words = vec![];
                        for (a, b) in alts {
                            let mut sub = Conv { s: self.s, i: a };
                            words.push(sub.run(b, open_seg, true));
                        }
                        out.push_str(&format!("(?:{})", words.join("|")));
                        self.i = close + 1;
                    }
                    None => {
                        out.push_str(r"\{");
                        self.i += 1;
                    }
                },
                '\\' => {
                    match self.s.get(self.i + 1) {
                        Some(n) if SPECIAL.contains(*n) => {
                            out.push_str(&regex::escape(&n.to_string()))
                        }
                        _ => out.push_str(NOTHING),
                    }
                    self.i += 2;
                }
                c => {
                    out.push_str(&regex::escape(&c.to_string()));
                    self.i += 1;
                }
            }
        }
        out
    }
}

/// A compiled glob.
pub struct Glob {
    re: Option<Regex>,
    negated: bool,
}

impl Glob {
    pub fn new(pattern: &str) -> Glob {
        let mut chars: Vec<char> = pattern.chars().collect();
        let mut negated = false;
        while chars.first() == Some(&'!') {
            negated = !negated;
            chars.remove(0);
        }
        let mut c = Conv { s: &chars, i: 0 };
        let body = c.run(chars.len(), true, false);
        Glob {
            re: Regex::new(&format!("^(?s:{body})$")).ok(),
            negated,
        }
    }

    /// `glob.match(path)`
    pub fn matches(&self, path: &str) -> bool {
        self.re.as_ref().is_some_and(|r| r.is_match(path)) != self.negated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_what_bun_glob_matches() {
        // each line is what Bun 1.4 printed for new Bun.Glob(g).match(p)
        let cases: &[(&str, &str, bool)] = &[
            ("*.md", "a.md", true),
            ("*.md", "docs/a.md", false),
            ("**/*.md", "a.md", true),
            ("**/*.md", "docs/a.md", true),
            ("docs/**", "docs", false),
            ("docs/**", "docs/a", true),
            ("docs/**", "docs/a/b", true),
            ("docs/**/x", "docs/x", true),
            ("docs/**/x", "docs/a/b/x", true),
            ("a?c", "abc", true),
            ("a?c", "a/c", false),
            ("[ab]x", "ax", true),
            ("[!ab]x", "cx", true),
            ("[^ab]x", "ax", false),
            ("[a-c]x", "bx", true),
            ("{a,b}.ts", "a.ts", true),
            ("{a,b}.ts", "c.ts", false),
            ("src/{lib,spec}/**", "src/lib/x.ts", true),
            ("!a.ts", "b.ts", true),
            ("!a.ts", "a.ts", false),
            ("\\*.ts", "*.ts", true),
            ("\\*.ts", "a.ts", false),
            ("*", ".hidden", true),
            ("**", ".a/b", true),
            ("src/*", "src/.x", true),
            ("a/**/b", "a/b", true),
            ("**/b", "b", true),
            ("**", "", true),
            ("a*", "a", true),
            ("*a*", "bab", true),
            ("src/**/*.ts", "src/a.ts", true),
            ("scripts/**", "scripts/x.sh", true),
            ("lib/", "lib/", true),
            ("lib", "lib/x", false),
            ("**/secret*", "x/y/secret.key", true),
            ("a/*/c", "a/b/c", true),
            ("a/*/c", "a/b/d/c", false),
            ("{a,b/**}", "b/x/y", true),
            ("[a-]x", "-x", true),
            ("[]a]x", "]x", true),
            ("a**b", "axxb", true),
            ("a**b", "ax/xb", false),
            ("**.md", "a/b.md", false),
            ("*.{md,txt}", "x.txt", true),
            ("{*.md,docs/**}", "docs/y.ts", true),
            ("a/**", "a/", true),
            ("src/[a", "src/[a", true),
            ("x{a}y", "xay", true),
            ("x{,a}y", "xy", true),
            ("**/", "a/", true),
            ("*/", "a/", true),
            ("a\\b", "ab", false),
            ("a\\b", "a\\b", false),
            ("a\\*", "a*", true),
            ("a\\*", "ab", false),
            ("\\[a]", "[a]", true),
            ("\\{a}", "{a}", true),
            ("a\\?", "a?", true),
            ("a\\?", "ab", false),
            ("!src/**", "src/a", false),
            ("!src/**", "lib/a", true),
            ("!!a", "a", true),
            ("a!b", "a!b", true),
            ("{a,{b,c}}", "c", true),
            ("{a/**,b}", "a/x/y", true),
            ("x/{a,b}/**/y", "x/b/q/y", true),
            ("**/x/**", "x", false),
            ("**/x/**", "a/x/b", true),
            ("**/x/**", "x/", true),
            ("a/**/", "a/b/", true),
            ("a/**", "a", false),
            ("*/**", "a", false),
            ("**/**", "a/b", true),
            ("a/**/**/b", "a/b", true),
            ("[a-c][0-9]", "b5", true),
            ("[[]x", "[x", true),
            ("[!]a]", "b", true),
            ("[!]a]", "]", false),
            ("[\\]]", "]", true),
            ("[a\\-z]", "-", true),
            ("[a\\-z]", "m", false),
            ("{}", "", true),
            ("{a}", "a", true),
            ("a{b", "a{b", true),
            ("a}b", "a}b", true),
            ("?", "", false),
            ("?", "/", false),
            ("[/]", "/", true),
            ("*", "a/b", false),
            ("**", "a/b/c", true),
            ("A*", "a", false),
            (".*", ".git", true),
            ("**/.github/**", ".github/x", true),
        ];
        for (g, p, want) in cases {
            assert_eq!(Glob::new(g).matches(p), *want, "{g} on {p}");
        }
    }
}
