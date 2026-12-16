use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;

use super::*;
use crate::testing::{FakeDriver, host, ready};

/// An installer whose operations end when the test says.
struct FakeInstaller {
    state: watch::Sender<Value>,
    removed: Mutex<Vec<Vec<PathBuf>>>,
    refreshes_models: bool,
}

impl FakeInstaller {
    fn new(refreshes_models: bool) -> Arc<Self> {
        Arc::new(Self {
            state: watch::channel(json!({ "phase": "idle", "operationId": null })).0,
            removed: Mutex::default(),
            refreshes_models,
        })
    }
}

impl Installer for FakeInstaller {
    fn state(&self) -> Value {
        self.state.borrow().clone()
    }

    fn changes(&self) -> BoxStream<'static, Value> {
        let changes = self.state.subscribe();
        futures_util::stream::unfold((changes, true), |(mut changes, first)| async move {
            if !first {
                changes.changed().await.ok()?;
            }
            let state = changes.borrow_and_update().clone();
            Some((state, (changes, false)))
        })
        .boxed()
    }

    fn start(&self) -> BoxFuture<'static, Result<Value, InstallError>> {
        let state = json!({ "phase": "installing", "operationId": "op-1" });
        self.state.send_replace(state.clone());
        Box::pin(async move { Ok(state) })
    }

    fn cancel(&self, _operation_id: String) -> BoxFuture<'static, Result<Value, InstallError>> {
        Box::pin(async {
            Err(InstallError {
                operation: "cancel-install".into(),
                detail: "Nothing to cancel.".into(),
            })
        })
    }

    fn remove(&self, protected: Vec<PathBuf>) -> BoxFuture<'static, Result<(), InstallError>> {
        self.removed.lock().unwrap().push(protected);
        Box::pin(async { Ok(()) })
    }

    fn check_for_update(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn admit(&self, config: &Value) -> Result<(), String> {
        if config["setupMode"] == "external" {
            return Err("Choose managed setup to install it in tern.".into());
        }
        Ok(())
    }

    fn refreshes_models_after_install(&self) -> bool {
        self.refreshes_models
    }
}

async fn installation(
    settings: Value,
    installer: Arc<FakeInstaller>,
) -> (
    tempfile::TempDir,
    Arc<Registry>,
    Arc<Installation>,
    Arc<AtomicUsize>,
) {
    let dir = tempfile::tempdir().unwrap();
    let agy = FakeDriver::new("antigravity", |id, _| ready("antigravity", id, "t"));
    let refreshes = agy.model_refreshes.clone();
    let plain = FakeDriver::new("plain", |id, _| ready("plain", id, "t"));
    let registry = Registry::new(
        host(dir.path(), &settings).unwrap(),
        vec![Arc::new(agy), Arc::new(plain)],
    );
    registry.start().await;
    let resolve: Resolve =
        Arc::new(|command, _| (command == "agy").then(|| PathBuf::from("/opt/bin/agy")));
    let installation = Installation::new(
        registry.clone(),
        vec![("antigravity", installer as Arc<dyn Installer>)],
        resolve,
    );
    (dir, registry, installation, refreshes)
}

use std::sync::atomic::AtomicUsize;

#[tokio::test]
async fn only_an_instance_on_the_managed_runtime_installs_it() {
    let settings = json!({ "providerInstances": {
        "own": { "driver": "antigravity", "config": { "binaryPath": "/usr/local/bin/agy" } },
        "external": { "driver": "antigravity", "config": { "setupMode": "external" } },
    } });
    let (_dir, registry, installation, _) = installation(settings, FakeInstaller::new(false)).await;
    let detail = |id: &str| {
        let installation = installation.clone();
        let id = id.to_owned();
        async move {
            installation
                .start(&json!({ "instanceId": id }))
                .await
                .unwrap_err()
                .detail
        }
    };
    assert_eq!(
        detail("plain").await,
        "Managed installation is not available for this provider instance."
    );
    assert_eq!(
        detail("external").await,
        "Choose managed setup to install it in tern."
    );
    assert_eq!(
        detail("own").await,
        "This instance uses a custom executable. Clear its binary path to manage installation in tern."
    );
    // Watching is fine with an executable of its own.
    assert!(
        installation
            .subscribe(&json!({ "instanceId": "own" }))
            .is_ok()
    );
    assert!(
        installation
            .start(&json!({ "instanceId": "antigravity" }))
            .await
            .is_ok()
    );
    registry.close();
}

#[tokio::test]
async fn a_finished_install_reads_the_models_of_each_instance_on_the_managed_runtime() {
    let settings = json!({ "providerInstances": {
        "own": { "driver": "antigravity", "config": { "binaryPath": "/usr/local/bin/agy" } },
        "second": { "driver": "antigravity" },
    } });
    let installer = FakeInstaller::new(true);
    let (_dir, registry, installation, refreshes) = installation(settings, installer.clone()).await;
    installation
        .start(&json!({ "instanceId": "antigravity" }))
        .await
        .unwrap();
    // A start that joins the same operation watches it once.
    installation
        .start(&json!({ "instanceId": "second" }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(refreshes.load(Ordering::SeqCst), 0);
    installer
        .state
        .send_replace(json!({ "phase": "succeeded", "operationId": "op-1" }));
    tokio::time::timeout(Duration::from_secs(5), async {
        while refreshes.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        refreshes.load(Ordering::SeqCst),
        2,
        "the default and `second`, not `own`"
    );
    registry.close();
}

#[tokio::test]
async fn removing_keeps_every_executable_an_instance_names() {
    let settings = json!({ "providerInstances": {
        "own": { "driver": "antigravity", "config": { "binaryPath": " agy " } },
        "plain": { "driver": "plain", "config": { "binaryPath": "/usr/bin/plain" } },
    } });
    let installer = FakeInstaller::new(false);
    let (_dir, registry, installation, _) = installation(settings, installer.clone()).await;
    installation
        .remove(&json!({ "instanceId": "antigravity" }))
        .await
        .unwrap();
    assert_eq!(
        *installer.removed.lock().unwrap(),
        [vec![
            PathBuf::from("agy"),
            PathBuf::from("/opt/bin/agy"),
            PathBuf::from("/usr/bin/plain")
        ]]
    );
    registry.close();
}
