//! An Antigravity instance's settings, and how the existing mode finds and starts agy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tern_server_acp_core::rpc::AcpError;
use tern_server_paths::testing::local;

use crate::local::{SetupMode, antigravity_instance, local_agy_environment};

/// The variable that names the user's home.
const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

fn host(home: &str) -> HashMap<String, String> {
    HashMap::from([
        (HOME.to_owned(), home.to_owned()),
        ("PATH".to_owned(), "/nowhere".to_owned()),
    ])
}

fn entry(config: Value, environment: Value) -> Value {
    json!({ "driver": "antigravity", "config": config, "environment": environment })
}

/// A program `name` in `folder` that does nothing.
fn script(folder: &Path, name: &str) -> PathBuf {
    tern_server_stand_ins::write(folder, name, "#!/bin/sh\n").unwrap()
}

#[test]
fn only_an_explicit_existing_setup_runs_the_users_agy() {
    let existing = antigravity_instance(
        &entry(json!({ "setupMode": "existing" }), json!([])),
        &host(&local("/home/me")),
    )
    .unwrap();
    assert_eq!(existing.mode, SetupMode::Existing);
    for config in [json!({}), json!({ "setupMode": "managed" })] {
        let instance =
            antigravity_instance(&entry(config, json!([])), &host(&local("/home/me"))).unwrap();
        assert_eq!(instance.mode, SetupMode::Managed);
    }
    let mut other = entry(json!({ "setupMode": "existing" }), json!([]));
    other["driver"] = json!("acpRegistry");
    assert!(antigravity_instance(&other, &host(&local("/home/me"))).is_none());
}

#[test]
fn the_profile_is_gemini_home_or_the_users_dot_gemini() {
    let config = json!({ "setupMode": "existing", "binaryPath": " ~/bin/agy " });
    let plain =
        antigravity_instance(&entry(config.clone(), json!([])), &host(&local("/home/me"))).unwrap();
    assert_eq!(plain.gemini_home, PathBuf::from(local("/home/me/.gemini")));
    assert_eq!(plain.binary_path, local("/home/me/bin/agy"));
    // The instance's HOME moves the profile, not the `~` of the binary path.
    let moved = antigravity_instance(
        &entry(
            config.clone(),
            json!([{ "name": HOME, "value": local("/home/other") }]),
        ),
        &host(&local("/home/me")),
    )
    .unwrap();
    assert_eq!(
        moved.gemini_home,
        PathBuf::from(local("/home/other/.gemini"))
    );
    assert_eq!(moved.binary_path, local("/home/me/bin/agy"));
    let set = antigravity_instance(
        &entry(
            config.clone(),
            json!([{ "name": "GEMINI_HOME", "value": "  /profiles/g  " }]),
        ),
        &host(&local("/home/me")),
    )
    .unwrap();
    assert_eq!(set.gemini_home, PathBuf::from("/profiles/g"));
    let blank = antigravity_instance(
        &entry(config, json!([{ "name": "GEMINI_HOME", "value": "  " }])),
        &host(&local("/home/me")),
    )
    .unwrap();
    assert_eq!(blank.gemini_home, PathBuf::from(local("/home/me/.gemini")));
}

#[test]
fn agy_runs_without_electrons_variables_and_with_its_updates_off() {
    let base = HashMap::from([
        ("electron_run_as_node".to_owned(), "1".to_owned()),
        ("CHROME_CRASHPAD_PIPE_NAME".to_owned(), "pipe".to_owned()),
        ("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "false".to_owned()),
        ("KEEP".to_owned(), "yes".to_owned()),
    ]);
    let environment = local_agy_environment(&base);
    assert_eq!(
        environment,
        HashMap::from([
            ("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned()),
            ("KEEP".to_owned(), "yes".to_owned()),
        ])
    );
}

#[test]
fn agy_is_found_on_the_instances_path_or_at_its_binary_path() {
    let dir = tempfile::tempdir().unwrap();
    let (empty, bin) = (dir.path().join("empty"), dir.path().join("bin"));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let agy = script(&bin, "agy");
    std::fs::write(empty.join("agy"), "not executable").unwrap();
    let home = dir.path().display().to_string();
    let path = std::env::join_paths([&empty, &bin]).unwrap();
    let path = path.into_string().unwrap();
    let on_path = antigravity_instance(
        &entry(
            json!({ "setupMode": "existing" }),
            json!([{ "name": "PATH", "value": path }]),
        ),
        &host(&home),
    )
    .unwrap();
    assert_eq!(on_path.resolve_executable(), Ok(agy));

    let missing = antigravity_instance(
        &entry(json!({ "setupMode": "existing" }), json!([])),
        &host(&home),
    )
    .unwrap();
    assert_eq!(
        missing.resolve_executable(),
        Err(AcpError::transport(
            "The agy CLI is not installed or was not found on PATH."
        ))
    );

    let program = script(dir.path(), "custom-agy");
    let custom = antigravity_instance(
        &entry(
            json!({ "setupMode": "existing", "binaryPath": "~/custom-agy" }),
            json!([]),
        ),
        &host(&home),
    )
    .unwrap();
    assert_eq!(custom.resolve_executable(), Ok(program));
    let gone = antigravity_instance(
        &entry(
            json!({ "setupMode": "existing", "binaryPath": "~/gone" }),
            json!([]),
        ),
        &host(&home),
    )
    .unwrap();
    assert_eq!(
        gone.resolve_executable(),
        Err(AcpError::transport(
            "The custom agy executable is missing or not executable."
        ))
    );
}
