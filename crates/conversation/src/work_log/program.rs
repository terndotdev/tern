//! The program a command works with, such as `cargo` for
//! `cd app && cargo test`: the first one that does more than prepare the rest.
//!
//! It reads the command as its shell does, up to that program and no further,
//! since a command can carry a whole file. It knows no more of a shell than
//! that takes, and names no program it cannot tell, since a wrong name is worse
//! than none.

use std::mem;

use super::{program_name, unwrapped};

#[cfg(test)]
mod tests;

/// How deep to follow what is inside something else, such as `$(…)`.
const DEEPEST: usize = 32;

/// Whose syntax a command is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Syntax {
    /// `sh` and those that read a command as it does.
    Posix,
    PowerShell,
    Cmd,
}

/// The program `command` works with. One that only prepares, such as `cd app`,
/// has the first it runs. `None` when it cannot be told.
pub(super) fn program(command: &str) -> Option<String> {
    let (syntax, text) = unwrapped(command);
    let mut reader = Reader {
        text,
        at: 0,
        syntax,
        word: String::new(),
        documents: Vec::new(),
        depth: 0,
        program: None,
    };
    reader.script(None);
    reader.program
}

struct Reader<'a> {
    text: &'a str,
    /// How far it has read. The end once the program is told, or cannot be.
    at: usize,
    syntax: Syntax,
    /// The word last read, without its quotes, and with `$` for what only the
    /// shell can put there.
    word: String,
    /// The here-documents opened on this line, which start on the next: the
    /// line each ends at, and whether tabs may come before that.
    documents: Vec<(String, bool)>,
    /// How many words and scripts inside a command it is in, whose programs
    /// are not the command's.
    depth: usize,
    program: Option<String>,
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn next(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// Passes `text` where it is next.
    fn take(&mut self, text: &str) -> bool {
        let is_next = self.rest().starts_with(text);
        if is_next {
            self.at += text.len();
        }
        is_next
    }

    /// Passes the text up to `end` and `end` itself, or all of it without one.
    fn skip_past(&mut self, end: &str) {
        self.at = match self.rest().find(end) {
            Some(found) => self.at + found + end.len(),
            None => self.text.len(),
        };
    }

    /// Reads a script up to `end`, or up to the end of the text.
    fn script(&mut self, end: Option<char>) {
        let posix = self.syntax == Syntax::Posix;
        let powershell = self.syntax == Syntax::PowerShell;
        let cmd = self.syntax == Syntax::Cmd;
        // Whether the next word is the first of a command.
        let mut first = true;
        while let Some(next) = self.next() {
            if self.continues_line() {
                continue;
            }
            match next {
                ' ' | '\t' | '\r' => self.at += 1,
                '\n' => {
                    self.at += 1;
                    self.pass_documents();
                    first = true;
                }
                '#' if !cmd => self.at += self.rest().find('\n').unwrap_or(self.rest().len()),
                '<' | '>' => self.redirection(),
                '&' if posix && self.rest().starts_with("&>") => self.redirection(),
                '&' | '|' => {
                    self.at += 1;
                    first = true;
                }
                ';' if !cmd => {
                    self.at += 1;
                    first = true;
                }
                '(' if posix && self.rest().starts_with("((") => {
                    self.arithmetic();
                    first = false;
                }
                '(' | '{' if next == '(' || powershell => {
                    self.at += 1;
                    // The command runs what is in a group of its own.
                    if !first || self.depth > 0 {
                        let end = if next == '(' { ')' } else { '}' };
                        self.inside(|reader| reader.script(Some(end)));
                        first = false;
                    }
                }
                ')' | '}' if next == ')' || powershell => {
                    self.at += 1;
                    if end == Some(next) {
                        return;
                    }
                    first = false;
                }
                _ => {
                    self.read_word();
                    // The number of a file, as in `2>&1`.
                    let number = self.word.bytes().all(|byte| byte.is_ascii_digit())
                        && matches!(self.next(), Some('<' | '>'));
                    if first && !number {
                        first = self.first_word();
                    }
                }
            }
        }
    }

    /// Takes the first word of a command, and says whether another first word
    /// comes after it.
    fn first_word(&mut self) -> bool {
        let posix = self.syntax == Syntax::Posix;
        let word = if posix {
            self.word.clone()
        } else {
            self.word.to_ascii_lowercase()
        };
        match word.as_str() {
            // Of the word before, as in `command -v git`.
            option if option.starts_with('-') => false,
            _ if self.assigns() => posix,
            // What runs is too far to tell.
            "case" | "coproc" | "function" | "switch" => self.end(None),
            "if" | "for" | "foreach" | "while" | "do" | "try" | "param"
                if !posix && self.depth == 0 =>
            {
                self.end(None)
            }
            "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "!" | "{" => true,
            // As fish says them.
            "begin" | "and" | "or" | "not" => true,
            "for" | "foreach" | "select" | "fi" | "done" | "end" | "}" => false,
            "[[" => {
                self.pass_text("]]", false);
                false
            }
            // They run the program after them.
            "builtin" | "command" | "exec" | "nocorrect" | "noglob" | "time" if posix => {
                self.prepares();
                true
            }
            // The rest of `NON_DESCRIPTIVE_SHELL_PROGRAMS` in upstream's
            // `packages/client-runtime/src/work-log/commandLabel.ts`, and its
            // `POWERSHELL_SETUP_PROGRAMS`.
            "." | ":" | "[" | "alias" | "autoload" | "bg" | "bind" | "bindkey" | "break"
            | "caller" | "cd" | "compgen" | "complete" | "compopt" | "continue" | "declare"
            | "dirs" | "disown" | "enable" | "eval" | "exit" | "export" | "false" | "fc" | "fg"
            | "getopts" | "history" | "jobs" | "let" | "local" | "logout" | "mapfile" | "popd"
            | "pushd" | "read" | "readarray" | "readonly" | "repeat" | "return" | "set"
            | "setopt" | "shift" | "shopt" | "source" | "suspend" | "test" | "times" | "trap"
            | "true" | "type" | "typeset" | "ulimit" | "umask" | "unalias" | "unset"
            | "unsetopt" | "wait" | "pop-location" | "push-location" | "set-location" => {
                self.prepares();
                false
            }
            _ if self.depth > 0 => false,
            _ => self.end(self.name()),
        }
    }

    /// Whether the word last read sets a variable, as `RUST_LOG=debug` does
    /// before a command and `$env:RUST_LOG = "debug"` does in PowerShell.
    fn assigns(&self) -> bool {
        let Some((name, _)) = self.word.split_once('=') else {
            let after = self.rest().trim_start_matches(' ');
            return self.syntax == Syntax::PowerShell
                && self.word.starts_with(['$', '['])
                && (after.starts_with('=') || after.starts_with("+="));
        };
        match self.syntax {
            Syntax::Posix => {
                let name = name.strip_suffix('+').unwrap_or(name);
                let name = name.split('[').next().unwrap_or(name);
                !name.is_empty()
                    && !name.starts_with(char::is_numeric)
                    && name.chars().all(|c| c == '_' || c.is_alphanumeric())
            }
            Syntax::PowerShell => name.starts_with(['$', '[']),
            Syntax::Cmd => false,
        }
    }

    /// Keeps the name of a command that only prepares, for when no other comes.
    fn prepares(&mut self) {
        if self.depth == 0 && self.program.is_none() {
            self.program = self.name();
        }
    }

    /// Reads no further: `program` is the command's.
    fn end(&mut self, program: Option<String>) -> bool {
        self.program = program;
        self.at = self.text.len();
        false
    }

    /// The name of the program the word last read runs, if it is one.
    fn name(&self) -> Option<String> {
        let name = program_name(&self.word);
        let blanks = [' ', '\t'];
        let is_function = self
            .rest()
            .trim_start_matches(blanks)
            .strip_prefix('(')
            .is_some_and(|rest| rest.trim_start_matches(blanks).starts_with(')'));
        let told = !is_function
            && !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "._-+".contains(c));
        told.then(|| name.to_owned())
    }

    /// Reads what is inside a command, which keeps the word it has so far.
    fn inside(&mut self, read: impl FnOnce(&mut Self)) {
        if self.depth == DEEPEST {
            self.end(None);
            return;
        }
        self.depth += 1;
        let word = mem::take(&mut self.word);
        read(self);
        self.word = word;
        self.depth -= 1;
    }

    /// Passes a redirection and the file it names. A here-document is left for
    /// the next line.
    fn redirection(&mut self) {
        let posix = self.syntax == Syntax::Posix;
        let document = posix && !self.rest().starts_with("<<<") && self.take("<<");
        let tabs = document && self.take("-");
        // `>`, `>>`, `>|`, `>&`, `&>`, `<`, `<>` or `<<<`.
        self.at = self.text.len() - self.rest().trim_start_matches(['<', '>', '|', '&']).len();
        while self.take(" ") || self.take("\t") || self.continues_line() {}
        self.read_word();
        if document {
            self.documents.push((self.word.replace('\\', ""), tabs));
        }
    }

    /// Passes the here-documents opened on the line before.
    fn pass_documents(&mut self) {
        for (end, tabs) in mem::take(&mut self.documents) {
            while !self.rest().is_empty() {
                let line = self.rest().split('\n').next().unwrap_or_default();
                self.at = (self.at + line.len() + 1).min(self.text.len());
                let line = line.strip_suffix('\r').unwrap_or(line);
                let line = if tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if line == end {
                    break;
                }
            }
        }
    }

    fn read_word(&mut self) {
        self.word.clear();
        let posix = self.syntax == Syntax::Posix;
        let powershell = self.syntax == Syntax::PowerShell;
        let cmd = self.syntax == Syntax::Cmd;
        let start = self.at;
        while let Some(next) = self.next() {
            match next {
                _ if self.escaped() => {}
                '\'' if !cmd => self.single_quoted(),
                '"' => self.double_quoted(),
                '$' | '`' if self.expansion(false) => {}
                // A text of several lines, `@'…'@`.
                '@' if powershell && self.rest()[1..].starts_with(['\'', '"']) => {
                    let quote = &self.rest()[1..2];
                    self.at += 2;
                    self.skip_past(&format!("\n{quote}@"));
                    self.word.push('$');
                }
                // A list, `files=(a b)`, or a pattern, `*(a|b)`.
                '(' if posix && self.at > start => {
                    self.at += 1;
                    self.inside(|reader| reader.script(Some(')')));
                    self.word.push('$');
                }
                ' ' | '\t' | '\r' | '\n' | '|' | '&' | '<' | '>' | '(' | ')' => return,
                ';' if !cmd => return,
                '{' | '}' if powershell => return,
                _ => self.push(next),
            }
        }
    }

    fn push(&mut self, next: char) {
        self.word.push(next);
        self.at += next.len_utf8();
    }

    /// Passes the end of a line that goes on with the next one.
    fn continues_line(&mut self) -> bool {
        let after = self
            .rest()
            .strip_prefix(self.escape())
            .and_then(|rest| rest.strip_prefix('\r').unwrap_or(rest).strip_prefix('\n'));
        if let Some(after) = after {
            self.at = self.text.len() - after.len();
        }
        after.is_some()
    }

    fn escape(&self) -> char {
        match self.syntax {
            Syntax::Posix => '\\',
            Syntax::PowerShell => '`',
            Syntax::Cmd => '^',
        }
    }

    /// Reads an escaped character. Its escape stays in the word, since an
    /// agent on Windows also writes `C:\tools\cargo.exe`.
    fn escaped(&mut self) -> bool {
        if self.continues_line() {
            return true;
        }
        let is_next = self.next() == Some(self.escape());
        if is_next {
            self.push(self.escape());
            if let Some(next) = self.next() {
                self.push(next);
            }
        }
        is_next
    }

    fn single_quoted(&mut self) {
        self.at += 1;
        let quoted = self.rest().split('\'').next().unwrap_or_default();
        self.word.push_str(quoted);
        self.skip_past("'");
    }

    fn double_quoted(&mut self) {
        self.at += 1;
        while let Some(next) = self.next() {
            match next {
                '"' => {
                    self.at += 1;
                    return;
                }
                _ if self.syntax != Syntax::Cmd && (self.escaped() || self.expansion(true)) => {}
                _ => self.push(next),
            }
        }
    }

    /// Passes what the shell puts something else in place of: `$(…)`, `${…}`,
    /// `$((…))` or `` `…` ``. `quoted` says whether double quotes are around
    /// it.
    fn expansion(&mut self, quoted: bool) -> bool {
        let posix = self.syntax == Syntax::Posix;
        if self.syntax == Syntax::Cmd {
            return false;
        }
        if posix && self.rest().starts_with("$((") {
            self.at += 1;
            self.arithmetic();
        } else if self.take("$(") {
            self.inside(|reader| reader.script(Some(')')));
        } else if self.take("${") {
            self.inside(|reader| reader.pass_text("}", quoted));
        } else if posix && self.take("`") {
            self.skip_past("`");
        } else {
            return false;
        }
        self.word.push('$');
        true
    }

    /// Passes `((…))`, in which `<<` moves bits and opens no here-document.
    fn arithmetic(&mut self) {
        let mut open = 0_usize;
        while let Some(next) = self.next() {
            self.at += next.len_utf8();
            match next {
                '(' => open += 1,
                ')' if open == 1 => return,
                ')' => open -= 1,
                _ => {}
            }
        }
    }

    /// Passes text up to an `end` that no quotes are around. `quoted` says
    /// whether double quotes are around it all, in which `'` is no quote.
    fn pass_text(&mut self, end: &str, quoted: bool) {
        while let Some(next) = self.next() {
            match next {
                _ if self.take(end) => return,
                '\'' if !quoted => self.single_quoted(),
                '"' => self.double_quoted(),
                _ if self.escaped() || self.expansion(quoted) => {}
                _ => self.at += next.len_utf8(),
            }
        }
    }
}
