//! What "Allow … for this session" grants in a headless Agent tab, and what
//! always asks however much was allowed (docs/ROUND5.md, "Session allows").
//!
//! - Shell tools (Bash, PowerShell): a session allow is the first word of each
//!   command in the line, as Claude Code's own rule syntax spells it
//!   (`Bash(git:*)`). A later line is covered only when every command in it
//!   starts with an allowed word and nothing runs inside it (`$(…)`, backticks,
//!   `{…}`, `&` in PowerShell).
//! - Words that run other commands (sudo, env, xargs, sh, eval, …) or that are on
//!   the always-ask list are never allowed for a session.
//! - Always asks: the always-ask list (profile `broadcast.confirm_prefixes`,
//!   shared with broadcast), sudo and friends, piping into a shell, `find -exec`
//!   / `-delete`, and redirects or `tee` to a path outside the project folder.
//!   Profile `agents.always_ask = false` turns these off.
//! - File tools (Read, Write, Edit, …): an allow is the file's folder and below
//!   (`Write(src/**)`; a file in the project root allows only the root,
//!   `Write(./*)`). A path outside the project folder always asks.
//! - Other tools: the whole tool, as before.
//!
//! Pure and tested below. The parsing errs towards asking: a line it can't read,
//! or reads oddly, is never covered by a session allow.

use serde::Serialize;
use serde_json::Value;

/// Words that run another command (or a script) given as arguments: an allow on
/// one would be an allow on everything.
const RUNNERS: &[&str] = &[
    "sudo",
    "doas",
    "su",
    "pkexec",
    "runas",
    "gsudo",
    "env",
    "command",
    "exec",
    "builtin",
    "nohup",
    "time",
    "nice",
    "ionice",
    "timeout",
    "stdbuf",
    "setsid",
    "xargs",
    "parallel",
    "watch",
    "eval",
    "source",
    ".",
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "busybox",
    "ssh",
    "script",
    "pwsh",
    "powershell",
    "cmd",
    "start-process",
    "invoke-command",
    "invoke-expression",
    "iex",
    "foreach-object",
    "%",
    "where-object",
    "?",
    "start-job",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
];
/// Raise privileges: always ask.
const PRIVILEGE: &[&str] = &["sudo", "doas", "su", "pkexec", "runas", "gsudo"];
/// Looked past to find the command that really runs (`env X=1 rm …`).
const WRAPPERS: &[&str] = &[
    "env", "command", "exec", "builtin", "nohup", "time", "nice", "ionice", "timeout", "stdbuf",
    "setsid", "xargs",
];
/// Piping into one of these runs whatever came down the pipe.
const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "busybox",
    "pwsh",
    "powershell",
    "cmd",
    "iex",
    "invoke-expression",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
];
/// PowerShell aliases, for the always-ask list (`del x` is `Remove-Item x`).
const PS_ALIASES: &[(&str, &str)] = &[
    ("rm", "remove-item"),
    ("del", "remove-item"),
    ("erase", "remove-item"),
    ("rd", "remove-item"),
    ("ri", "remove-item"),
    ("rmdir", "remove-item"),
    ("kill", "stop-process"),
    ("spps", "stop-process"),
    ("iex", "invoke-expression"),
];
/// Redirect targets that write nowhere.
const SINKS: &[&str] = &["/dev/null", "/dev/stdout", "/dev/stderr", "$null", "nul"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Scope {
    /// Every use of the tool.
    All,
    /// Shell commands starting with this word.
    Command { word: String },
    /// Files in `dir` (relative to the project, `/`-separated; "" = the root),
    /// and below it when `deep`.
    Dir { dir: String, deep: bool },
}

/// One session allow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rule {
    pub tool: String,
    pub scope: Scope,
}

impl Rule {
    /// Claude Code's permission-rule spelling: `Bash(git:*)`, `Write(src/**)`.
    pub fn pattern(&self) -> String {
        match &self.scope {
            Scope::All => self.tool.clone(),
            Scope::Command { word } => format!("{}({word}:*)", self.tool),
            Scope::Dir { dir, deep: true } => format!("{}({dir}/**)", self.tool),
            Scope::Dir { dir, deep: false } if dir.is_empty() => format!("{}(./*)", self.tool),
            Scope::Dir { dir, .. } => format!("{}({dir}/*)", self.tool),
        }
    }

    /// For the dialog's button: "git …", "Write in src/".
    pub fn label(&self) -> String {
        match &self.scope {
            Scope::All => self.tool.clone(),
            Scope::Command { word } => format!("{word} …"),
            Scope::Dir { dir, deep: true } => format!("{} in {dir}/", self.tool),
            Scope::Dir { .. } => format!("{} in the project folder (not subfolders)", self.tool),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Shell { posix: bool },
    Path,
    Other,
}

fn kind(tool: &str) -> Kind {
    match tool {
        "Bash" => Kind::Shell { posix: true },
        "PowerShell" => Kind::Shell { posix: false },
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => Kind::Path,
        _ => Kind::Other,
    }
}

/// A run's permission policy.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// The project folder (the run's cwd).
    pub cwd: String,
    /// Profile `agents.always_ask`.
    pub always_ask: bool,
    /// Profile `broadcast.confirm_prefixes`.
    pub prefixes: Vec<String>,
}

impl Policy {
    /// Why this call must ask even if a session allow covers it; None = it may
    /// be covered.
    pub fn always_asks(&self, tool: &str, input: &Value) -> Option<String> {
        match kind(tool) {
            Kind::Shell { posix } => {
                if !self.always_ask {
                    return None;
                }
                let p = parse(command(input)?, posix)?;
                p.segs.iter().find_map(|s| self.danger(s, posix))
            }
            Kind::Path => {
                let f = file(input)?;
                rel_parts(&self.cwd, f)
                    .is_none()
                    .then(|| format!("{f} is outside the project folder"))
            }
            Kind::Other => None,
        }
    }

    /// What "Allow … for this session" would grant for this call, or why it is
    /// not offered.
    pub fn propose(&self, tool: &str, input: &Value) -> Result<Vec<Rule>, String> {
        let rule = |scope| Rule {
            tool: tool.to_string(),
            scope,
        };
        match kind(tool) {
            Kind::Shell { posix } => {
                let cmd = command(input).ok_or("no command")?;
                let p = parse(cmd, posix).ok_or("Charon could not read this command")?;
                if p.nested {
                    return Err(
                        "it runs a command inside the command ($(…), backticks, {…} or &)".into(),
                    );
                }
                let mut out: Vec<Rule> = Vec::new();
                for s in &p.segs {
                    let Some(w) = s.words.first() else { continue };
                    if leading_assignment(&s.words, posix) {
                        return Err("it sets variables before the command".into());
                    }
                    let b = bin(w, posix);
                    if RUNNERS.contains(&b.as_str()) {
                        return Err(format!(
                            "{w} runs other commands, so it is never allowed for a whole session"
                        ));
                    }
                    if self.listed_word(&b, posix) {
                        return Err(format!("{w} always asks"));
                    }
                    if !out.iter().any(
                        |r| matches!(&r.scope, Scope::Command { word } if same(word, w, posix)),
                    ) {
                        out.push(rule(Scope::Command { word: w.clone() }));
                    }
                }
                if out.is_empty() {
                    return Err("no command".into());
                }
                Ok(out)
            }
            Kind::Path => {
                let Some(f) = file(input) else {
                    return Ok(vec![rule(Scope::All)]);
                };
                let mut parts = rel_parts(&self.cwd, f).ok_or("outside the project folder")?;
                parts.pop();
                Ok(vec![rule(if parts.is_empty() {
                    Scope::Dir {
                        dir: String::new(),
                        deep: false,
                    }
                } else {
                    Scope::Dir {
                        dir: parts.join("/"),
                        deep: true,
                    }
                })])
            }
            Kind::Other => Ok(vec![rule(Scope::All)]),
        }
    }

    /// The allows that cover this call (their patterns), or None. Callers check
    /// `always_asks` first.
    pub fn covered(&self, rules: &[Rule], tool: &str, input: &Value) -> Option<String> {
        let mine: Vec<&Rule> = rules.iter().filter(|r| r.tool == tool).collect();
        if mine.is_empty() {
            return None;
        }
        match kind(tool) {
            Kind::Shell { posix } => {
                let p = parse(command(input)?, posix)?;
                if p.nested {
                    return None;
                }
                let mut used: Vec<String> = Vec::new();
                for s in &p.segs {
                    let Some(w) = s.words.first() else { continue };
                    if leading_assignment(&s.words, posix) {
                        return None;
                    }
                    let r = mine.iter().find(
                        |r| matches!(&r.scope, Scope::Command { word } if same(word, w, posix)),
                    )?;
                    let pat = r.pattern();
                    if !used.contains(&pat) {
                        used.push(pat);
                    }
                }
                (!used.is_empty()).then(|| used.join(", "))
            }
            Kind::Path => {
                let Some(f) = file(input) else {
                    return mine
                        .iter()
                        .find(|r| r.scope == Scope::All)
                        .map(|r| r.pattern());
                };
                let win = windowsish(&self.cwd);
                let mut parts = rel_parts(&self.cwd, f)?;
                parts.pop();
                mine.iter()
                    .find(|r| match &r.scope {
                        Scope::All => true,
                        Scope::Dir { dir, deep } => {
                            let d: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
                            let under = parts.len() >= d.len()
                                && d.iter().zip(&parts).all(|(a, b)| same(a, b, !win));
                            under && (*deep || parts.len() == d.len())
                        }
                        Scope::Command { .. } => false,
                    })
                    .map(|r| r.pattern())
            }
            Kind::Other => mine
                .iter()
                .find(|r| r.scope == Scope::All)
                .map(|r| r.pattern()),
        }
    }

    /// A word on the always-ask list on its own (`sudo:*`-style allows are refused).
    fn listed_word(&self, b: &str, posix: bool) -> bool {
        PRIVILEGE.contains(&b)
            || self.prefixes.iter().any(|p| {
                let w: Vec<&str> = p.split_whitespace().collect();
                w.len() == 1 && word_is(b, w[0], posix)
            })
    }

    /// Why this one command always asks.
    fn danger(&self, s: &Seg, posix: bool) -> Option<String> {
        for t in &s.redirects {
            if let Some(why) = self.outside(t) {
                return Some(why);
            }
        }
        let words = &s.words;
        let mut i = 0;
        // Look past assignments and wrappers to the command that runs.
        loop {
            if i >= words.len() {
                return None;
            }
            let b = bin(&words[i], posix);
            if PRIVILEGE.contains(&b.as_str()) {
                return Some(format!("{} (runs as another user)", words[i]));
            }
            if is_assignment(&words[i], posix) {
                i += 1;
                if !posix && words.get(i).map(String::as_str) == Some("=") {
                    i += 1;
                }
                continue;
            }
            if WRAPPERS.contains(&b.as_str()) {
                i += 1;
                while i < words.len()
                    && (words[i].starts_with('-')
                        || (b == "timeout" && words[i].starts_with(|c: char| c.is_ascii_digit()))
                        || is_assignment(&words[i], posix))
                {
                    i += 1;
                }
                continue;
            }
            break;
        }
        let rest = &words[i..];
        let b = bin(&rest[0], posix);
        if s.after == Sep::Pipe && SHELLS.contains(&b.as_str()) {
            return Some(format!("piping into {}", rest[0]));
        }
        if b == "find" {
            if let Some(f) = rest.iter().find(|w| {
                matches!(
                    w.as_str(),
                    "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete"
                )
            }) {
                return Some(format!("find {f}"));
            }
        }
        if b == "tee" || b == "tee-object" {
            for t in rest[1..].iter().filter(|w| !w.starts_with('-')) {
                if let Some(why) = self.outside(t) {
                    return Some(why);
                }
            }
        }
        let alias = (!posix)
            .then(|| PS_ALIASES.iter().find(|(a, _)| *a == b).map(|(_, c)| *c))
            .flatten();
        for p in &self.prefixes {
            let want: Vec<&str> = p.split_whitespace().collect();
            let Some(first) = want.first() else { continue };
            let head = |b: &str| {
                if first.eq_ignore_ascii_case("mkfs") {
                    b == "mkfs" || b.starts_with("mkfs.")
                } else {
                    word_is(b, first, posix)
                }
            };
            let first_ok = head(&b) || alias.is_some_and(head);
            if first_ok
                && want[1..]
                    .iter()
                    .enumerate()
                    .all(|(k, w)| rest.get(k + 1).is_some_and(|r| same(r, w, posix)))
            {
                return Some(p.trim().to_string());
            }
        }
        None
    }

    fn outside(&self, target: &str) -> Option<String> {
        let t = target.trim();
        if t.is_empty() || SINKS.iter().any(|s| t.eq_ignore_ascii_case(s)) {
            return None;
        }
        rel_parts(&self.cwd, t)
            .is_none()
            .then(|| format!("writes to {t}, outside the project folder"))
    }
}

fn command(input: &Value) -> Option<&str> {
    input.get("command").and_then(Value::as_str)
}

fn file(input: &Value) -> Option<&str> {
    ["file_path", "notebook_path"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
}

/// The command's name: its last path part, lower-cased and without `.exe` in
/// PowerShell.
fn bin(word: &str, posix: bool) -> String {
    let b = if posix {
        word.rsplit('/').next().unwrap_or(word).to_string()
    } else {
        let b = word
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(word)
            .to_ascii_lowercase();
        b.strip_suffix(".exe").map(str::to_string).unwrap_or(b)
    };
    b
}

fn word_is(b: &str, want: &str, posix: bool) -> bool {
    if posix {
        b == want
    } else {
        b.eq_ignore_ascii_case(want)
    }
}

fn same(a: &str, b: &str, posix: bool) -> bool {
    if posix {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

fn is_assignment(w: &str, posix: bool) -> bool {
    if posix {
        let mut c = w.chars();
        matches!(c.next(), Some(ch) if ch.is_ascii_alphabetic() || ch == '_')
            && w.split_once('=')
                .is_some_and(|(k, _)| k.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_'))
    } else {
        w.starts_with('$')
    }
}

fn leading_assignment(words: &[String], posix: bool) -> bool {
    words.first().is_some_and(|w| is_assignment(w, posix))
}

fn windowsish(cwd: &str) -> bool {
    cwd.contains('\\') || cwd.as_bytes().get(1) == Some(&b':')
}

fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || p.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// `p`'s parts relative to `cwd` (`..` and `.` resolved), or None when it is
/// outside it or can't be told (`~`, `$VAR`, `%VAR%`).
fn rel_parts(cwd: &str, p: &str) -> Option<Vec<String>> {
    if cwd.trim().is_empty() || p.starts_with('~') || p.contains('$') || p.contains('%') {
        return None;
    }
    let win = windowsish(cwd);
    let norm = |s: &str| -> Option<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for part in s.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => {
                    out.pop()?;
                }
                x => out.push(x.to_string()),
            }
        }
        Some(out)
    };
    let base = norm(cwd)?;
    let full = if is_absolute(p) {
        norm(p)?
    } else {
        norm(&format!("{cwd}/{p}"))?
    };
    let inside = full.len() > base.len() && base.iter().zip(&full).all(|(a, b)| same(a, b, !win));
    inside.then(|| full[base.len()..].to_vec())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sep {
    Start,
    Seq,
    And,
    Or,
    Pipe,
}

#[derive(Debug)]
struct Seg {
    /// What came before it.
    after: Sep,
    words: Vec<String>,
    /// Targets of `>` / `>>`.
    redirects: Vec<String>,
}

#[derive(Debug)]
struct Parsed {
    segs: Vec<Seg>,
    /// Something runs inside the line: `$(…)`, backticks, `<(…)`, `{…}`, a
    /// PowerShell `&` / `@(…)`.
    nested: bool,
}

/// Split a shell line into its commands. None: unbalanced quotes.
fn parse(line: &str, posix: bool) -> Option<Parsed> {
    let c: Vec<char> = line.chars().collect();
    let mut segs = Vec::new();
    let mut seg = Seg {
        after: Sep::Start,
        words: Vec::new(),
        redirects: Vec::new(),
    };
    let mut word = String::new();
    let mut in_word = false;
    let mut redirect = false; // the next word is a redirect target
    let mut skip = false; // the next word is an input redirect (`< file`)
    let mut nested = false;
    let esc = if posix { '\\' } else { '`' };

    fn end_word(
        word: &mut String,
        in_word: &mut bool,
        seg: &mut Seg,
        redirect: &mut bool,
        skip: &mut bool,
    ) {
        if *in_word {
            let w = std::mem::take(word);
            if *redirect {
                seg.redirects.push(w);
            } else if !*skip {
                seg.words.push(w);
            }
            *redirect = false;
            *skip = false;
        }
        *in_word = false;
    }
    let end_seg = |seg: &mut Seg, segs: &mut Vec<Seg>, next: Sep| {
        let s = std::mem::replace(
            seg,
            Seg {
                after: next,
                words: Vec::new(),
                redirects: Vec::new(),
            },
        );
        if !s.words.is_empty() || !s.redirects.is_empty() {
            segs.push(s);
        }
    };

    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let next = c.get(i + 1).copied();
        match ch {
            ' ' | '\t' => end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip),
            '\n' | '\r' => {
                end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                end_seg(&mut seg, &mut segs, Sep::Seq);
            }
            '#' if !in_word => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\'' => {
                in_word = true;
                i += 1;
                loop {
                    let ch = *c.get(i)?;
                    if ch == '\'' {
                        break;
                    }
                    word.push(ch);
                    i += 1;
                }
            }
            '"' => {
                in_word = true;
                i += 1;
                loop {
                    let ch = *c.get(i)?;
                    if ch == '"' {
                        break;
                    }
                    if ch == esc {
                        i += 1;
                        word.push(*c.get(i)?);
                    } else {
                        if (ch == '$' && c.get(i + 1) == Some(&'(')) || (posix && ch == '`') {
                            nested = true;
                        }
                        word.push(ch);
                    }
                    i += 1;
                }
            }
            x if x == esc => {
                in_word = true;
                i += 1;
                if let Some(&n) = c.get(i) {
                    if n != '\n' {
                        word.push(n);
                    }
                }
            }
            '`' => {
                nested = true;
                in_word = true;
                word.push(ch);
            }
            '$' | '@' if next == Some('(') && (ch == '$' || !posix) => {
                nested = true;
                in_word = true;
                word.push(ch);
            }
            '{' | '}' if !posix => {
                nested = true;
                in_word = true;
                word.push(ch);
            }
            '<' | '>' if posix && next == Some('(') => {
                nested = true;
                in_word = true;
                word.push(ch);
            }
            '>' => {
                // `2>`, `&>`, `*>`: the fd is part of the operator.
                if in_word
                    && (word.chars().all(|d| d.is_ascii_digit()) || word == "&" || word == "*")
                {
                    word.clear();
                    in_word = false;
                }
                end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                if next == Some('>') {
                    i += 1;
                }
                if c.get(i + 1) == Some(&'&') {
                    // `>&2`, `2>&1`: to another fd, not a file.
                    i += 2;
                    while i < c.len() && (c[i].is_ascii_digit() || c[i] == '-') {
                        i += 1;
                    }
                    continue;
                }
                if c.get(i + 1) == Some(&'|') {
                    i += 1; // `>|` (clobber)
                }
                redirect = true;
            }
            '<' => {
                end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                while c.get(i + 1) == Some(&'<') {
                    i += 1;
                }
                skip = true;
            }
            '|' => {
                end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                if next == Some('|') {
                    i += 1;
                    end_seg(&mut seg, &mut segs, Sep::Or);
                } else {
                    if next == Some('&') {
                        i += 1;
                    }
                    end_seg(&mut seg, &mut segs, Sep::Pipe);
                }
            }
            '&' => {
                if next == Some('&') {
                    end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                    i += 1;
                    end_seg(&mut seg, &mut segs, Sep::And);
                } else if posix {
                    if next == Some('>') {
                        in_word = true;
                        word.push('&'); // `&>`: taken by the '>' arm
                    } else {
                        end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                        end_seg(&mut seg, &mut segs, Sep::Seq);
                    }
                } else {
                    // PowerShell's call operator runs whatever follows.
                    nested = true;
                    in_word = true;
                    word.push(ch);
                }
            }
            '(' | ')' => {
                // A subshell / sub-expression: its commands are still checked.
                nested = true;
                end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                end_seg(&mut seg, &mut segs, Sep::Seq);
            }
            ';' => {
                end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
                end_seg(&mut seg, &mut segs, Sep::Seq);
            }
            _ => {
                in_word = true;
                word.push(ch);
            }
        }
        i += 1;
    }
    end_word(&mut word, &mut in_word, &mut seg, &mut redirect, &mut skip);
    end_seg(&mut seg, &mut segs, Sep::Seq);
    Some(Parsed { segs, nested })
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod tests;
