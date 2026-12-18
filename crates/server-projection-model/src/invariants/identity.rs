//! The repository identity's invariants: the remotes read from git's output, the one picked,
//! the host an ssh alias names, the refine, the encoding, and the root and environment git
//! runs with.

use std::collections::HashSet;
use std::ffi::OsString;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Map, Value, json};
use tern_server_wire::schema::js_trim;

use super::{CASES, Draw};
use crate::identity::env::{REPOSITORY_SELECTORS, git_env};
use crate::identity::remote::{
    is_public_host, is_ssh_remote_url, parse_git_remote_host, without_remote_url_credentials,
};
use crate::identity::{
    Identity, Input, RefineFn, RepositoryIdentity, RepositoryOrigin, Resolved, Unsure, bare_root,
    build_repository_identity, get, is_local_remote_url, node_join, parse_configured_remote_urls,
    parse_remote_fetch_urls, pick_marked_remote, pick_primary_remote, refine, refined, settle,
    ssh_alias, top_level_root,
};

/// Remote names, with the preferred ones, one that sorts first, and one ICU orders apart.
const NAMES: &[&str] = &[
    "origin", "upstream", "parent", "mirror", "Backup", "_old", "a-b", "x\u{1}",
];

/// Remote URLs on public forges, ssh aliases, unknown hosts, local paths and logins.
const URLS: &[&str] = &[
    "https://github.com/o/r.git",
    "https://me:secret@github.com/o/r.git?x=1",
    "git@github.com:o/r.git",
    "git@github.com-me:o/r.git",
    "ssh://git@work/o/r",
    "git@work:o/r.git",
    "git@codeberg.org:o/r.git",
    "https://codeberg.org/o/r.git",
    "https://git.example.com/o/r",
    "git@origin.cursor.com:acme/app.git",
    "https://gitlab.com/g/s/p.git",
    "git://h.example/o/r",
    "gh:o/r",
    "git@-oProxyCommand:o/r",
    " git@work:o/r ",
    ".",
    "../other",
    "file:///srv/x",
    "c:/x",
    "dir/a:b",
    "url with spaces",
    "",
];

fn remotes(draw: &mut Draw) -> Vec<(String, String)> {
    let mut remotes: Vec<(String, String)> = Vec::new();
    for _ in 0..draw.below(5) {
        let name = *draw.pick(NAMES);
        if get(&remotes, name).is_none() {
            remotes.push((name.to_owned(), (*draw.pick(URLS)).to_owned()));
        }
    }
    remotes
}

/// `gh repo set-default` marks, some on no remote, some ambiguous.
fn marks(draw: &mut Draw) -> String {
    let mut resolved = String::new();
    for _ in 0..draw.below(3) {
        let name = draw.pick(&["origin", "upstream", "parent", "gone"]);
        let value = draw.pick(&["base", "o/r", "owner/R", ""]);
        resolved.push_str(&format!("remote.{name}.gh-resolved {value}\n"));
    }
    resolved
}

#[test]
fn invariant_fetch_remotes_are_named_once_remote_and_without_logins() {
    let mut draw = Draw::new(0x1d01);
    for _ in 0..CASES {
        let mut stdout = String::new();
        let mut config = String::new();
        for _ in 0..draw.below(6) {
            let name = draw.pick(NAMES);
            let url = draw.pick(URLS);
            let direction = draw.pick(&["fetch", "push"]);
            let filter = draw.pick(&["", " [blob:none]"]);
            let end = draw.pick(&["\n", "\r\n"]);
            stdout.push_str(&format!("{name}\t{url} ({direction}){filter}{end}"));
            if draw.below(3) == 0 {
                config.push_str(&format!("remote.{name}.url {}\n", draw.pick(URLS)));
            }
        }
        let remotes = parse_remote_fetch_urls(&stdout, &parse_configured_remote_urls(&config));
        let mut seen = HashSet::new();
        for (name, url) in &remotes {
            assert!(seen.insert(name), "{name} twice from {stdout:?}");
            assert!(!name.is_empty() && !url.is_empty(), "{stdout:?}");
            assert!(!is_local_remote_url(url), "{url} from {stdout:?}");
            assert_eq!(without_remote_url_credentials(url), *url, "{stdout:?}");
            let fetched = stdout
                .lines()
                .any(|line| line.starts_with(&format!("{name}\t")) && line.contains("(fetch)"));
            assert!(fetched, "{name} is fetched by no line of {stdout:?}");
        }
    }
}

#[test]
fn invariant_a_configured_remote_keeps_its_first_url() {
    let mut draw = Draw::new(0x1d02);
    for _ in 0..CASES {
        let mut config = String::new();
        let mut first: Vec<(String, String)> = Vec::new();
        for _ in 0..draw.below(6) {
            let name = draw.pick(&NAMES[..7]);
            let url = draw.pick(URLS);
            if draw.below(4) == 0 {
                config.push_str(&format!("remote.{name}.gh-resolved base\n"));
                continue;
            }
            config.push_str(&format!("remote.{name}.url {url}\n"));
            if !url.is_empty() && get(&first, name).is_none() {
                first.push(((*name).to_owned(), (*url).to_owned()));
            }
        }
        assert_eq!(parse_configured_remote_urls(&config), first, "{config:?}");
    }
}

#[test]
fn invariant_the_primary_remote_is_marked_else_upstream_else_origin_else_the_first_name() {
    let mut draw = Draw::new(0x1d03);
    for _ in 0..CASES {
        let remotes = remotes(&mut draw);
        let resolved = marks(&mut draw);
        let named = |name: &str| get(&remotes, name).filter(|url| !url.is_empty());
        let picked = pick_primary_remote(&remotes, &resolved, str::cmp);
        if let Ok(Some((name, url))) = &picked {
            assert!(
                remotes.contains(&(name.clone(), url.clone())),
                "{remotes:?} {resolved:?}"
            );
            assert!(!name.is_empty() && !url.is_empty());
        }
        if let Some(marked) = pick_marked_remote(&remotes, &resolved) {
            let valid = resolved
                .lines()
                .filter_map(|line| line.strip_prefix("remote.")?.split_once(".gh-resolved "))
                .filter(|(name, value)| named(name).is_some() && !value.is_empty())
                .count();
            assert_eq!(valid, 1, "{remotes:?} {resolved:?}");
            assert_eq!(picked, Ok(Some(marked)));
            continue;
        }
        let expected = if named("upstream").is_some() {
            Ok(Some("upstream"))
        } else if named("origin").is_some() {
            Ok(Some("origin"))
        } else if remotes.len() > 1 && remotes.iter().any(|(name, _)| name.contains('\u{1}')) {
            Err(Unsure)
        } else {
            Ok(remotes
                .iter()
                .min_by(|left, right| left.0.cmp(&right.0))
                .filter(|(_, url)| !url.is_empty())
                .map(|(name, _)| name.as_str()))
        };
        let picked = picked.map(|found| found.map(|(name, _)| name));
        assert_eq!(
            picked.as_ref().map(Option::as_deref),
            expected.as_ref().map(|name| *name),
            "{remotes:?} {resolved:?}"
        );
    }
}

#[test]
fn invariant_an_ssh_alias_changes_only_its_host_and_dotted_ones_only_to_a_public_forge() {
    let mut draw = Draw::new(0x1d04);
    for _ in 0..CASES {
        let url = *draw.pick(URLS);
        let Some(alias) = ssh_alias(url) else {
            continue;
        };
        assert!(is_ssh_remote_url(url), "{url}");
        let target = alias.target();
        assert!(!target.starts_with('-'), "{url}");
        let host = target.rsplit('@').next().unwrap_or_default();
        assert!(!host.starts_with('-') && !is_public_host(host), "{url}");
        let trimmed = js_trim(url);
        let at = trimmed.find(&target).expect("the target is in the URL");
        let (scheme, rest) = (&trimmed[..at], &trimmed[at + target.len()..]);
        let user = &target[..target.len() - host.len()];

        let printed = *draw.pick(&[
            "GitHub.com",
            "github.com",
            "git.corp.example",
            "10.0.0.1",
            "work",
            "WORK",
            "-bad",
            "gitlab.com",
            " codeberg.org ",
            "",
        ]);
        let stdout = match draw.below(3) {
            0 => format!("user git\nhostname {printed}\nport 22\n"),
            1 => format!("hostname {printed}"),
            _ => "user git\n".to_owned(),
        };
        let Some(resolved) = alias.resolved(&stdout) else {
            continue;
        };
        let hostname = js_trim(printed).to_lowercase();
        assert_eq!(
            resolved,
            format!("{scheme}{user}{hostname}{rest}"),
            "{url} {stdout:?}"
        );
        assert_ne!(hostname, host.to_lowercase(), "{url}");
        assert!(
            hostname.chars().any(|c| c != '.' && !c.is_ascii_digit()),
            "{url}"
        );
        if host.contains('.') {
            assert!(is_public_host(&hostname), "{url} {stdout:?}");
        }
        assert!(parse_git_remote_host(&resolved).is_some(), "{resolved}");
    }
}

fn identity(draw: &mut Draw) -> RepositoryIdentity {
    let remote_url = (*draw.pick(URLS)).to_owned();
    let origin_url = draw.pick(&[None, Some("git@github.com:me/r.git"), Some("")]);
    build_repository_identity(Input {
        remote_name: (*draw.pick(&NAMES[..7])).to_owned(),
        key_url: draw
            .pick(&[remote_url.as_str(), "git@github.com:o/r.git"])
            .to_string(),
        remote_url: remote_url.clone(),
        origin_url: origin_url.map(str::to_owned),
        origin_key_url: origin_url.unwrap_or(&remote_url).to_owned(),
        root_path: (*draw.pick(&["/repo", "/srv/r.git"])).to_owned(),
    })
}

#[test]
fn invariant_refine_sets_only_the_web_url_and_leaves_unknown_hosts_to_their_provider() {
    let mut draw = Draw::new(0x1d05);
    for _ in 0..CASES {
        let identity = identity(&mut draw);
        match refine(identity.clone()) {
            Ok(mut refined) => {
                refined.web_url = identity.web_url.clone();
                assert_eq!(refined, identity);
            }
            Err(Unsure) => assert!(
                matches!(identity.provider, Some("unknown" | "forgejo")),
                "{identity:?}"
            ),
        }
        if identity.provider == Some("unknown") {
            assert!(refine(identity.clone()).is_err(), "{identity:?}");
        }
    }
}

#[test]
fn invariant_settle_never_answers_unsure_and_asks_only_where_refine_cannot() {
    let mut draw = Draw::new(0x1d06);
    for _ in 0..CASES {
        let resolved: Resolved = match draw.below(4) {
            0 => Err(Unsure),
            1 => Ok(None),
            _ => Ok(Some(identity(&mut draw))),
        };
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&asked);
        let answer = draw.below(3);
        let ask = move |encoded: &Value| {
            counter.fetch_add(1, Ordering::Relaxed);
            match answer {
                0 => None,
                1 => Some(json!({ "refined": encoded.clone() })),
                _ => Some(json!("not an object")),
            }
        };
        let ask: &RefineFn = &ask;
        let with_ask = draw.below(2) == 0;
        let settled = settle(clone(&resolved), with_ask.then_some(ask));
        assert_ne!(settled, Identity::Unsure, "{resolved:?}");
        match &resolved {
            Err(Unsure) | Ok(None) => assert_eq!(settled, Identity::None),
            Ok(Some(found)) => match refine(found.clone()) {
                Ok(_) => {
                    assert_eq!(asked.load(Ordering::Relaxed), 0, "{found:?}");
                    let expected = match refined(clone(&resolved)) {
                        Identity::Unsure => Identity::None,
                        identity => identity,
                    };
                    assert_eq!(settled, expected);
                }
                Err(Unsure) if with_ask && found.encode().is_some() => {
                    assert_eq!(asked.load(Ordering::Relaxed), 1, "{found:?}");
                }
                Err(Unsure) => assert_eq!(asked.load(Ordering::Relaxed), 0, "{found:?}"),
            },
        }
    }
}

fn clone(resolved: &Resolved) -> Resolved {
    match resolved {
        Err(Unsure) => Err(Unsure),
        Ok(found) => Ok(found.clone()),
    }
}

/// The identity's keys in the order the wire keeps.
const WIRE_ORDER: &[&str] = &[
    "canonicalKey",
    "locator",
    "webUrl",
    "rootPath",
    "displayName",
    "provider",
    "owner",
    "name",
    "origin",
];

fn all_trimmed(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.is_empty() && js_trim(text) == text,
        Value::Object(object) => object.values().all(all_trimmed),
        _ => true,
    }
}

#[test]
fn invariant_an_encoded_identity_is_trimmed_in_wire_order_and_refused_only_for_a_blank_value() {
    let mut draw = Draw::new(0x1d07);
    let texts = ["x", " x ", "o/r", " ", "", "\u{a0}y"];
    for _ in 0..CASES {
        let text = |draw: &mut Draw| (*draw.pick(&texts)).to_owned();
        let maybe = |draw: &mut Draw| (draw.below(2) == 0).then(|| text(draw));
        let identity = RepositoryIdentity {
            canonical_key: text(&mut draw),
            remote_name: text(&mut draw),
            remote_url: text(&mut draw),
            web_url: maybe(&mut draw),
            root_path: text(&mut draw),
            display_name: maybe(&mut draw),
            provider: *draw.pick(&[None, Some("github"), Some("unknown")]),
            owner: maybe(&mut draw),
            name: maybe(&mut draw),
            origin: (draw.below(2) == 0).then(|| RepositoryOrigin {
                canonical_key: text(&mut draw),
                remote_url: text(&mut draw),
                display_name: maybe(&mut draw),
            }),
        };
        let blank = |text: &str| js_trim(text).is_empty();
        let origin_blank = identity.origin.as_ref().is_some_and(|origin| {
            blank(&origin.canonical_key)
                || blank(&origin.remote_url)
                || origin.display_name.as_deref().is_some_and(blank)
        });
        let any_blank = [
            &identity.canonical_key,
            &identity.remote_name,
            &identity.remote_url,
            &identity.root_path,
        ]
        .iter()
        .any(|text| blank(text))
            || [
                &identity.web_url,
                &identity.display_name,
                &identity.owner,
                &identity.name,
            ]
            .iter()
            .any(|text| text.as_deref().is_some_and(blank))
            || origin_blank;
        let encoded: Option<Map<String, Value>> = identity.encode();
        assert_eq!(encoded.is_none(), any_blank, "{identity:?}");
        let Some(encoded) = encoded else {
            continue;
        };
        assert!(all_trimmed(&Value::Object(encoded.clone())), "{encoded:?}");
        let order: Vec<usize> = encoded
            .keys()
            .map(|key| {
                WIRE_ORDER
                    .iter()
                    .position(|wire| wire == key)
                    .expect("a schema key")
            })
            .collect();
        assert!(
            order.windows(2).all(|pair| pair[0] < pair[1]),
            "{encoded:?}"
        );
    }
}

#[test]
fn invariant_node_join_is_lexically_normal_and_idempotent() {
    let mut draw = Draw::new(0x1d08);
    for _ in 0..CASES {
        let mut base = (*draw.pick(&["", "/"])).to_owned();
        for _ in 0..draw.below(5) {
            base.push_str(draw.pick(&["a", "..", ".", "", "b"]));
            base.push('/');
        }
        if draw.below(2) == 0 {
            base.pop();
        }
        let entry = *draw.pick(&["HEAD", ".git", "..", ".", ""]);
        let joined = node_join(&base, entry);
        assert_eq!(node_join("", &joined), joined, "{base:?} {entry:?}");
        let absolute = if base.is_empty() { entry } else { &base }.starts_with('/');
        assert_eq!(joined.starts_with('/'), absolute, "{base:?} {entry:?}");
        let body = joined.trim_start_matches('/');
        let body = body.strip_suffix('/').unwrap_or(body);
        if body == "." || body.is_empty() {
            continue;
        }
        let segments: Vec<&str> = body.split('/').collect();
        let leading = segments
            .iter()
            .take_while(|segment| **segment == "..")
            .count();
        assert!(!absolute || leading == 0, "{joined:?}");
        assert!(
            segments[leading..]
                .iter()
                .all(|segment| !matches!(*segment, "" | "." | "..")),
            "{base:?} {entry:?} gave {joined:?}"
        );
    }
}

#[test]
fn invariant_a_root_is_the_path_git_printed_without_its_line_feed() {
    let mut draw = Draw::new(0x1d09);
    for _ in 0..CASES {
        let mut stdout = String::new();
        for _ in 0..draw.below(5) {
            stdout.push_str(draw.pick(&["/r", "\n", "\r", "true", "false", " "]));
        }
        if let Some(root) = top_level_root(&stdout) {
            assert!(!root.bare && !root.path.is_empty(), "{stdout:?}");
            assert!(
                stdout == format!("{}\n", root.path)
                    || (stdout == root.path && !stdout.ends_with('\n')),
                "{stdout:?}"
            );
        }
        if let Some(root) = bare_root(&stdout) {
            assert!(root.bare && !root.path.is_empty(), "{stdout:?}");
            assert!(
                stdout == format!("true\n{}\n", root.path)
                    || stdout == format!("true\n{}", root.path),
                "{stdout:?}"
            );
        }
    }
}

#[test]
fn invariant_git_inherits_no_repository_selector_and_one_more_setting() {
    let mut draw = Draw::new(0x1d0a);
    for _ in 0..CASES {
        let mut inherited: Vec<(OsString, OsString)> = Vec::new();
        for _ in 0..draw.below(6) {
            let name = *draw.pick(&[
                "GIT_DIR",
                "GIT_WORK_TREE",
                "HOME",
                "PATH",
                "GIT_CONFIG_COUNT",
                "GIT_CONFIG_KEY_0",
            ]);
            let value = if name == "GIT_CONFIG_COUNT" {
                *draw.pick(&["", "0", "2", " +1", "-0", "x", "18446744073709551615"])
            } else {
                *draw.pick(&["/a", "b"])
            };
            inherited.push((name.into(), value.into()));
        }
        let env = git_env(&inherited);
        let find = |key: &str| {
            env.iter()
                .find(|(name, _)| name == key)
                .and_then(|(_, value)| value.to_str())
        };
        for (name, _) in &env {
            assert!(
                !REPOSITORY_SELECTORS.iter().any(|selector| name == selector),
                "{inherited:?}"
            );
        }
        let kept: Vec<_> = inherited
            .iter()
            .filter(|(name, _)| !REPOSITORY_SELECTORS.iter().any(|selector| name == selector))
            .cloned()
            .collect();
        if env == kept {
            // Nothing added: only a count git refuses leaves the setting out.
            let count = inherited
                .iter()
                .rev()
                .find(|(name, _)| name == "GIT_CONFIG_COUNT");
            assert!(count.is_some(), "{inherited:?}");
            continue;
        }
        let count: u64 = find("GIT_CONFIG_COUNT")
            .and_then(|count| count.parse().ok())
            .expect("a count git reads");
        let index = count - 1;
        assert_eq!(
            find(&format!("GIT_CONFIG_KEY_{index}")),
            Some("safe.bareRepository"),
            "{inherited:?}"
        );
        assert_eq!(
            find(&format!("GIT_CONFIG_VALUE_{index}")),
            Some("explicit"),
            "{inherited:?}"
        );
        for (name, value) in &kept {
            let set = [
                "GIT_CONFIG_COUNT".to_owned(),
                format!("GIT_CONFIG_KEY_{index}"),
            ];
            if !set.iter().any(|key| name == key.as_str()) {
                assert!(
                    env.contains(&(name.clone(), value.clone())),
                    "{inherited:?}"
                );
            }
        }
    }
}
