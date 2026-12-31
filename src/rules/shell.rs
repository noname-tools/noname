//! Splits a command line into the commands it runs, as far as its text can tell. Where it cannot,
//! the line counts as not safe: no allow rule may match it then, while deny and ask rules still look
//! at every piece of it.

/// Which shell reads the command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Dialect {
    /// `sh`, also when it is bash.
    Sh,
    /// Windows' `cmd`, where quotes, `^` and `%` mean other things than in `sh`.
    Cmd,
}

/// One word of a command.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Word {
    /// As written.
    pub(super) raw: String,
    /// With quotes and escapes taken off.
    pub(super) val: String,
    /// Whether the shell puts something else in its place: a variable or the output of a command.
    pub(super) dynamic: bool,
    /// Whether it has an unquoted `*`, `?`, `[` or `{` that the shell may expand.
    pub(super) glob: bool,
}

/// A redirection to or from a file.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Redirect {
    pub(super) write: bool,
    pub(super) to: Word,
}

/// One command of a line, with its redirections.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Segment {
    pub(super) words: Vec<Word>,
    pub(super) redirects: Vec<Redirect>,
}

/// A command line taken apart.
#[derive(Debug)]
pub(super) struct Split {
    pub(super) segments: Vec<Segment>,
    /// Whether the whole line was understood, so that the segments are all it runs.
    pub(super) safe: bool,
}

/// Longer lines never count as understood.
pub(super) const LONGEST: usize = 10_000;
/// How deeply groups and substitutions are followed.
const DEEPEST: usize = 16;

/// Takes the command line `line` apart.
pub(super) fn split(line: &str, dialect: Dialect) -> Split {
    let chars: Vec<char> = line.chars().collect();
    let mut s = Scan::new(&chars, dialect, 0);
    s.safe = chars.len() <= LONGEST;
    s.list(Until::End);
    Split {
        segments: s.out,
        safe: s.safe,
    }
}

/// The pieces of `line` between everything that can end a command, quotes or not. Only deny and ask
/// rules look at these, for a line that could not be split properly.
pub(super) fn pieces(line: &str) -> Vec<Segment> {
    line.split([';', '&', '|', '\n', '\r', '(', ')', '`', '{', '}', '<', '>'])
        .filter_map(|p| {
            let words: Vec<Word> = p
                .split_whitespace()
                .map(|w| {
                    let val: String = w
                        .chars()
                        .filter(|c| !matches!(c, '\'' | '"' | '\\' | '^'))
                        .collect();
                    Word {
                        raw: w.into(),
                        val: val.trim_start_matches('$').into(),
                        ..Word::default()
                    }
                })
                .collect();
            (!words.is_empty()).then(|| Segment {
                words,
                redirects: vec![],
            })
        })
        .collect()
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// What ends the commands being read.
#[derive(Clone, Copy, PartialEq)]
enum Until {
    End,
    /// The `)` of a group.
    Close,
}

/// The command being read.
#[derive(Default)]
struct Open {
    seg: Segment,
    word: Option<Word>,
    /// Whether a group in parentheses is part of it.
    group: bool,
}

impl Open {
    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_default()
    }

    fn empty(&self) -> bool {
        self.word.is_none()
            && !self.group
            && self.seg.words.is_empty()
            && self.seg.redirects.is_empty()
    }
}

struct Scan<'a> {
    s: &'a [char],
    i: usize,
    dialect: Dialect,
    depth: usize,
    out: Vec<Segment>,
    safe: bool,
}

impl<'a> Scan<'a> {
    fn new(s: &'a [char], dialect: Dialect, depth: usize) -> Scan<'a> {
        Scan {
            s,
            i: 0,
            dialect,
            depth,
            out: vec![],
            safe: true,
        }
    }

    fn sh(&self) -> bool {
        self.dialect == Dialect::Sh
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let is = self.peek() == Some(c);
        self.i += usize::from(is);
        is
    }

    fn since(&self, from: usize) -> String {
        self.s[from..self.i].iter().collect()
    }

    fn end_word(&mut self, o: &mut Open) {
        if let Some(w) = o.word.take() {
            self.safe &= !o.group;
            o.seg.words.push(w);
        }
    }

    fn end(&mut self, o: &mut Open) {
        self.end_word(o);
        let seg = std::mem::take(&mut o.seg);
        o.group = false;
        if !seg.words.is_empty() || !seg.redirects.is_empty() {
            self.out.push(seg);
        }
    }

    /// Reads commands up to the end of the line, or up to the `)` of a group.
    fn list(&mut self, until: Until) {
        let mut o = Open::default();
        let mut owed = false;
        while let Some(c) = self.next() {
            match c {
                ' ' | '\t' => self.end_word(&mut o),
                '\\' if self.sh() && self.peek() == Some('\n') => self.i += 1,
                '\n' => {
                    owed &= o.empty();
                    self.end(&mut o);
                }
                '\r' => {
                    self.safe = false;
                    self.end_word(&mut o);
                }
                ';' => {
                    self.safe &= !(owed && o.empty());
                    owed = false;
                    self.end(&mut o);
                }
                '&' if self.peek() == Some('>') && self.sh() => {
                    self.safe = false;
                    self.end_word(&mut o);
                }
                '&' | '|' => {
                    let double = self.eat(c);
                    if c == '|' && !double {
                        self.eat('&');
                    }
                    self.safe &= !o.empty();
                    self.end(&mut o);
                    owed = double || c == '|';
                }
                '#' if self.sh() && o.word.is_none() => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                '(' => {
                    let plain = o.empty() && self.sh();
                    self.safe &= plain;
                    if !plain {
                        self.end(&mut o);
                    }
                    if self.sh() {
                        self.group();
                        o.group = true;
                    }
                }
                ')' if until == Until::Close => {
                    self.safe &= !(owed && o.empty());
                    self.end(&mut o);
                    return;
                }
                ')' => {
                    self.safe = false;
                    self.end(&mut o);
                }
                '<' | '>' => self.redirect(c, &mut o),
                c => self.part(c, o.word()),
            }
        }
        self.safe &= until == Until::End && !(owed && o.empty());
        self.end(&mut o);
    }

    fn group(&mut self) {
        if self.depth >= DEEPEST {
            self.safe = false;
            return;
        }
        self.depth += 1;
        self.list(Until::Close);
        self.depth -= 1;
    }

    /// Adds to `w` what starts with the character `c`.
    fn part(&mut self, c: char, w: &mut Word) {
        let from = self.i - 1;
        match c {
            '\'' if self.sh() => {
                loop {
                    match self.next() {
                        Some('\'') => break,
                        Some(c) => w.val.push(c),
                        None => {
                            self.safe = false;
                            break;
                        }
                    }
                }
                w.raw.push_str(&self.since(from));
                return;
            }
            '"' => {
                self.quoted(w);
                w.raw.push_str(&self.since(from));
                return;
            }
            '`' if self.sh() => {
                self.backticks(w);
                w.val.push_str(&self.since(from));
                w.raw.push_str(&self.since(from));
                return;
            }
            '$' if self.sh() => {
                self.safe &= !matches!(self.peek(), Some('\'' | '"'));
                self.dollar(w);
                w.val.push_str(&self.since(from));
                w.raw.push_str(&self.since(from));
                return;
            }
            '\\' if self.sh() => {
                match self.next() {
                    Some('\n') => return,
                    Some(c) => w.val.push(c),
                    None => self.safe = false,
                }
                w.raw.push_str(&self.since(from));
                return;
            }
            '*' | '?' | '[' | '{' => w.glob = true,
            '\'' | '$' | '`' | '%' | '^' | '!' if !self.sh() => self.safe = false,
            c if c.is_control() => self.safe = false,
            _ => {}
        }
        w.val.push(c);
        w.raw.push(c);
    }

    /// The rest of a `"…"`, into the value of `w`.
    fn quoted(&mut self, w: &mut Word) {
        loop {
            let from = self.i;
            match self.next() {
                Some('"') => return,
                Some('\\') if self.sh() => match self.next() {
                    Some('\n') => {}
                    Some(c @ ('"' | '\\' | '$' | '`')) => w.val.push(c),
                    Some(c) => w.val.extend(['\\', c]),
                    None => break,
                },
                Some('$') if self.sh() => {
                    self.dollar(w);
                    w.val.push_str(&self.since(from));
                }
                Some('`') if self.sh() => {
                    self.backticks(w);
                    w.val.push_str(&self.since(from));
                }
                Some(c) => {
                    if !self.sh()
                        && (matches!(c, '%' | '!') || (c == '\\' && self.peek() == Some('"')))
                    {
                        self.safe = false;
                    }
                    w.val.push(c);
                }
                None => break,
            }
        }
        self.safe = false;
    }

    /// What follows a `$`.
    fn dollar(&mut self, w: &mut Word) {
        match self.peek() {
            Some('(') => {
                self.i += 1;
                w.dynamic = true;
                self.safe &= self.peek() != Some('(');
                self.group();
            }
            Some('{') => {
                let name = self.s[self.i + 1..]
                    .iter()
                    .take_while(|c| name_char(**c))
                    .count();
                if name > 0 && self.s.get(self.i + 1 + name) == Some(&'}') {
                    self.i += name + 2;
                    w.dynamic = true;
                } else {
                    self.safe = false;
                }
            }
            Some('[') => self.safe = false,
            Some(c) if name_char(c) => {
                while self.peek().is_some_and(name_char) {
                    self.i += 1;
                }
                w.dynamic = true;
            }
            Some('?' | '!' | '$' | '#' | '@' | '*' | '-') => {
                self.i += 1;
                w.dynamic = true;
            }
            _ => {}
        }
    }

    /// The command between backticks, the first of which was read.
    fn backticks(&mut self, w: &mut Word) {
        w.dynamic = true;
        let mut inner = vec![];
        loop {
            match self.next() {
                Some('`') => break,
                Some('\\') => match self.next() {
                    Some(c @ ('`' | '\\' | '$')) => inner.push(c),
                    Some(c) => inner.extend(['\\', c]),
                    None => {}
                },
                Some(c) => inner.push(c),
                None => {
                    self.safe = false;
                    break;
                }
            }
        }
        if self.depth >= DEEPEST {
            self.safe = false;
            return;
        }
        let mut s = Scan::new(&inner, self.dialect, self.depth + 1);
        s.list(Until::End);
        self.safe &= s.safe;
        self.out.append(&mut s.out);
    }

    /// A redirection that starts with `c`.
    fn redirect(&mut self, c: char, o: &mut Open) {
        let fd = o
            .word
            .as_ref()
            .is_some_and(|w| w.raw.chars().all(|c| c.is_ascii_digit()));
        if fd {
            o.word = None;
        } else {
            self.safe &= !o.word.as_ref().is_some_and(|w| w.raw.starts_with('{'));
            self.end_word(o);
        }
        if self.peek() == Some('(') {
            self.safe = false;
            self.i += 1;
            self.group();
            return;
        }
        let (mut read, mut write) = (c == '<', c == '>');
        if c == '<' {
            if self.eat('<') {
                self.safe = false;
                self.eat('<');
                self.eat('-');
                self.target();
                return;
            }
            write = self.eat('>');
        } else if !self.eat('>') {
            self.eat('|');
        }
        if self.eat('&') {
            let from = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '-') {
                self.i += 1;
            }
            let ends = self.peek().is_none_or(|c| " \t\n\r;&|()<>".contains(c));
            if self.i > from && ends {
                return;
            }
            self.i = from;
            self.safe &= !read;
        }
        let Some(to) = self.target() else {
            self.safe = false;
            return;
        };
        if read && write {
            o.seg.redirects.push(Redirect {
                write: false,
                to: to.clone(),
            });
            read = false;
        }
        o.seg.redirects.push(Redirect { write: !read, to });
    }

    /// The word a redirection goes to.
    fn target(&mut self) -> Option<Word> {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.i += 1;
        }
        let mut w: Option<Word> = None;
        while let Some(c) = self.peek() {
            if " \t\n\r;&|()<>".contains(c) {
                break;
            }
            self.i += 1;
            self.part(c, w.get_or_insert_default());
        }
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<Vec<String>> {
        split(line, Dialect::Sh)
            .segments
            .iter()
            .map(|s| s.words.iter().map(|w| w.val.clone()).collect())
            .collect()
    }

    fn safe(line: &str) -> bool {
        split(line, Dialect::Sh).safe
    }

    #[test]
    fn every_separator_starts_a_new_command() {
        for line in [
            "a x && b",
            "a x || b",
            "a x ; b",
            "a x | b",
            "a x |& b",
            "a x & b",
            "a x\nb",
            "a x&&b",
            "(a x); b",
            "a x && \n b",
            "a x |\n b",
        ] {
            assert_eq!(words(line), [vec!["a", "x"], vec!["b"]], "{line:?}");
            assert!(safe(line), "{line:?}");
        }
    }

    #[test]
    fn commands_inside_others_are_found() {
        for line in [
            "echo $(rm x)",
            "echo `rm x`",
            "echo \"$(rm x)\"",
            "echo \"`rm x`\"",
            "(rm x)",
            "((rm x))",
            "echo $(echo $(rm x))",
            "echo `echo \\`rm x\\``",
            "true && (cd a; rm x)",
        ] {
            assert!(
                words(line).contains(&vec!["rm".into(), "x".into()]),
                "{line}"
            );
        }
    }

    #[test]
    fn quoting_and_comments_hide_nothing_and_add_nothing() {
        for line in [
            "echo 'a && rm x'",
            "echo \"a ; rm x\"",
            "echo a\\;rm\\ x",
            "echo hi # && rm x",
            "echo '$(rm x)'",
            "echo \"\\$(rm x)\"",
        ] {
            assert_eq!(words(line).len(), 1, "{line}");
            assert_eq!(words(line)[0][0], "echo", "{line}");
            assert!(safe(line), "{line}");
        }
        assert_eq!(words("echo a#b"), [vec!["echo", "a#b"]]);
        assert_eq!(words("echo hi # x\nrm y").len(), 2);
        assert_eq!(words("'r'\"m\" \\-rf"), [vec!["rm", "-rf"]]);
        assert_eq!(words("ls \\\n-la"), [vec!["ls", "-la"]]);
        let joined = words("a && \\\n sudo b \\\n # c && d");
        assert_eq!(joined, [vec!["a"], vec!["sudo", "b"]]);
    }

    #[test]
    fn what_cannot_be_split_is_not_safe() {
        for line in [
            "a &&",
            "a ||",
            "a |",
            "&& a",
            "| a",
            "a && && b",
            "a && ; b",
            "echo 'open",
            "echo \"open",
            "echo `open",
            "echo $(open",
            "echo (x)",
            "a)",
            "(a) b",
            "f() { rm x; }",
            "x=(1 2)",
            "cat <<EOF\nx\nEOF",
            "cat <<< x",
            "diff <(a) <(b)",
            "a &> f",
            "echo $'a\\'b' && rm x",
            "echo $\"x\"",
            "echo $((1+1))",
            "echo ${x:-$(rm y)}",
            "echo $[1]",
            "a >",
            "a\rb",
            "a \u{1b}[2J",
            "a \\",
        ] {
            assert!(!safe(line), "{line:?}");
        }
        assert!(!safe(&format!("echo {}", "a".repeat(LONGEST))));
        assert!(!safe(&format!(
            "{}rm x{}",
            "(".repeat(5000),
            ")".repeat(5000)
        )));
        assert!(!safe(&"$(".repeat(5000)));
        assert!(safe("echo ${HOME} $1 $? $"));
    }

    #[test]
    fn redirections_are_not_words() {
        let one = |line| {
            let s = split(line, Dialect::Sh);
            assert!(s.safe, "{line}");
            assert_eq!(s.segments.len(), 1, "{line}");
            let seg = s.segments[0].clone();
            let w: Vec<String> = seg.words.iter().map(|w| w.val.clone()).collect();
            let r: Vec<(bool, String)> = seg
                .redirects
                .iter()
                .map(|r| (r.write, r.to.val.clone()))
                .collect();
            (w.join(" "), r)
        };
        let w = |f: &str| (true, f.to_string());
        let r = |f: &str| (false, f.to_string());
        assert_eq!(one("a >f"), ("a".into(), vec![w("f")]));
        assert_eq!(one("a >> 'f g'"), ("a".into(), vec![w("f g")]));
        assert_eq!(one("a 2>f b"), ("a b".into(), vec![w("f")]));
        assert_eq!(one("a >| f"), ("a".into(), vec![w("f")]));
        assert_eq!(one("a >& f"), ("a".into(), vec![w("f")]));
        assert_eq!(one("a < f"), ("a".into(), vec![r("f")]));
        assert_eq!(one("a <> f"), ("a".into(), vec![r("f"), w("f")]));
        assert_eq!(one("a 2>&1"), ("a".into(), vec![]));
        assert_eq!(one("a >&2 <&-"), ("a".into(), vec![]));
        assert_eq!(one("> f a"), ("a".into(), vec![w("f")]));
        assert_eq!(one("a b2>f"), ("a b2".into(), vec![w("f")]));
        assert_eq!(one("a '>' f"), ("a > f".into(), vec![]));
    }

    #[test]
    fn cmd_reads_quotes_and_backslashes_its_own_way() {
        let cmd = |line| split(line, Dialect::Cmd);
        assert_eq!(cmd("echo 'a & del x'").segments.len(), 2);
        for line in [
            "echo 'a'",
            "echo a^&b",
            "echo %PATH%",
            "echo !x!",
            "echo \"a\\\" & del x\"",
            "echo $(x)",
            "(del x)",
            "echo \"%x%\"",
        ] {
            assert!(!cmd(line).safe, "{line}");
        }
        for line in ["dir C:\\a\\b", "echo \"a & b\"", "a && b | c > d"] {
            assert!(cmd(line).safe, "{line}");
        }
        assert_eq!(cmd("echo # & del x").segments.len(), 2);
    }

    #[test]
    fn the_pieces_of_an_unreadable_line_hold_every_command() {
        let v: Vec<String> = pieces("echo ${x:-`r\\m -rf a`} 'open; \"rm\" b")
            .iter()
            .map(|s| {
                let v: Vec<&str> = s.words.iter().map(|w| w.val.as_str()).collect();
                v.join(" ")
            })
            .collect();
        assert!(v.contains(&"rm -rf a".to_string()), "{v:?}");
        assert!(v.contains(&"rm b".to_string()), "{v:?}");
    }
}
