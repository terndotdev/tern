//! An instance's launch arguments as upstream splits them (`tokenizeCliArgs` in
//! `packages/shared/src/cliArgs.ts`), for every driver that reads `launchArgs`.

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
                    if crate::js::is_js_whitespace(escaped)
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
