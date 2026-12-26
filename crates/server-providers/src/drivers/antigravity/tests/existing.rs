//! Signing the user's own agy in from tern.

use super::accounts::{answer, no_sessions, sign_in_with};
use super::*;

fn token(fixture: &Fixture) -> PathBuf {
    fixture
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token")
}

async fn existing(fixture: &Fixture) -> Arc<dyn Instance> {
    fixture.instance(json!({ "setupMode": "existing" })).await
}

#[tokio::test]
async fn a_sign_in_from_tern_is_the_users_agys_own_and_only_agy_ends_it() {
    let fixture = Fixture::new();
    let instance = existing(&fixture).await;
    let snapshot = instance.snapshot().clone();
    assert_eq!(
        snapshot.refresh().await["auth"]["status"],
        "unauthenticated"
    );
    let done = sign_in_with(&instance, " 4/the-code ", "succeeded").await;
    assert_eq!(done["message"], "Signed in with Google.");
    // Where agy in a terminal reads it, and nowhere of tern's.
    assert!(token(&fixture).exists());
    assert!(!fixture.host.state_dir.join("providers").exists());
    let signed_in = snapshot.get();
    assert_eq!(signed_in["status"], "ready");
    assert_eq!(signed_in["auth"]["email"], "me@example.com");
    assert_eq!(signed_in["auth"]["canLogout"], false);
    assert_eq!(model_slugs(&signed_in), ["flash", "pro"]);
    // Another account in its place shows at once.
    sign_in_with(&instance, "4/other-code", "succeeded").await;
    assert_eq!(snapshot.get()["auth"]["email"], "other@example.com");
    // `authenticate` would have agy open the browser itself.
    assert_eq!(fixture.count("acp:authenticate"), 0);
    let flow = instance.auth().unwrap();
    assert!(!flow.is_logout_prompt("/logout", false));
    let refused = flow.logout(no_sessions()).await.unwrap_err();
    assert!(refused.detail.contains("Sign out in agy itself"));
    assert!(token(&fixture).exists());
    assert_eq!(fixture.count("acp:logout"), 0);
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn a_sign_in_that_ends_early_leaves_the_users_own_one() {
    let fixture = Fixture::new();
    fixture.sign_in("r");
    let before = std::fs::read(token(&fixture)).unwrap();
    let instance = existing(&fixture).await;
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    until(&snapshot, |current| !model_slugs(current).is_empty()).await;
    let failed = sign_in_with(&instance, "4/wrong", "failed").await;
    assert_eq!(
        failed["message"],
        "Antigravity could not finish Google sign-in. Start sign-in again."
    );
    let flow = instance.auth().unwrap();
    flow.start("me", no_sessions(), None).await.unwrap();
    let waiting = until_phase(&flow, "waiting").await;
    // The sign-in under way is the only one to say what the models are.
    let refused = instance.refresh_models().unwrap().await.unwrap_err();
    assert!(refused.contains("is in progress"), "{refused}");
    flow.cancel("me", waiting["flowId"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(std::fs::read(token(&fixture)).unwrap(), before);
    let kept = snapshot.refresh().await;
    assert_eq!(kept["auth"]["status"], "authenticated");
    assert_eq!(model_slugs(&kept), ["flash", "pro"]);
    instance.refresh_models().unwrap().await.unwrap();
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn a_sign_in_replaces_the_one_agy_refused_and_stops_what_still_tries_it() {
    // agy answers for the refused sign-in only once the new one is tried as well.
    let refuses = "not signed_in():\n";
    let waits = "        import time\n        \
                 while open(log).read().count(\"acp:session/new\") < 2:\n            time.sleep(0.01)\n";
    let script = FAKE_AGY.replace(refuses, &format!("{refuses}{waits}"));
    assert_ne!(script, FAKE_AGY);
    let fixture = Fixture::running(&script, &json!({}));
    fixture.sign_in("expired");
    let instance = existing(&fixture).await;
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    let tried = tokio::time::timeout(Duration::from_secs(20), async {
        while fixture.count("acp:session/new") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    tried.await.expect("the first load tries the sign-in");
    let flow = instance.auth().unwrap();
    flow.start("me", no_sessions(), None).await.unwrap();
    let waiting = until_phase(&flow, "waiting").await;
    // A check meanwhile starts no load of its own.
    snapshot.refresh().await;
    assert_eq!(fixture.count("acp:session/new"), 1);
    answer(&flow, &waiting, "4/the-code").await;
    until_phase(&flow, "succeeded").await;
    assert_eq!(
        fixture.count("acp:session/new"),
        2,
        "{:?}",
        fixture.agy_log()
    );
    let checked = snapshot.refresh().await;
    assert_eq!(checked["auth"]["email"], "me@example.com");
    assert_eq!(model_slugs(&checked), ["flash", "pro"]);
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn a_sign_in_agy_keeps_where_tern_does_not_look_says_what_to_do() {
    let script = FAKE_AGY.replace(
        "    with open(token, \"w\") as file:\n        record",
        "    with open(token + \"-elsewhere\", \"w\") as file:\n        record",
    );
    assert_ne!(script, FAKE_AGY);
    let fixture = Fixture::running(&script, &json!({}));
    let instance = existing(&fixture).await;
    let failed = sign_in_with(&instance, "4/the-code", "failed").await;
    assert_eq!(
        failed["message"],
        "agy signed in, but tern could not find where it keeps the sign-in. Run this instance with the managed runtime and sign in there."
    );
    instance.close();
    instance.snapshot().close();
}

#[tokio::test]
async fn instances_on_the_users_agy_share_its_sign_in_and_managed_ones_do_not() {
    let fixture = Fixture::new();
    let binding = async |id: &str, mode: &str| {
        let instance = fixture
            .named_instance(id, json!({ "setupMode": mode, "binaryPath": fixture.agy }))
            .await;
        let binding = instance.auth().unwrap().binding().clone();
        instance.close();
        instance.snapshot().close();
        binding
    };
    assert_eq!(
        binding("one", "existing").await,
        binding("two", "existing").await
    );
    assert_ne!(
        binding("one", "managed").await,
        binding("two", "managed").await
    );
    assert_ne!(
        binding("one", "managed").await,
        binding("one", "existing").await
    );
}
