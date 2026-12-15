//! Wrapping a script command so its shell reports when it finishes.

const POSIX_APPEND: &str = "__tern_command=\"$__tern_command\"";

const POSIX_MAX_LINE_BYTES: usize = 1_023;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CompletionShell {
    Posix,
    Fish,
    Nushell,
    PowerShell,
}

pub(super) fn resolve_completion_shell(shell: &str) -> Option<CompletionShell> {
    let base = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    match base {
        "cmd" => None,
        "fish" => Some(CompletionShell::Fish),
        "nu" => Some(CompletionShell::Nushell),
        "pwsh" | "powershell" => Some(CompletionShell::PowerShell),
        _ => Some(CompletionShell::Posix),
    }
}

fn encode_posix_char(ch: char) -> String {
    let code = ch as u32;
    if ch == '\'' {
        "'\\''".to_owned()
    } else if ch == '\\' || code <= 0x1f || code == 0x7f {
        // Encode UTF-8 bytes or ASCII control codes cleanly; POSIX $'\...' or printf %b.
        if code <= 0x7f {
            format!("\\0{:03o}", code)
        } else {
            ch.to_string()
        }
    } else {
        ch.to_string()
    }
}

pub fn wrap_posix_command(command: &str, sentinel: &str) -> String {
    let normalized = command.replace("\r\n", "\n");
    let evaluate = |payload: &str| -> String {
        format!(
            "( __tern_command=$(printf '%b_' {payload}); eval \"${{__tern_command%_}}\" ); printf '\\n{sentinel}%s\\n' \"$?\""
        )
    };
    let encoded_full: String = normalized.chars().map(encode_posix_char).collect();
    let inline = evaluate(&format!("'{encoded_full}'"));
    if inline.len() + 2 <= POSIX_MAX_LINE_BYTES {
        return inline;
    }

    let max_chunk_bytes = POSIX_MAX_LINE_BYTES.saturating_sub(format!(" {POSIX_APPEND}''\r").len());
    let mut lines = Vec::new();
    let mut prefix = "__tern_command=";
    let mut chunk = String::new();
    for ch in normalized.chars() {
        let enc = encode_posix_char(ch);
        if chunk.len() + enc.len() > max_chunk_bytes {
            lines.push(format!("{prefix}'{chunk}'"));
            prefix = POSIX_APPEND;
            chunk.clear();
        }
        chunk.push_str(&enc);
    }
    lines.push(format!("{prefix}'{chunk}'"));
    lines.push(format!(
        "{}; unset __tern_command",
        evaluate("\"$__tern_command\"")
    ));
    lines.join("\r ")
}

pub(super) fn wrap_command_for_completion(
    command: &str,
    shell: CompletionShell,
    sentinel: &str,
) -> String {
    let body = command.replace("\r\n", "\r").replace('\n', "\r");
    match shell {
        CompletionShell::PowerShell => format!(
            "$global:LASTEXITCODE = $null; & {{\r{body}\r}}; if ($null -ne $LASTEXITCODE) {{ $__ternc = $LASTEXITCODE }} elseif ($?) {{ $__ternc = 0 }} else {{ $__ternc = 1 }}; Write-Host \"{sentinel}$__ternc\""
        ),
        CompletionShell::Fish => {
            format!("begin\r{body}\rend; printf '\\n{sentinel}%s\\n' $status")
        }
        CompletionShell::Nushell => {
            let mut escaped = String::with_capacity(command.len());
            for ch in command.chars() {
                let code = ch as u32;
                if ch == '"' || ch == '\\' {
                    escaped.push('\\');
                    escaped.push(ch);
                } else if code <= 0x1f {
                    escaped.push_str(&format!("\\u{{{code:x}}}"));
                } else {
                    escaped.push(ch);
                }
            }
            [
                "$env.LAST_EXIT_CODE = 0".to_owned(),
                "let __ternf = try { mktemp --tmpdir-path $env.TERN_WORKTREE_PATH --suffix .nu .tern-setup-XXXXXXXX } catch {|e| print -e $e.msg; null }".to_owned(),
                format!("if $__ternf == null {{ $env.LAST_EXIT_CODE = 1 }} else {{ try {{ [$\"rm --permanent ($__ternf | to nuon)\" \"{escaped}\"] | str join (char newline) | save --force --raw $__ternf; ^$nu.current-exe --login --commands $\"cd $env.TERN_WORKTREE_PATH; source ($__ternf | to nuon)\" }} catch {{|e| if $e != null and $e.exit_code? == null {{ print -e $e.msg }}; if $env.LAST_EXIT_CODE == 0 {{ $env.LAST_EXIT_CODE = 1 }} }} }}"),
                "let __ternc = $env.LAST_EXIT_CODE".to_owned(),
                "try { if $__ternf != null and ($__ternf | path exists) { rm --permanent $__ternf } } catch {|e| print -e $e.msg }".to_owned(),
                format!("print $\"\\n{sentinel}($__ternc)\""),
            ]
            .join("; ")
        }
        CompletionShell::Posix => wrap_posix_command(command, sentinel),
    }
}
