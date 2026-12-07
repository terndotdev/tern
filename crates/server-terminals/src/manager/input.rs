//! Request inputs and their decoding from wire params.

use std::collections::BTreeMap;

use serde_json::Value;

use super::error::TerminalError;

const MAX_ENV_VALUE_UNITS: usize = 8_192;
const MAX_ENV_PROPS: usize = 128;
const WRITE_MAX_UNITS: usize = 65_536;
const MAX_TERMINAL_ID_UNITS: usize = 128;
const MAX_ROWS: u16 = 500;
const MAX_COLS: u16 = 1000;

#[derive(Clone, Debug)]
pub struct OpenInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub cwd: String,
    pub worktree_path: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub env: Option<BTreeMap<String, String>>,
    pub provider_instance_id: Option<String>,
    pub stop_on_settle: bool,
}

#[derive(Clone, Debug)]
pub struct AttachInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub cwd: Option<String>,
    pub worktree_path: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub env: Option<BTreeMap<String, String>>,
    pub provider_instance_id: Option<String>,
    pub stop_on_settle: Option<bool>,
    pub restart_if_not_running: bool,
    pub resume: bool,
    pub max_history_bytes: Option<usize>,
    pub supports_snapshot_sequence_state: bool,
}

#[derive(Clone, Debug)]
pub struct ObserveInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub supports_snapshot_sequence_state: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WritePhase {
    Start,
    Continue,
    End,
    Abort,
}

#[derive(Clone, Debug)]
pub struct WriteInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub data: String,
    pub bracketed_paste: Option<WritePhase>,
    pub plain_write: Option<WritePhase>,
    pub binary: bool,
    pub reply: bool,
    pub expected_pid: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ResizeInput {
    pub thread_id: String,
    pub terminal_id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug)]
pub struct ClearInput {
    pub thread_id: String,
    pub terminal_id: String,
}

#[derive(Clone, Debug)]
pub struct CloseInput {
    pub thread_id: String,
    pub terminal_id: Option<String>,
    pub delete_history: bool,
}

pub fn is_valid_env_key(key: &str) -> bool {
    let units = key.encode_utf16().count();
    if units == 0 || units > MAX_TERMINAL_ID_UNITS {
        return false;
    }
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn decode_open_input(value: Option<&Value>) -> Result<OpenInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.open payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let cwd = trimmed_non_empty(obj.get("cwd"), "cwd")?;
    let worktree_path = optional_trimmed_nullable(obj.get("worktreePath"), "worktreePath")?;
    let cols = optional_range(obj.get("cols"), 1, MAX_COLS, "cols")?;
    let rows = optional_range(obj.get("rows"), 1, MAX_ROWS, "rows")?;
    let env = optional_env(obj.get("env"))?;
    let provider_instance_id =
        optional_trimmed(obj.get("providerInstanceId"), "providerInstanceId")?;
    let stop_on_settle = obj
        .get("stopOnSettle")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(OpenInput {
        thread_id,
        terminal_id,
        cwd,
        worktree_path,
        cols,
        rows,
        env,
        provider_instance_id,
        stop_on_settle,
    })
}

pub fn decode_attach_input(value: Option<&Value>) -> Result<AttachInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.attach payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let cwd = optional_trimmed(obj.get("cwd"), "cwd")?;
    let worktree_path = optional_trimmed_nullable(obj.get("worktreePath"), "worktreePath")?;
    let cols = optional_range(obj.get("cols"), 1, MAX_COLS, "cols")?;
    let rows = optional_range(obj.get("rows"), 1, MAX_ROWS, "rows")?;
    let env = optional_env(obj.get("env"))?;
    let provider_instance_id =
        optional_trimmed(obj.get("providerInstanceId"), "providerInstanceId")?;
    let stop_on_settle = obj.get("stopOnSettle").and_then(Value::as_bool);
    let restart_if_not_running = obj
        .get("restartIfNotRunning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let resume = obj.get("resume").and_then(Value::as_bool).unwrap_or(false);
    let max_history_bytes = obj
        .get("maxHistoryBytes")
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    let supports_snapshot_sequence_state = obj
        .get("supportsSnapshotSequenceState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(AttachInput {
        thread_id,
        terminal_id,
        cwd,
        worktree_path,
        cols,
        rows,
        env,
        provider_instance_id,
        stop_on_settle,
        restart_if_not_running,
        resume,
        max_history_bytes,
        supports_snapshot_sequence_state,
    })
}

pub fn decode_observe_input(value: Option<&Value>) -> Result<ObserveInput, TerminalError> {
    let obj = value.and_then(Value::as_object).ok_or_else(|| {
        TerminalError::Defect("terminal.observe payload must be an object".into())
    })?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let supports_snapshot_sequence_state = obj
        .get("supportsSnapshotSequenceState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(ObserveInput {
        thread_id,
        terminal_id,
        supports_snapshot_sequence_state,
    })
}

pub fn decode_write_input(value: Option<&Value>) -> Result<WriteInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.write payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let data = obj
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| TerminalError::Defect("terminal.write data must be a string".into()))?
        .to_owned();
    if data.encode_utf16().count() > WRITE_MAX_UNITS {
        return Err(TerminalError::Defect(
            "terminal.write data exceeds maximum length".into(),
        ));
    }
    let bracketed_paste = decode_phase(obj.get("bracketedPaste"), "bracketedPaste")?;
    let plain_write = decode_phase(obj.get("plainWrite"), "plainWrite")?;
    if (plain_write == Some(WritePhase::Abort)) != data.is_empty() {
        return Err(TerminalError::Defect(
            "terminal.write plainWrite abort must match empty data".into(),
        ));
    }
    let binary = obj.get("binary").and_then(Value::as_bool).unwrap_or(false);
    let reply = obj.get("reply").and_then(Value::as_bool).unwrap_or(false);
    let expected_pid = match obj.get("expectedPid") {
        None => None,
        Some(v) => {
            let n = v
                .as_u64()
                .filter(|&n| n > 0 && n <= u64::from(u32::MAX))
                .ok_or_else(|| TerminalError::Defect("expectedPid must be positive".into()))?;
            Some(n as u32)
        }
    };
    Ok(WriteInput {
        thread_id,
        terminal_id,
        data,
        bracketed_paste,
        plain_write,
        binary,
        reply,
        expected_pid,
    })
}

pub fn decode_resize_input(value: Option<&Value>) -> Result<ResizeInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.resize payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = trimmed_id(obj.get("terminalId"), "terminalId")?;
    let cols = optional_range(obj.get("cols"), 1, MAX_COLS, "cols")?
        .ok_or_else(|| TerminalError::Defect("terminal.resize cols is required".into()))?;
    let rows = optional_range(obj.get("rows"), 1, MAX_ROWS, "rows")?
        .ok_or_else(|| TerminalError::Defect("terminal.resize rows is required".into()))?;
    Ok(ResizeInput {
        thread_id,
        terminal_id,
        cols,
        rows,
    })
}

pub fn decode_clear_input(value: Option<&Value>) -> Result<ClearInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.clear payload must be an object".into()))?;
    Ok(ClearInput {
        thread_id: trimmed_non_empty(obj.get("threadId"), "threadId")?,
        terminal_id: trimmed_id(obj.get("terminalId"), "terminalId")?,
    })
}

pub fn decode_close_input(value: Option<&Value>) -> Result<CloseInput, TerminalError> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or_else(|| TerminalError::Defect("terminal.close payload must be an object".into()))?;
    let thread_id = trimmed_non_empty(obj.get("threadId"), "threadId")?;
    let terminal_id = match obj.get("terminalId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(trimmed_id(Some(v), "terminalId")?),
    };
    let delete_history = obj
        .get("deleteHistory")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(CloseInput {
        thread_id,
        terminal_id,
        delete_history,
    })
}

pub(super) fn decode_phase(
    value: Option<&Value>,
    field: &str,
) -> Result<Option<WritePhase>, TerminalError> {
    let Some(val) = value else {
        return Ok(None);
    };
    match val.as_str() {
        Some("start") => Ok(Some(WritePhase::Start)),
        Some("continue") => Ok(Some(WritePhase::Continue)),
        Some("end") => Ok(Some(WritePhase::End)),
        Some("abort") => Ok(Some(WritePhase::Abort)),
        _ => Err(TerminalError::Defect(format!("invalid {field}"))),
    }
}

pub(super) fn trimmed_non_empty(
    value: Option<&Value>,
    field: &str,
) -> Result<String, TerminalError> {
    let raw = value
        .and_then(Value::as_str)
        .ok_or_else(|| TerminalError::Defect(format!("{field} must be a string")))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TerminalError::Defect(format!("{field} must not be empty")));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn trimmed_id(value: Option<&Value>, field: &str) -> Result<String, TerminalError> {
    let id = trimmed_non_empty(value, field)?;
    if id.encode_utf16().count() > MAX_TERMINAL_ID_UNITS {
        return Err(TerminalError::Defect(format!(
            "{field} exceeds maximum length"
        )));
    }
    Ok(id)
}

pub(super) fn optional_trimmed(
    value: Option<&Value>,
    field: &str,
) -> Result<Option<String>, TerminalError> {
    match value {
        None => Ok(None),
        Some(v) => trimmed_non_empty(Some(v), field).map(Some),
    }
}

pub(super) fn optional_trimmed_nullable(
    value: Option<&Value>,
    field: &str,
) -> Result<Option<String>, TerminalError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => trimmed_non_empty(Some(v), field).map(Some),
    }
}

pub(super) fn optional_range(
    value: Option<&Value>,
    min: u16,
    max: u16,
    field: &str,
) -> Result<Option<u16>, TerminalError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let n = val
        .as_u64()
        .filter(|&n| n >= u64::from(min) && n <= u64::from(max))
        .ok_or_else(|| TerminalError::Defect(format!("{field} out of range")))?;
    Ok(Some(n as u16))
}

pub(super) fn optional_env(
    value: Option<&Value>,
) -> Result<Option<BTreeMap<String, String>>, TerminalError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let obj = val
        .as_object()
        .ok_or_else(|| TerminalError::Defect("env must be an object".into()))?;
    if obj.len() > MAX_ENV_PROPS {
        return Err(TerminalError::Defect("env has too many properties".into()));
    }
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        if !is_valid_env_key(k) {
            return Err(TerminalError::Defect(format!("invalid env key {k}")));
        }
        let s = v
            .as_str()
            .ok_or_else(|| TerminalError::Defect("env value must be string".into()))?;
        if s.encode_utf16().count() > MAX_ENV_VALUE_UNITS {
            return Err(TerminalError::Defect(
                "env value exceeds maximum length".into(),
            ));
        }
        map.insert(k.clone(), s.to_owned());
    }
    Ok(Some(map))
}
