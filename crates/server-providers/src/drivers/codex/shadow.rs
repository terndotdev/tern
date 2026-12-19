use super::*;
use tern_server_codex::provider::{shadow, status};

pub(super) fn create(input: CreateInput) -> Result<Arc<dyn Instance>, String> {
    let row = &input.host.settings.current()["providerInstances"][&input.instance_id];
    if input.config != json!({"setupMode":"shadow"})
        || row["driver"] != "codex"
        || row["config"] != input.config
        || row["enabled"] != input.enabled
    {
        return Err("Unknown Codex shadow instance.".into());
    }
    let identity = Identity {
        instance_id: input.instance_id.clone(),
        display_name: input.display_name,
        accent_color: input.accent_color,
        continuation_key: format!("codex:shadow:{}", input.instance_id),
    };
    let check = Check {
        identity: Arc::new(identity),
        base: input.host.base_dir.clone(),
        settings: Arc::downgrade(&input.host.settings),
        enabled: input.enabled,
    };
    let snapshot = ManagedSnapshot::new(&input.instance_id, Arc::new(check), input.host);
    Ok(Arc::new(CodexInstance {
        snapshot,
        kind: Kind::Shadow,
        _login_watcher: None,
    }))
}

#[derive(Clone)]
struct Check {
    identity: Arc<Identity>,
    base: PathBuf,
    settings: Weak<tern_server_store::settings::Settings>,
    enabled: bool,
}

impl crate::snapshot::Check for Check {
    fn initial(&self) -> Value {
        self.identity.stamp(status::pending(
            self.enabled,
            &[],
            &tern_server_wire::time::format_iso(jiff::Timestamp::now()),
        ))
    }
    fn check(&self, _: bool) -> BoxFuture<'static, Value> {
        let check = self.clone();
        Box::pin(async move {
            if !check.enabled {
                return check.initial();
            }
            let outcome =
                shadow::check(&check.base, check.settings, &check.identity.instance_id).await;
            let row = status::check(
                &status::CheckInput {
                    enabled: true,
                    checked_at: &tern_server_wire::time::format_iso(jiff::Timestamp::now()),
                    binary_path: "codex",
                    custom_models: &[],
                    codex_home: None,
                    managed_auth: None,
                },
                outcome,
            );
            check.identity.stamp(row)
        })
    }
}
