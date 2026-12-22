//! Which driver runs a provider instance, as the settings name it: the adapter asked for it
//! (`listed_driver`), whether it is registered at all (`registered`), and whether a turn may run
//! on it (`turn_driver`). `tern-server-threads` hands the settings in and holds the adapters.

use serde_json::Value;

/// The built-in drivers tern runs that have a default instance, whose id is the driver's
/// (`BUILT_IN_DRIVERS` in `provider/builtInDrivers.ts`, `defaultInstanceIdForDriver`).
pub const DEFAULT_INSTANCE_DRIVERS: [&str; 3] = ["codex", "claudeAgent", "antigravity"];

/// The driver of `instance`: the one the settings give it, or its own name for a built-in
/// driver's instance, which the settings need not list (`deriveProviderInstanceConfigMap`).
pub fn listed_driver<'a>(settings: &'a Value, instance: &'a str) -> Option<&'a str> {
    settings["providerInstances"][instance]["driver"]
        .as_str()
        .or_else(|| {
            DEFAULT_INSTANCE_DRIVERS
                .contains(&instance)
                .then_some(instance)
        })
}

/// `providerAdapters.get`: upstream's adapter registry holds an adapter for every instance the
/// settings list and each built-in one they need not list; any other is not registered.
pub fn registered(settings: &Value, instance: &str) -> bool {
    settings["providerInstances"].get(instance).is_some()
        || DEFAULT_INSTANCE_DRIVERS.contains(&instance)
}

/// The driver a turn on `instance` runs on, or why it cannot run. `runs` says whether tern has an
/// adapter for a driver.
pub fn turn_driver(
    settings: &Value,
    instance: &str,
    runs: impl FnOnce(&str) -> bool,
) -> Result<String, String> {
    if settings["providerInstances"][instance]["enabled"] == false {
        return Err(format!("a turn on the disabled provider {instance}"));
    }
    let Some(driver) = listed_driver(settings, instance) else {
        return Err(format!(
            "a turn on {instance}, which the settings do not list"
        ));
    };
    if !runs(driver) {
        return Err(format!(
            "a turn on {instance} ({driver} is a provider tern does not run; choose another provider for this thread)"
        ));
    }
    Ok(driver.to_owned())
}
