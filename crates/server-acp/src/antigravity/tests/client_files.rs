//! The client reads `AntigravityAdapterV2.test.ts` checks: inside the session folder or the
//! attachments folder only.

use std::path::Path;

use serde_json::{Value, json};
use tern_server_acp_core::rpc::AcpError;

use crate::antigravity::read_antigravity_client_text_file;

fn read(
    path: &Path,
    workspace: &Path,
    attachments: &Path,
    extra: Value,
) -> Result<Value, AcpError> {
    let mut request = json!({ "sessionId": "mock-session-1", "path": path });
    for (key, value) in extra.as_object().unwrap() {
        request[key] = value.clone();
    }
    let workspace = workspace.to_string_lossy().into_owned();
    let roots = [
        workspace.clone(),
        attachments.to_string_lossy().into_owned(),
    ];
    read_antigravity_client_text_file(&request, Some(&workspace), &roots)
}

#[test]
fn serves_reads_inside_the_session_and_attachments_folders_only() {
    let folders = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let path = folders.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let (workspace, outside, attachments) =
        (make("workspace"), make("outside"), make("attachments"));
    let outside_file = outside.join("secret.txt");
    std::fs::write(&outside_file, "secret").unwrap();
    let pasted = attachments.join("pasted.txt");
    std::fs::write(&pasted, "pasted").unwrap();
    let content = |path: &Path, extra: Value| {
        read(path, &workspace, &attachments, extra).map(|read| read["content"].clone())
    };

    assert_eq!(content(&pasted, json!({})), Ok(json!("pasted")));
    let inside = workspace.join("src").join("inside.ts");
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    std::fs::write(&inside, "\u{feff}first\né中🙂\nlast").unwrap();
    assert_eq!(
        content(&inside, json!({ "line": 2, "limit": 1 })),
        Ok(json!("é中🙂"))
    );
    std::fs::write(&inside, "inside").unwrap();
    for (name, bytes) in [
        (
            "image.png",
            &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a][..],
        ),
        ("data.bin", &[0x61, 0, 0x62]),
    ] {
        let binary = workspace.join(name);
        std::fs::write(&binary, bytes).unwrap();
        let Err(AcpError::Request { code, .. }) = content(&binary, json!({})) else {
            panic!("{name} is refused as binary");
        };
        assert_eq!(code, -32602);
    }
    assert!(content(&outside_file, json!({})).is_err());
    let link = workspace.join("linked-secret.txt");
    std::os::unix::fs::symlink(&outside_file, &link).unwrap();
    assert!(
        content(&link, json!({})).is_err(),
        "a read through an escaping link is denied"
    );
    let inside_link = workspace.join("inside-link.ts");
    std::os::unix::fs::symlink(&inside, &inside_link).unwrap();
    assert_eq!(content(&inside_link, json!({})), Ok(json!("inside")));
    assert_eq!(
        content(Path::new("src/inside.ts"), json!({})),
        Ok(json!("inside"))
    );
    let dot_dot = workspace.join("..notes.txt");
    std::fs::write(&dot_dot, "dotdot").unwrap();
    assert_eq!(content(&dot_dot, json!({})), Ok(json!("dotdot")));
    assert!(content(Path::new("../outside/secret.txt"), json!({})).is_err());
    // A missing file under a missing folder is inside, and is not found.
    let Err(AcpError::Request { code, .. }) =
        content(&workspace.join("new/dir/file.ts"), json!({}))
    else {
        panic!("a missing file is not found");
    };
    assert_eq!(code, -32002);
}
