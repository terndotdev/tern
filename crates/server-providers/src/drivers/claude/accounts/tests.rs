use tern_server_claude::pipe::method;

use super::super::tests::{Scratch, answer, scratch};
use super::super::{ClaudeInstance, Instance, claude_instance};
use super::*;

/// Claude on a scratch folder, with the accounts' folders beside the server's as in tern's.
struct Fixture {
    scratch: Scratch,
    instance: Arc<dyn Instance>,
    tern: PathBuf,
}

impl Fixture {
    async fn new(config: Value) -> Self {
        Self::with(config, |_| {}).await
    }

    /// `prepare` sees tern's folder before Claude starts.
    async fn with(config: Value, prepare: impl FnOnce(&Path)) -> Self {
        let mut scratch = scratch();
        let tern = scratch.dir.path().join("tern");
        std::fs::create_dir_all(tern.join("server")).unwrap();
        prepare(&tern);
        let mut host = Arc::into_inner(scratch.host).unwrap();
        host.base_dir = tern.join("server");
        scratch.host = Arc::new(host);
        let instance = scratch.instance(config).await;
        Self {
            scratch,
            instance,
            tern,
        }
    }

    fn claude(&self) -> &ClaudeInstance {
        claude_instance(&self.instance).unwrap()
    }

    fn profile(&self, name: &str) -> String {
        let folder = self.tern.join(PROFILES).join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder.display().to_string()
    }

    async fn check(&self, home: &str) -> Reading {
        self.claude().check_account(Some(home)).await.unwrap()
    }
}

fn signed_in(used: f64) -> Value {
    answer(json!({ "email": "other@example.com" }), used)
}

fn config_dir(probe: &Probe) -> Option<&str> {
    probe.options["env"]["CLAUDE_CONFIG_DIR"].as_str()
}

#[tokio::test]
async fn every_accounts_folder_is_named_whichever_claude_runs_with() {
    let claude = Fixture::with(json!({ "homePath": "~/in-use" }), |tern| {
        let list = json!({ "defaultHome": "~/mine" }).to_string();
        std::fs::write(tern.join(ACCOUNTS), list).unwrap();
        std::fs::create_dir_all(tern.join(PROFILES).join("other")).unwrap();
    })
    .await;
    let homes = claude.claude().account_homes();
    for name in ["in-use", "mine", "other"] {
        assert!(
            homes.iter().any(|home| home.ends_with(name)),
            "{name} in {homes:?}"
        );
    }
}

#[tokio::test]
async fn an_account_is_read_in_its_folder_and_left_to_finish() {
    let claude = Fixture::new(json!({})).await;
    claude
        .scratch
        .sdk
        .answer_probes(|_| Ok(signed_in(42.0)))
        .unwrap();
    let home = claude.profile("other");

    let reading = claude.check(&home).await.to_value();
    assert_eq!(reading["email"], "other@example.com");
    assert_eq!(reading["limits"]["windows"][0]["id"], "five_hour");
    assert_eq!(reading["limits"]["windows"][0]["usedPercent"], 42.0);
    assert!(reading["limits"]["checkedAt"].is_string());

    let probes = claude.scratch.sdk.probes().unwrap();
    assert_eq!(probes.len(), 1);
    assert!(probes[0].usage && probes[0].finish);
    assert_eq!(config_dir(&probes[0]), Some(home.as_str()));

    // The default account's sign-in is kept under no folder's name, so none is given.
    claude.claude().check_account(None).await.unwrap();
    assert_eq!(config_dir(&claude.scratch.sdk.probes().unwrap()[1]), None);
}

#[tokio::test]
async fn a_folder_that_holds_no_account_is_refused() {
    let claude = Fixture::with(json!({ "homePath": "~/work" }), |tern| {
        let home = tern.parent().unwrap().join("home");
        for name in ["work", "before", "stranger"] {
            std::fs::create_dir_all(home.join(name)).unwrap();
        }
        std::fs::write(tern.join(ACCOUNTS), r#"{"defaultHome":"~/before"}"#).unwrap();
    })
    .await;
    claude
        .scratch
        .sdk
        .answer_probes(|_| Ok(signed_in(1.0)))
        .unwrap();
    let kept = claude.profile("kept");
    let nested = claude.profile("kept/nested");
    let profiles = claude.tern.join(PROFILES).display().to_string();
    let home = claude.scratch.dir.path().join("home");
    let stranger = home.join("stranger").display().to_string();
    std::fs::write(format!("{profiles}/file"), "").unwrap();

    let refused = vec![
        "/".to_owned(),
        "kept".to_owned(),
        stranger.clone(),
        nested,
        format!("{profiles}/file"),
        format!("{profiles}/gone"),
        format!("{kept}/../../../home/stranger"),
        profiles.clone(),
    ];
    #[cfg(unix)]
    let refused = {
        let mut refused = refused;
        std::os::unix::fs::symlink(&stranger, format!("{profiles}/link")).unwrap();
        refused.push(format!("{profiles}/link"));
        refused
    };
    for path in refused {
        assert!(
            claude.claude().check_account(Some(&path)).await.is_err(),
            "{path}"
        );
    }
    assert!(claude.scratch.sdk.probes().unwrap().is_empty());

    // The instance's home now, and the one it goes back to for the default account.
    for path in [
        kept,
        home.join("work").display().to_string(),
        "~/before".into(),
    ] {
        claude.check(&path).await;
    }
    assert_eq!(claude.scratch.sdk.probes().unwrap().len(), 3);
}

#[tokio::test]
async fn one_probe_runs_in_a_folder_and_goes_on_without_its_caller() {
    let claude = Fixture::new(json!({})).await;
    let sdk = &claude.scratch.sdk;
    sdk.answer_probes(|_| Ok(signed_in(1.0))).unwrap();
    sdk.hold_probes().unwrap();
    let (one, two) = (claude.profile("one"), claude.profile("two"));

    {
        let caller = claude.check(&one);
        tokio::pin!(caller);
        tokio::select! {
            _ = &mut caller => panic!("the probe was held"),
            result = sdk.wait_probes(1) => { result.unwrap(); }
        }
    }
    // The caller left, and the probe still has the folder.
    let again = claude.check(&one);
    let other = claude.check(&two);
    tokio::pin!(again, other);
    tokio::select! {
        biased;
        _ = &mut again => panic!("two probes ran in one folder"),
        _ = &mut other => panic!("the probe was held"),
        result = sdk.wait_probes(2) => { result.unwrap(); }
    }
    let homes: Vec<_> = sdk
        .probes()
        .unwrap()
        .iter()
        .map(|p| config_dir(p).map(str::to_owned))
        .collect();
    assert_eq!(homes, [Some(one.clone()), Some(two.clone())]);

    sdk.release_probes().unwrap();
    let (again, other) = tokio::join!(again, other);
    assert!(matches!(again, Reading::Limits { .. }) && matches!(other, Reading::Limits { .. }));
    assert_eq!(sdk.probes().unwrap().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_probe_that_hangs_frees_its_caller_and_keeps_its_folder() {
    let claude = Fixture::new(json!({})).await;
    claude.scratch.sdk.hold_probes().unwrap();
    let home = claude.profile("slow");
    assert_eq!(
        claude.check(&home).await,
        Reading::Failed(Failure::Unavailable)
    );
    assert_eq!(
        claude.check(&home).await,
        Reading::Failed(Failure::Unavailable)
    );
    assert_eq!(claude.scratch.sdk.probes().unwrap().len(), 1);
}

#[tokio::test]
async fn nothing_is_probed_where_a_turn_runs() {
    let claude = Fixture::new(json!({})).await;
    claude
        .scratch
        .sdk
        .answer_probes(|_| Ok(signed_in(1.0)))
        .unwrap();
    let home = claude.profile("busy");
    let turn = claude.scratch.homes.turn(&home);
    assert_eq!(
        claude.check(&home).await.to_value(),
        json!({ "failure": "turnRunning" })
    );
    assert!(claude.scratch.sdk.probes().unwrap().is_empty());
    drop(turn);
    assert!(matches!(claude.check(&home).await, Reading::Limits { .. }));
}

#[tokio::test]
async fn a_token_in_the_environment_does_not_stand_in_for_the_folder() {
    let claude = Fixture::new(json!({})).await;
    let mut settings = claude.claude().settings().clone();
    for name in SIGN_IN_VARIABLES {
        settings.environment.insert(name.into(), json!("secret"));
    }
    settings.environment.insert("KEPT".into(), json!("yes"));
    let settings = on_its_own_sign_in(settings);
    assert!(
        SIGN_IN_VARIABLES
            .iter()
            .all(|name| !settings.environment.contains_key(*name))
    );
    assert_eq!(settings.environment["KEPT"], "yes");
}

#[test]
fn a_failure_says_what_the_person_can_act_on() {
    let usage = |error: &str| {
        let mut answer = signed_in(1.0);
        answer["usage"] = json!({ "error": error });
        reading(Ok(answer), "t")
    };
    for (error, failure) in [
        ("Request failed with status code 401", Failure::SignedOut),
        ("OAuth refresh failed: invalid_grant", Failure::SignedOut),
        ("429 Too Many Requests", Failure::RateLimited),
        ("getaddrinfo ENOTFOUND api.example.com", Failure::Offline),
        ("TypeError: fetch failed", Failure::Offline),
        ("request 4010 said something else", Failure::Unavailable),
        ("", Failure::Unavailable),
    ] {
        assert_eq!(usage(error), Reading::Failed(failure), "{error}");
    }

    let signed_out = answer(json!({ "tokenSource": "none" }), 1.0);
    assert_eq!(
        reading(Ok(signed_out), "t"),
        Reading::Failed(Failure::SignedOut)
    );
    let failed = Err(SdkError::Failed {
        method: method::PROBE,
        message: "Claude Code exited before it answered.".into(),
    });
    assert_eq!(reading(failed, "t"), Reading::Failed(Failure::Unavailable));
    assert_eq!(
        reading(Err(SdkError::Missing), "t"),
        Reading::Failed(Failure::Unavailable)
    );
}

#[test]
fn an_answer_without_windows_is_no_reading() {
    let with = |limits: Value| {
        let mut answer = signed_in(1.0);
        answer["usage"] = json!({ "ok": limits });
        reading(Ok(answer), "t")
    };
    for limits in [
        json!({}),
        json!({ "rate_limits_available": false, "rate_limits": null }),
        json!({ "rate_limits_available": true, "rate_limits": {} }),
        json!({ "rate_limits_available": true, "rate_limits": { "five_hour": null } }),
    ] {
        assert_eq!(
            with(limits.clone()),
            Reading::Failed(Failure::Unavailable),
            "{limits}"
        );
    }
    let partial = with(json!({ "rate_limits_available": true, "rate_limits": {
        "five_hour": null, "seven_day": { "utilization": 7 },
    } }));
    let Reading::Limits { limits, .. } = partial else {
        panic!("a window was read");
    };
    assert_eq!(limits["windows"].as_array().unwrap().len(), 1);
    assert_eq!(limits["windows"][0]["id"], "seven_day");
}
