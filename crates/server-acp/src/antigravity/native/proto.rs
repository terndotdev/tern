//! The protobuf fields of agy's session steps this reader decodes (`protoFields` and the step
//! decoders of upstream's `AntigravityChildWork.ts`). Field numbers are the runtime's trajectory
//! protos' (`exa.cortex_pb`).

use super::is_native_id;
use super::launches::ChildLaunch;

const STEP_METADATA: u64 = 5;
const METADATA_TOOL_CALL: u64 = 4;
const STEP_PLANNER_RESPONSE: u64 = 20;
const PLANNER_TOOL_CALLS: u64 = 7;
const STEP_INVOKE_SUBAGENT: u64 = 143;
const INVOKE_SPECS: u64 = 9;
const INVOKE_RESULTS: u64 = 10;

/// A step this reader cannot decode: truncated, or with a wire type it does not know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtoError;

/// `protoFields`: the length-delimited fields of a message, in order; varints and fixed values
/// are skipped. The arithmetic is in `f64`, as JavaScript's numbers are.
pub fn proto_fields(bytes: &[u8]) -> Result<Vec<(u64, &[u8])>, ProtoError> {
    let mut fields = Vec::new();
    let mut offset = 0usize;
    let varint = |offset: &mut usize| -> Result<f64, ProtoError> {
        let mut value = 0f64;
        let mut shift = 0;
        while shift < 64 {
            let byte = *bytes.get(*offset).ok_or(ProtoError)?;
            *offset += 1;
            value += f64::from(byte & 0x7f) * 2f64.powi(shift);
            if byte < 0x80 {
                return Ok(value);
            }
            shift += 7;
        }
        Err(ProtoError)
    };
    while offset < bytes.len() {
        let key = varint(&mut offset)?;
        let wire = key % 8.0;
        let field = (key / 8.0).floor() as u64;
        if wire == 0.0 {
            varint(&mut offset)?;
        } else if wire == 1.0 {
            offset += 8;
        } else if wire == 5.0 {
            offset += 4;
        } else if wire == 2.0 {
            let length = varint(&mut offset)?;
            if offset as f64 + length > bytes.len() as f64 {
                return Err(ProtoError);
            }
            let end = offset + length as usize;
            fields.push((field, &bytes[offset..end]));
            offset = end;
        } else {
            return Err(ProtoError);
        }
    }
    if offset > bytes.len() {
        return Err(ProtoError);
    }
    Ok(fields)
}

fn messages(bytes: &[u8], field: u64) -> Result<Vec<&[u8]>, ProtoError> {
    Ok(proto_fields(bytes)?
        .into_iter()
        .filter_map(|(number, value)| (number == field).then_some(value))
        .collect())
}

fn message(bytes: Option<&[u8]>, field: u64) -> Result<Option<&[u8]>, ProtoError> {
    match bytes {
        None => Ok(None),
        Some(bytes) => Ok(messages(bytes, field)?.into_iter().next()),
    }
}

/// A text field. The decoder is strict and keeps a leading byte order mark, since T3 stores
/// launch text with it.
fn text(bytes: Option<&[u8]>, field: u64) -> Result<Option<String>, ProtoError> {
    match message(bytes, field)? {
        None => Ok(None),
        Some(value) => std::str::from_utf8(value)
            .map(|text| Some(text.to_owned()))
            .map_err(|_| ProtoError),
    }
}

/// A child an `INVOKE_SUBAGENT` step launched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokeChild {
    pub conversation_id: String,
    /// The transcript the record names, as a `file:` URL; `None` when no record named one.
    pub log_uri: Option<String>,
}

/// What proves which children a subagent call launched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokeRecord {
    pub tool_call_id: Option<String>,
    pub launches: Vec<ChildLaunch>,
    pub children: Vec<InvokeChild>,
}

/// `decodeInvokeRecord`: an `INVOKE_SUBAGENT` step's record; `None` for another step, a child
/// whose id cannot name a path, or a step this reader cannot decode, so it never counts as proof.
pub fn decode_invoke_record(payload: &[u8]) -> Option<InvokeRecord> {
    let decode = || -> Result<Option<InvokeRecord>, ProtoError> {
        let Some(invoke) = message(Some(payload), STEP_INVOKE_SUBAGENT)? else {
            return Ok(None);
        };
        let mut children = Vec::new();
        for result in messages(invoke, INVOKE_RESULTS)? {
            children.push(InvokeChild {
                conversation_id: text(Some(result), 1)?.unwrap_or_default(),
                // A record without a log URI names `""`, which no transcript read accepts.
                log_uri: Some(text(Some(result), 2)?.unwrap_or_default()),
            });
        }
        if !children
            .iter()
            .all(|child| is_native_id(&child.conversation_id))
        {
            return Ok(None);
        }
        let metadata = message(Some(payload), STEP_METADATA)?;
        let tool_call_id = text(message(metadata, METADATA_TOOL_CALL)?, 1)?;
        let mut launches = Vec::new();
        for spec in messages(invoke, INVOKE_SPECS)? {
            launches.push(ChildLaunch {
                role: text(Some(spec), 2)?.unwrap_or_default(),
                prompt: text(Some(spec), 3)?.unwrap_or_default(),
            });
        }
        Ok(Some(InvokeRecord {
            tool_call_id,
            launches,
            children,
        }))
    };
    decode().ok().flatten()
}

/// `plannerInvokeCallIds`: the ids of a planner step's `invoke_subagent` calls; `None` when the
/// step cannot be decoded.
pub fn planner_invoke_call_ids(payload: &[u8]) -> Option<Vec<String>> {
    let decode = || -> Result<Vec<String>, ProtoError> {
        let Some(planner) = message(Some(payload), STEP_PLANNER_RESPONSE)? else {
            return Ok(Vec::new());
        };
        let mut ids = Vec::new();
        for call in messages(planner, PLANNER_TOOL_CALLS)? {
            let id = text(Some(call), 1)?;
            if text(Some(call), 2)?.as_deref() == Some("invoke_subagent")
                && let Some(id) = id
            {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    decode().ok()
}
