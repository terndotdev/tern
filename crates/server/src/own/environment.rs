//! What own mode says about itself: the environment descriptor clients read without a
//! session (`GET /.well-known/tern/environment`, `ServerEnvironment.getDescriptor`) and the auth
//! descriptor in the config snapshot (`EnvironmentAuthPolicy`).
//!
//! The environment id is upstream's: `userdata/environment-id`, made once and published with
//! a link so two processes starting at once keep the same one. The descriptor advertises only
//! the capabilities own mode serves; each PR that serves a feature adds its flag.

use std::io;
use std::path::Path;
use std::process::Command;

use serde_json::{Map, Value, json};
use tern_protocol::ORCHESTRATION_PROTOCOL_VERSION;

use crate::store::baseline::{SERVER_VERSION, ledger};

const ENVIRONMENT_ID_FILE: &str = "environment-id";

pub struct Environment {
    pub id: String,
    pub label: String,
    machine: Option<&'static str>,
    /// `tern_session_<port>_<hash>`, which own mode names but never sets.
    cookie_name: String,
}

fn read_id(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_owned()).filter(|id| !id.is_empty())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The folder's environment id, made on first use (`ServerEnvironmentIdentity`).
pub fn environment_id(state_dir: &Path) -> io::Result<String> {
    let path = state_dir.join(ENVIRONMENT_ID_FILE);
    if let Some(id) = read_id(&path)? {
        return Ok(id);
    }
    std::fs::create_dir_all(state_dir)?;
    let temp = state_dir.join(format!(".environment-id-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temp, format!("{}\n", uuid::Uuid::new_v4()))?;
    // Publishes the whole file without replacing an id another process made first.
    let linked = std::fs::hard_link(&temp, &path);
    let _ = std::fs::remove_file(&temp);
    match linked {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    read_id(&path)?.ok_or_else(|| io::Error::other("the environment id file is empty"))
}

fn run(command: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(command).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !text.is_empty()).then_some(text)
}

/// `resolveServerEnvironmentLabel`: `TERN_ENVIRONMENT_LABEL`, else the Mac's name, else the
/// host name, else the folder it started in.
fn label(cwd: &Path) -> String {
    let normalized = |text: String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
    std::env::var("TERN_ENVIRONMENT_LABEL")
        .ok()
        .and_then(normalized)
        .or_else(|| {
            cfg!(target_os = "macos")
                .then(|| run("scutil", &["--get", "ComputerName"]))
                .flatten()
        })
        .or_else(|| sysinfo::System::host_name().ok().and_then(normalized))
        .or_else(|| {
            cwd.file_name()
                .and_then(|name| normalized(name.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| "tern environment".into())
}

/// `machineKindFromAppleProductName`.
fn apple_machine(name: &str) -> Option<&'static str> {
    let name: String = name
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if name.starts_with("macmini") {
        Some("mac-mini")
    } else if name.starts_with("macstudio") {
        Some("mac-studio")
    } else if name.starts_with("macbook") {
        Some("laptop")
    } else if name.starts_with("imac") || name.starts_with("macpro") {
        Some("desktop")
    } else {
        None
    }
}

/// `detectDarwinMachineKind`: IOKit's product name, else `hw.model`. Other systems report
/// none here.
fn machine() -> Option<&'static str> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let product = run("ioreg", &["-rd1", "-n", "product"]).and_then(|text| {
        let start = text.find("\"product-name\"")?;
        let rest = &text[start..];
        let open = rest.find("<\"")? + 2;
        let close = rest[open..].find("\">")?;
        Some(rest[open..open + close].to_owned())
    });
    product.as_deref().and_then(apple_machine).or_else(|| {
        run("sysctl", &["-n", "hw.model"])
            .as_deref()
            .and_then(apple_machine)
    })
}

/// `resolveSessionCookieName` for a loopback server in web mode.
fn cookie_name(port: u16, state_dir: &Path) -> String {
    let hash = crate::auth::encoding::sha256_hex(state_dir.to_string_lossy().as_bytes());
    format!("tern_session_{port}_{}", &hash[..12])
}

impl Environment {
    /// Reads or makes the environment id and probes the machine; this runs commands, so call it
    /// once at start.
    pub fn load(state_dir: &Path, cwd: &Path, port: u16) -> io::Result<Self> {
        Ok(Self {
            id: environment_id(state_dir)?,
            label: label(cwd),
            machine: machine(),
            cookie_name: cookie_name(port, state_dir),
        })
    }

    /// `ExecutionEnvironmentDescriptor`.
    pub fn descriptor(&self) -> Value {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "linux" => "linux",
            "windows" => "windows",
            _ => "unknown",
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            _ => "other",
        };
        let mut platform = Map::new();
        platform.insert("os".into(), os.into());
        platform.insert("arch".into(), arch.into());
        if let Some(machine) = self.machine {
            platform.insert("machine".into(), machine.into());
        }
        let migration = ledger().last().map(|(id, _)| id);
        json!({
            "environmentId": self.id,
            "label": self.label,
            "platform": platform,
            "serverVersion": SERVER_VERSION,
            "orchestrationProtocolVersion": ORCHESTRATION_PROTOCOL_VERSION,
            "databaseMigration": migration,
            "capabilities": {
                "repositoryIdentity": true,
                "connectionProbe": true,
                "accessTokenRenewal": true,
                "attachmentUploads": true,
                "fileAttachments": { "maxUploadBytes": super::assets::MAX_FILE_BYTES },
                "sideChats": true,
                "newThreadDefaults": true,
                "projectThreadDefaults": true,
                "projectFolderChange": true,
                "threadProjectFromScratch": true,
                "usagePriceOverrides": true,
                "usageModelAliases": true,
                "customSkills": true,
                "globalSkills": true,
                "customHooks": true,
                "workflows": true,
                "workflowDefinitions": true,
                "workflowRunEditing": true,
                "coordination": true,
                "limitSettings": true,
                "inlineMessageContext": true,
                "threadSettlement": true,
                "threadSnooze": true,
                "threadPinning": true,
                "threadPinReorder": true,
                "threadActiveReorder": true,
                "threadVisitedTracking": true,
            },
        })
    }

    /// [`Self::descriptor`] for a client that has no session yet and may be anyone: what it
    /// needs to pair, without the name or the model of this computer.
    pub fn public_descriptor(&self) -> Value {
        let mut descriptor = self.descriptor();
        descriptor["label"] = "tern".into();
        if let Some(platform) = descriptor["platform"].as_object_mut() {
            platform.remove("machine");
        }
        descriptor
    }

    /// `ServerAuthDescriptor` for a server on loopback: pairing codes, and the session
    /// methods own mode accepts. It issues no browser cookie, so that method is left out.
    pub fn auth_descriptor(&self) -> Value {
        json!({
            "policy": "loopback-browser",
            "bootstrapMethods": ["one-time-token"],
            "sessionMethods": ["bearer-access-token", "dpop-access-token"],
            "sessionCookieName": self.cookie_name,
            "serverUpdateScope": "environment:maintain",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_id_is_made_once() {
        let state = tempfile::tempdir().unwrap();
        let id = environment_id(state.path()).unwrap();
        assert_eq!(environment_id(state.path()).unwrap(), id);
        std::fs::write(state.path().join(ENVIRONMENT_ID_FILE), "  kept-id \n").unwrap();
        assert_eq!(environment_id(state.path()).unwrap(), "kept-id");
    }

    #[test]
    fn reads_apple_product_names() {
        assert_eq!(apple_machine("MacBook Pro (14-inch, 2023)"), Some("laptop"));
        assert_eq!(apple_machine("Mac mini"), Some("mac-mini"));
        assert_eq!(apple_machine("Mac Studio"), Some("mac-studio"));
        assert_eq!(apple_machine("Macmini9,1"), Some("mac-mini"));
        assert_eq!(apple_machine("iMac"), Some("desktop"));
        assert_eq!(apple_machine("VirtualMac2,1"), None);
    }
}
