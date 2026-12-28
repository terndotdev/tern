use super::*;

#[track_caller]
fn names(command: &str, expected: &str) {
    let read = program(command);
    assert_eq!(read.as_deref().unwrap_or("nothing"), expected, "{command}");
}

#[test]
fn a_command_names_the_first_program_that_does_more_than_prepare() {
    names("cd app && git status && sleep 30", "git");
    names("cd app; python3 build.py", "python3");
    names("cd app\ngit status", "git");
    names("cd app\r\ngit status\r\n", "git");
    names("cd app && cargo test | tail -20", "cargo");
    names("cd app >/dev/null 2>&1 & make", "make");
    names("cd app || exit 1; make", "make");
    names("cd app && \\\n  cargo test \\\n  --workspace", "cargo");
    names("export A=1; unset B; set -e; node app.js", "node");
    names("[ -f a ] && test -d b && source c && npm test", "npm");
    names("[[ -f a && $b == \"c; d\" ]] && make", "make");
    names("(( a < b )) && make", "make");
    names("(cd app && make) && ls", "make");
    names("cd app && time make", "make");
    names("cd app && exec node app.js", "node");
    names("command -v git && npm test", "npm");
}

#[test]
fn a_command_that_only_prepares_keeps_its_own_name() {
    names("cd app", "cd");
    names("cd app && export A=1", "cd");
    names("zsh -lc 'cd app'", "cd");
    names("command -v git", "command");
    names("time -p", "time");
}

#[test]
fn quotes_and_substitutions_hold_no_commands() {
    names("cd \"/a b/c && rm x\" && make", "make");
    names("cd '/a; b' ; make", "make");
    names("cd /a\\ b\\;\\ c && make", "make");
    names("cd \"$(git rev-parse --show-toplevel)\" && make", "make");
    names("cd $(find . -type d | head -1) && git status", "git");
    names("cd ${ROOT:-path;with;semicolons} && bun test", "bun");
    names("cd \"${A:-it's; here}\" && make", "make");
    names("cd `git log; ls` && make", "make");
    names("export A=$((1 << 2)) && ls\nwc", "ls");
    names("export A=$(echo $(echo \")\"; ls); ls) && wc", "wc");
    names("IFS=$'\\n'; wc a", "wc");
    names("source <(rg needle; ls) && wc", "wc");
}

#[test]
fn what_a_command_starts_with_can_be_no_program() {
    names("S=\"/a (b)/c\"; grep x \"$S\"", "grep");
    names("A=\"b; c\" RUST_LOG=debug cargo test", "cargo");
    names("PATH+=:/tools npm test", "npm");
    names("work=$(mktemp -d) || exit 1; make", "make");
    names("files=(a.rs; b.rs)\nwc \"${files[@]}\"", "wc");
    names("# list; them\nls", "ls");
    names("cd a # and; go\npwd", "pwd");
    names(">/tmp/log npm test", "npm");
    names("2>& 1 node app.js", "node");
    names("cd a &>out && make", "make");
}

#[test]
fn here_documents_hold_no_commands() {
    names("cd app && cat > a.sh <<'EOF'\nls\nEOF", "cat");
    names("cd app <<EOF && make\nls; it's \"(open\nEOF\nwc", "make");
    names("read -r a <<-EOF\n\tls; ps\n\tEOF\npwd", "pwd");
    names("cd . <<A <<\\B\nls\nA\nps\nB\npwd", "pwd");
    names("cd . <<\"\"\nls\n\npwd", "pwd");
    names("cd . <<EOF\r\nls\r\nEOF\r\npwd", "pwd");
    names("cd . <<< 'ls; ps' && pwd", "pwd");
    names("cd . <<EOF\nls; ps\nnever closed", "cd");
    names(
        "A=\"$(cat <<'EOF'\ndon't stop :)\n\nIt's (now) done; ls\nEOF\n)\" && git push",
        "git",
    );
}

#[test]
fn the_words_of_the_shell_are_passed_over() {
    names("for f in a b; do grep x $f; done | sort", "grep");
    names("for ((i = 0; i < 3; i++)); do ls; done", "ls");
    names("while read -r line\ndo echo $line\ndone < a", "echo");
    names("if ! grep -q x a; then make; fi", "grep");
    names("if [ -f a ]; then cd b; else make; fi", "make");
    names("{ cd a; make; } 2>&1 | wc", "make");
    names("fish -c 'if test -f (pwd)/a; cd b; end; and ls'", "ls");
}

#[test]
fn a_program_that_cannot_be_told_has_no_name() {
    for command in [
        "",
        "  ",
        "'",
        "A=1",
        "# ls",
        "[ -f a ]",
        "$PY a.py",
        // Not the program that comes after it, nor the `cd` before.
        "cd app && $PY a.py && ls",
        "$(which python) a.py; ls",
        "case $1 in a) make;; b) ls;; esac",
        "A=$(case $1 in a) ls;; b) wc;; esac); make",
        "run() { make; }; run",
        "run () { make; }; run",
        "function run { make; }; run",
    ] {
        names(command, "nothing");
    }
    for deep in ["$(", "${", "\"${"] {
        names(&format!("cd {} && ls", deep.repeat(100_000)), "nothing");
    }
}

#[test]
fn each_shell_splits_a_command_its_own_way() {
    names("zsh -lc 'cd app && npm run build'", "npm");
    names("/bin/bash -lc \"cd app; git log | cat\"", "git");
    names(
        r#"cmd.exe /c "cd /d C:\it's\ && cargo.exe test 2>nul""#,
        "cargo",
    );
    names(r#"cmd /c "if exist a (del a) & dir""#, "nothing");
    let powershell = |script: &str| format!("pwsh.exe -NoProfile -Command '{script}'");
    for (script, expected) in [
        (r"cd C:\app\; cargo.exe test | Out-Null", "cargo"),
        ("Set-Location app; git log", "git"),
        (
            "[Console]::OutputEncoding=[Text.Encoding]::UTF8; $a = \"b; c\"; git log",
            "git",
        ),
        ("$a = @{ b = 1; c = 2 }; $d += \"`\"; e\"; ls", "ls"),
        ("$a = @\"\nls; \"ps\n\"@; Set-Content b $a", "Set-Content"),
        (
            "cd a `\n -b; & \"C:\\Program Files\\Git\\git.exe\" log",
            "git",
        ),
        ("& { Get-Process }", "Get-Process"),
        ("if (Test-Path a) { ls }", "nothing"),
        ("& $a; ls", "nothing"),
    ] {
        names(&powershell(script), expected);
    }
}

#[test]
fn a_path_names_its_program() {
    names("cd app && ~/bin/tool", "tool");
    names("\"$HOME/my bin/tool\" run", "tool");
    names(
        "\"$(git rev-parse --show-toplevel)/scripts/verify\" -q",
        "verify",
    );
    names(r"cd C:\app && C:\tools\cargo.EXE test", "cargo");
    names(r#""C:\Program Files\Git\bin\git.exe" log"#, "git");
}
