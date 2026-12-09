//! An instance's launch arguments as upstream reads them (`packages/shared/src/cliArgs.ts` and
//! the Claude helpers in `provider/Drivers/ClaudeSkills.ts`).

/// A flag's value: `None` for a flag with no value after it (`--flag` then another flag or the
/// end).
pub type FlagValue = Option<String>;

/// `ParsedCliArgs`: flags in the order first seen, a later one replacing an earlier value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedArgs {
    pub flags: Vec<(String, FlagValue)>,
    pub positionals: Vec<String>,
}

impl ParsedArgs {
    /// The flag's value: `None` when absent, `Some(None)` when given with no value.
    pub fn get(&self, name: &str) -> Option<&FlagValue> {
        self.flags
            .iter()
            .find(|(flag, _)| flag == name)
            .map(|(_, value)| value)
    }

    fn set(&mut self, name: &str, value: FlagValue) {
        match self.flags.iter_mut().find(|(flag, _)| flag == name) {
            Some((_, slot)) => *slot = value,
            None => self.flags.push((name.to_owned(), value)),
        }
    }

    /// Takes a flag out, with its value.
    pub fn take(&mut self, name: &str) -> Option<FlagValue> {
        let index = self.flags.iter().position(|(flag, _)| flag == name)?;
        Some(self.flags.remove(index).1)
    }
}

/// `tokenizeCliArgs`: shell-like words, with single and double quotes and backslash escapes.
pub fn tokenize(args: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut quoted = false;
    let chars: Vec<char> = args.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        let next = chars.get(index + 1).copied();
        if let Some(open) = quote {
            if c == open {
                quote = None;
                quoted = true;
            } else if c == '\\' && open == '"' {
                match next {
                    Some(escaped @ ('"' | '\\' | '$' | '`')) => {
                        current.push(escaped);
                        index += 1;
                    }
                    _ => current.push(c),
                }
            } else {
                current.push(c);
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            quoted = true;
        } else if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{0C}' | '\u{0B}') {
            if !current.is_empty() || quoted {
                tokens.push(std::mem::take(&mut current));
                quoted = false;
            }
        } else if c == '\\' {
            match next {
                Some(escaped)
                    if tern_server_provider::js::is_js_whitespace(escaped)
                        || escaped == '\''
                        || escaped == '"' =>
                {
                    current.push(escaped);
                    index += 1;
                }
                _ => current.push(c),
            }
        } else {
            current.push(c);
        }
        index += 1;
    }
    if !current.is_empty() || quoted {
        tokens.push(current);
    }
    tokens
}

/// The Claude CLI takes the next token as this flag's value even when it starts with `--`
/// (`claudeLaunchArgParseOptions`).
pub const VALUE_FLAGS: [&str; 1] = ["append-system-prompt"];

/// `parseCliArgs(launchArgs, claudeLaunchArgParseOptions)`.
pub fn parse(args: &str) -> ParsedArgs {
    let tokens = tokenize(args);
    let mut parsed = ParsedArgs::default();
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if token == "--" {
            parsed
                .positionals
                .extend(tokens[index + 1..].iter().cloned());
            break;
        }
        if let Some(rest) = token.strip_prefix("--") {
            if let Some((name, value)) = rest.split_once('=') {
                parsed.set(name, Some(value.to_owned()));
                index += 1;
                continue;
            }
            match tokens.get(index + 1) {
                Some(next) if VALUE_FLAGS.contains(&rest) || !next.starts_with("--") => {
                    parsed.set(rest, Some(next.clone()));
                    index += 2;
                }
                _ => {
                    parsed.set(rest, None);
                    index += 1;
                }
            }
        } else {
            parsed.positionals.push(token.clone());
            index += 1;
        }
    }
    parsed
}

/// `claudeLaunchArgDirectories`: every `--add-dir`, which Claude takes repeatedly and with
/// several values each.
pub fn add_directories(args: &str) -> Vec<String> {
    let mut directories = Vec::new();
    let mut collecting = false;
    for token in tokenize(args) {
        if token == "--" {
            break;
        }
        if token == "--add-dir" {
            collecting = true;
        } else if let Some(directory) = token.strip_prefix("--add-dir=") {
            directories.push(directory.to_owned());
            collecting = false;
        } else if token.starts_with('-') {
            collecting = false;
        } else if collecting {
            directories.push(token);
        }
    }
    directories
}

/// `claudeLaunchArgPluginDirectories`: every `--plugin-dir`, which Claude takes repeatedly.
pub fn plugin_directories(args: &str) -> Vec<String> {
    let tokens = tokenize(args);
    let mut directories = Vec::new();
    let mut index = 0;
    while index < tokens.len() && tokens[index] != "--" {
        let token = &tokens[index];
        if !token.starts_with("--") || token.contains('=') {
            if let Some(directory) = token.strip_prefix("--plugin-dir=") {
                directories.push(directory.to_owned());
            }
            index += 1;
            continue;
        }
        let takes_next = tokens
            .get(index + 1)
            .is_some_and(|next| !next.starts_with("--") || VALUE_FLAGS.contains(&&token[2..]));
        if !takes_next {
            index += 1;
            continue;
        }
        if token == "--plugin-dir" {
            directories.push(tokens[index + 1].clone());
        }
        index += 2;
    }
    directories
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_keep_their_quotes_and_escapes_as_a_shell_reads_them() {
        assert_eq!(
            tokenize(r#"--a "x y" 'it''s' b\ c "q\"d" "" e\n"#),
            vec!["--a", "x y", "its", "b c", "q\"d", "", "e\\n"]
        );
    }

    #[test]
    fn flags_take_the_next_word_unless_it_is_a_flag_but_the_append_prompt_takes_any() {
        let parsed = parse(
            "--model opus --verbose --append-system-prompt --be-brief --settings={} -- --x y",
        );
        assert_eq!(parsed.get("model"), Some(&Some("opus".to_owned())));
        assert_eq!(parsed.get("verbose"), Some(&None));
        assert_eq!(
            parsed.get("append-system-prompt"),
            Some(&Some("--be-brief".to_owned()))
        );
        assert_eq!(parsed.get("settings"), Some(&Some("{}".to_owned())));
        assert_eq!(parsed.positionals, vec!["--x", "y"]);
        assert_eq!(
            parse("--append-system-prompt").get("append-system-prompt"),
            Some(&None)
        );
    }

    #[test]
    fn repeated_directories_are_all_kept() {
        let args = "--add-dir /a /b --verbose --add-dir=/c --plugin-dir /p1 --plugin-dir=/p2 x -- --add-dir /z";
        assert_eq!(add_directories(args), vec!["/a", "/b", "/c"]);
        assert_eq!(plugin_directories(args), vec!["/p1", "/p2"]);
        // A plugin flag with no value names nothing.
        assert!(plugin_directories("--plugin-dir --verbose").is_empty());
    }
}
