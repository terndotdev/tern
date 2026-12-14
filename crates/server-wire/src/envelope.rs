//! Reads just enough of the Effect RPC envelope on `/ws` to route and log
//! each message, without decoding payloads, and writes the messages the
//! server answers with as upstream encodes them.
//!
//! A WebSocket text message holds one JSON-encoded message or a JSON array of
//! them (`crates/protocol/src/rpc.rs` has the full types).

use std::borrow::Cow;
use std::fmt;

use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// A request id exactly as the client wrote it, quotes included: `"1"` or
/// `1`. Upstream echoes an id in the form it arrived, so the server keys
/// requests by that text and answers with it.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct RequestKey(Box<RawValue>);

impl PartialEq for RequestKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.get() == other.0.get()
    }
}

impl Eq for RequestKey {}

impl Hash for RequestKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.get().hash(state);
    }
}

impl fmt::Display for RequestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.get())
    }
}

/// One message of a frame: its kind, the request it belongs to, and its text.
#[derive(Debug)]
pub struct Message<'a> {
    pub raw: &'a RawValue,
    /// `_tag`, such as `Request`, `Ack`, `Exit` or `Pong`.
    pub kind: Cow<'a, str>,
    /// `id` on a `Request`, `requestId` on the messages that refer to one.
    pub id: Option<RequestKey>,
    /// The method a `Request` calls.
    pub method: Option<Cow<'a, str>>,
    /// How an `Exit` ended: `Success` or `Failure`.
    pub exit: Option<Cow<'a, str>>,
    /// What a `Request` passes to its method.
    pub payload: Option<&'a RawValue>,
}

impl Message<'_> {
    pub fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }
}

#[derive(Deserialize)]
struct Peek<'a> {
    #[serde(rename = "_tag", borrow)]
    kind: Cow<'a, str>,
    #[serde(default)]
    id: Option<RequestKey>,
    #[serde(default, rename = "requestId")]
    request_id: Option<RequestKey>,
    #[serde(default, rename = "tag", borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    exit: Option<ExitPeek<'a>>,
    #[serde(default, borrow)]
    payload: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct ExitPeek<'a> {
    #[serde(rename = "_tag", borrow)]
    kind: Cow<'a, str>,
}

/// Splits a text frame into its messages. `None` when it is not an envelope
/// at all.
pub fn read_frame(text: &str) -> Option<Vec<Message<'_>>> {
    let raws: Vec<&RawValue> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).ok()?
    } else {
        vec![serde_json::from_str(text).ok()?]
    };
    raws.into_iter()
        .map(|raw| {
            let peek: Peek = serde_json::from_str(raw.get()).ok()?;
            Some(Message {
                raw,
                kind: peek.kind,
                id: peek.id.or(peek.request_id),
                method: peek.method,
                exit: peek.exit.map(|exit| exit.kind),
                payload: peek.payload,
            })
        })
        .collect()
}

#[derive(Serialize)]
#[serde(tag = "_tag", rename_all_fields = "camelCase")]
enum Frame<'a> {
    Exit {
        request_id: &'a RawValue,
        exit: Exit<'a>,
    },
    Chunk {
        request_id: &'a RawValue,
        values: &'a [Value],
    },
}

#[derive(Serialize)]
#[serde(tag = "_tag")]
enum Exit<'a> {
    Success { value: &'a Value },
    Failure { cause: [Cause<'a>; 1] },
}

#[derive(Serialize)]
#[serde(tag = "_tag", rename_all_fields = "camelCase")]
enum Cause<'a> {
    Fail { error: &'a Value },
    Interrupt { fiber_id: u32 },
    Die { defect: &'a str },
}

impl Frame<'_> {
    fn encode(self) -> String {
        #[expect(
            clippy::expect_used,
            reason = "Frame contains only validated raw JSON, JSON values, strings and u32s, written to memory"
        )]
        let text = serde_json::to_string(&self).expect("a JSON-only frame encodes");
        text
    }
}

/// The `Exit` that ends a request with a value.
pub fn success_exit(id: &RequestKey, value: &Value) -> String {
    Frame::Exit {
        request_id: &id.0,
        exit: Exit::Success { value },
    }
    .encode()
}

fn failure(id: &RequestKey, cause: Cause<'_>) -> String {
    Frame::Exit {
        request_id: &id.0,
        exit: Exit::Failure { cause: [cause] },
    }
    .encode()
}

/// The `Exit` that ends a request with a typed error.
pub fn failure_exit(id: &RequestKey, error: &Value) -> String {
    failure(id, Cause::Fail { error })
}

/// The `Exit` that ends an interrupted request.
pub fn interrupt_exit(id: &RequestKey) -> String {
    // Effect requires a number here. Upstream sends the interrupted
    // fiber's id, which no client reads.
    failure(id, Cause::Interrupt { fiber_id: 0 })
}

/// The `Exit` for a defect, such as an unknown request tag.
pub fn defect_exit(id: &RequestKey, defect: &str) -> String {
    failure(id, Cause::Die { defect })
}

/// A `Chunk` of a stream's values.
pub fn chunk(id: &RequestKey, values: &[Value]) -> String {
    Frame::Chunk {
        request_id: &id.0,
        values,
    }
    .encode()
}

/// The answer to a `Ping`.
pub const PONG: &str = r#"{"_tag":"Pong"}"#;

#[cfg(test)]
mod tests {
    use super::*;

    const RECORDED: &str = include_str!("../../protocol/tests/fixtures/rpc-envelope.jsonl");

    /// Frames recorded from a real upstream server, in order, with who sent each.
    fn recorded() -> Vec<(String, String)> {
        RECORDED
            .lines()
            .map(|line| {
                let line: serde_json::Value = serde_json::from_str(line).unwrap();
                (
                    line["dir"].as_str().unwrap().to_owned(),
                    line["frame"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn frames(dir: &str) -> Vec<String> {
        recorded()
            .into_iter()
            .filter(|(from, _)| from == dir)
            .map(|(_, frame)| frame)
            .collect()
    }

    #[test]
    fn request_keys_compare_and_echo_the_original_json() {
        let mut keys = std::collections::HashSet::new();
        for raw in [r#""1""#, "1", r#""\u0031""#, "1.0", "1e0"] {
            let frame = format!(r#"{{"_tag":"Request","id":{raw}}}"#);
            let id = read_frame(&frame).unwrap().pop().unwrap().id.unwrap();
            assert_eq!(id.to_string(), raw);
            assert!(keys.insert(id.clone()));
            assert!(keys.contains(&serde_json::from_str::<RequestKey>(raw).unwrap()));
            assert_eq!(
                success_exit(&id, &Value::Null),
                format!(
                    r#"{{"_tag":"Exit","requestId":{raw},"exit":{{"_tag":"Success","value":null}}}}"#
                )
            );
            assert_eq!(
                chunk(&id, &[Value::Bool(true)]),
                format!(r#"{{"_tag":"Chunk","requestId":{raw},"values":[true]}}"#)
            );
        }
        assert!(serde_json::from_str::<RequestKey>("invalid").is_err());
        assert!(read_frame(r#"{"_tag":"Request","id":invalid}"#).is_none());
    }

    #[test]
    fn failures_keep_the_single_cause_and_field_order() {
        let id = serde_json::from_str("2").unwrap();
        assert_eq!(
            failure_exit(&id, &serde_json::json!({"why": "busy"})),
            r#"{"_tag":"Exit","requestId":2,"exit":{"_tag":"Failure","cause":[{"_tag":"Fail","error":{"why":"busy"}}]}}"#
        );
        assert_eq!(
            interrupt_exit(&id),
            r#"{"_tag":"Exit","requestId":2,"exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt","fiberId":0}]}}"#
        );
        assert_eq!(
            defect_exit(&id, "unknown"),
            r#"{"_tag":"Exit","requestId":2,"exit":{"_tag":"Failure","cause":[{"_tag":"Die","defect":"unknown"}]}}"#
        );
    }

    #[test]
    fn reads_each_client_message_with_its_method_and_id() {
        let read: Vec<(String, Option<String>, Option<String>)> = frames("client")
            .iter()
            .flat_map(|frame| {
                read_frame(frame)
                    .unwrap()
                    .into_iter()
                    .map(|message| {
                        (
                            message.kind.into_owned(),
                            message.id.map(|id| id.to_string()),
                            message.method.map(Cow::into_owned),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let request = |id: &str, method: &str| {
            (
                "Request".to_owned(),
                Some(id.to_owned()),
                Some(method.to_owned()),
            )
        };
        assert_eq!(
            read,
            vec![
                request(r#""1""#, "server.probe"),
                request("2", "server.probe"),
                ("Ping".to_owned(), None, None),
                request(r#""3""#, "orchestration.subscribeShell"),
                ("Interrupt".to_owned(), Some(r#""3""#.to_owned()), None),
                request(r#""4""#, "server.probe"),
                request(r#""5""#, "no.such.method"),
            ]
        );
    }

    #[test]
    fn exits_carry_the_id_as_the_client_wrote_it() {
        let requests: Vec<RequestKey> = frames("client")
            .iter()
            .flat_map(|frame| read_frame(frame).unwrap())
            .filter(|message| message.is("Request"))
            .map(|message| message.id.unwrap())
            .collect();
        let exits: Vec<(RequestKey, String)> = frames("server")
            .iter()
            .flat_map(|frame| read_frame(frame).unwrap())
            .filter(|message| message.is("Exit"))
            .map(|message| (message.id.unwrap(), message.exit.unwrap().into_owned()))
            .collect();
        assert_eq!(
            exits.iter().map(|(id, _)| id).collect::<Vec<_>>(),
            requests.iter().collect::<Vec<_>>(),
        );
        assert_eq!(
            exits
                .iter()
                .map(|(_, exit)| exit.as_str())
                .collect::<Vec<_>>(),
            ["Success", "Success", "Failure", "Success", "Failure"],
        );
    }

    /// The recorded upstream `Exit` for request `id`, with `serverTime` and
    /// `fiberId` blanked, which differ on every run.
    fn recorded_exit(id: &str) -> serde_json::Value {
        let mut exit = frames("server")
            .iter()
            .flat_map(|frame| read_frame(frame).unwrap())
            .find(|message| {
                message.is("Exit") && message.id.as_ref().is_some_and(|key| key.0.get() == id)
            })
            .map(|message| serde_json::from_str::<serde_json::Value>(message.raw.get()).unwrap())
            .unwrap();
        if let Some(time) = exit.pointer_mut("/exit/value/serverTime") {
            *time = serde_json::Value::Null;
        }
        if let Some(fiber) = exit.pointer_mut("/exit/cause/0/fiberId") {
            *fiber = serde_json::Value::Null;
        }
        exit
    }

    fn blanked(exit: &str) -> serde_json::Value {
        let mut exit: serde_json::Value = serde_json::from_str(exit).unwrap();
        if let Some(fiber) = exit.pointer_mut("/exit/cause/0/fiberId") {
            *fiber = serde_json::Value::Null;
        }
        exit
    }

    #[test]
    fn rust_answers_read_as_upstream_writes_them() {
        let value = serde_json::json!({ "serverTime": null });
        for id in [r#""1""#, "2"] {
            let key = serde_json::from_str(id).unwrap();
            assert_eq!(blanked(&success_exit(&key, &value)), recorded_exit(id));
        }
        let interrupted = serde_json::from_str(r#""3""#).unwrap();
        assert_eq!(
            blanked(&interrupt_exit(&interrupted)),
            recorded_exit(r#""3""#)
        );
    }

    #[test]
    fn text_that_is_not_an_envelope_is_not_read() {
        assert!(read_frame("not json").is_none());
        assert!(read_frame(r#"{"id":1}"#).is_none());
        assert!(read_frame(r#"[{"_tag":"Ping"},3]"#).is_none());
    }
}
