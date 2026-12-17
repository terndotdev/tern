//! An Antigravity instance's settings, and how the existing mode finds and starts agy.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tern_server_acp_core::rpc::AcpError;

use crate::antigravity::local::{SetupMode, antigravity_instance, local_agy_environment};

fn host(home: &str) -> HashMap<String, String> {
    HashMap::from([
        ("HOME".to_owned(), home.to_owned()),
        ("PATH".to_owned(), "/nowhere".to_owned()),
    ])
}

fn entry(config: Value, environment: Value) -> Value {
    json!({ "driver": "antigravity", "config": config, "environment": environment })
}

fn script(path: &Path) {
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn only_an_explicit_existing_setup_runs_the_users_agy() {
    let existing = antigravity_instance(
        &entry(json!({ "setupMode": "existing" }), json!([])),
        &host("/home/me"),
    )
    .unwrap();
    assert_eq!(existing.mode, SetupMode::Existing);
    for config in [json!({}), json!({ "setupMode": "managed" })] {
        let instance = antigravity_instance(&entry(config, json!([])), &host("/home/me")).unwrap();
        assert_eq!(instance.mode, SetupMode::Managed);
    }
    let mut other = entry(json!({ "setupMode": "existing" }), json!([]));
    other["driver"] = json!("acpRegistry");
    assert!(antigravity_instance(&other, &host("/home/me")).is_none());
}

#[test]
fn the_profile_is_gemini_home_or_the_users_dot_gemini() {
    let config = json!({ "setupMode": "existing", "binaryPath": " ~/bin/agy " });
    let plain = antigravity_instance(&entry(config.clone(), json!([])), &host("/home/me")).unwrap();
    assert_eq!(plain.gemini_home, PathBuf::from("/home/me/.gemini"));
    assert_eq!(plain.binary_path, "/home/me/bin/agy");
    // The instance's HOME moves the profile, not the `~` of the binary path.
    let moved = antigravity_instance(
        &entry(
            config.clone(),
            json!([{ "name": "HOME", "value": "/home/other" }]),
        ),
        &host("/home/me"),
    )
    .unwrap();
    assert_eq!(moved.gemini_home, PathBuf::from("/home/other/.gemini"));
    assert_eq!(moved.binary_path, "/home/me/bin/agy");
    let set = antigravity_instance(
        &entry(
            config.clone(),
            json!([{ "name": "GEMINI_HOME", "value": "  /profiles/g  " }]),
        ),
        &host("/home/me"),
    )
    .unwrap();
    assert_eq!(set.gemini_home, PathBuf::from("/profiles/g"));
    let blank = antigravity_instance(
        &entry(config, json!([{ "name": "GEMINI_HOME", "value": "  " }])),
        &host("/home/me"),
    )
    .unwrap();
    assert_eq!(blank.gemini_home, PathBuf::from("/home/me/.gemini"));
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
    script(&bin.join("agy"));
    std::fs::write(empty.join("agy"), "not executable").unwrap();
    let home = dir.path().display().to_string();
    let path = format!("{}:{}", empty.display(), bin.display());
    let on_path = antigravity_instance(
        &entry(
            json!({ "setupMode": "existing" }),
            json!([{ "name": "PATH", "value": path }]),
        ),
        &host(&home),
    )
    .unwrap();
    assert_eq!(on_path.resolve_executable(), Ok(bin.join("agy")));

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

    script(&dir.path().join("custom-agy"));
    let custom = antigravity_instance(
        &entry(
            json!({ "setupMode": "existing", "binaryPath": "~/custom-agy" }),
            json!([]),
        ),
        &host(&home),
    )
    .unwrap();
    assert_eq!(
        custom.resolve_executable(),
        Ok(dir.path().join("custom-agy"))
    );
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
