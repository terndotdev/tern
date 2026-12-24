//! A made-up computer and a made-up backup file, as the server describes
//! them.

use tern_protocol::backup::*;

fn sized(files: u64, bytes: u64) -> BackupSize {
    BackupSize { files, bytes }
}

fn sections() -> Vec<BackupSectionSize> {
    [
        (BackupSection::App, sized(4, 21_400)),
        (BackupSection::Server, sized(3, 48_200)),
        (BackupSection::Chats, sized(214, 412_300_000)),
    ]
    .map(|(section, size)| BackupSectionSize { section, size })
    .to_vec()
}

pub fn survey() -> BackupSurvey {
    BackupSurvey {
        sections: sections(),
        agents: [
            (BackupAgent::Claude, sized(42, 310_000)),
            (BackupAgent::Codex, sized(6, 18_000)),
            (BackupAgent::Gemini, sized(2, 3_000)),
        ]
        .map(|(agent, size)| BackupAgentSize { agent, size })
        .to_vec(),
        running_threads: 0,
    }
}

pub fn exported(path: String) -> BackupExported {
    let left = |path: &str, reason| BackupLeftOut {
        path: path.into(),
        reason,
    };
    BackupExported {
        path,
        bytes: 128_400_000,
        left_out: vec![
            left(
                "settings.json: mcpServers.linear.transport.headers.Authorization",
                BackupLeftOutReason::Credential,
            ),
            left("~/.claude/hooks/notify.sh", BackupLeftOutReason::Credential),
            left("~/.claude/skills/shared", BackupLeftOutReason::Link),
        ],
    }
}

/// A file from al's computer, opened on bo's.
pub fn preview() -> BackupPreview {
    let project = |title: &str, folder: &str, exists| BackupProject {
        title: title.into(),
        from: format!("/Users/al/{folder}"),
        to: format!("/Users/bo/{folder}"),
        exists,
    };
    BackupPreview {
        import_id: "3f1c9a52-0000-4000-8000-000000000000".into(),
        created_at: "2026-12-24T05:12:00.000Z".into(),
        tern_version: "1.20261226.0".into(),
        home_from: "/Users/al".into(),
        home_to: "/Users/bo".into(),
        sections: sections(),
        agents: vec![
            BackupAgentPreview {
                agent: BackupAgent::Claude,
                size: sized(42, 310_000),
                replaces: vec![
                    "/Users/bo/.claude/CLAUDE.md".into(),
                    "/Users/bo/.claude/agents/reviewer.md".into(),
                    "/Users/bo/.claude/settings.json".into(),
                ],
            },
            BackupAgentPreview {
                agent: BackupAgent::Codex,
                size: sized(6, 18_000),
                replaces: vec!["/Users/bo/.codex/config.toml".into()],
            },
        ],
        projects: vec![
            project("tern", "Developer/tern", true),
            project("shop-api", "Developer/shop-api", false),
        ],
        incoming: BackupContents {
            projects: 2,
            threads: 148,
        },
        here: BackupContents {
            projects: 1,
            threads: 3,
        },
        turned_off: 2,
        commands: vec![
            "/Users/bo/bin/notify done".into(),
            "npx -y @modelcontextprotocol/server-filesystem".into(),
        ],
        credentials: vec![
            "settings.json: mcpServers.linear.transport.headers.Authorization".into(),
        ],
    }
}

/// What the server said about taking [`preview`] in.
pub fn outcome(error: Option<&str>) -> BackupOutcome {
    BackupOutcome {
        import_id: preview().import_id,
        at: "2026-12-24T05:20:00.000Z".into(),
        backup:
            "/Users/bo/Library/Application Support/tern/server/backups/20261224-142000-3f1c9a52"
                .into(),
        error: error.map(str::to_owned),
    }
}
