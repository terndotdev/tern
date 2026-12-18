//! The snapshot item `subscribeThread` sends (`ThreadStream.ts`): the projection as the wire
//! carries it (`projectThreadProjectionForWire`), cut to its recent window for a bounded
//! snapshot by `tern-server-projection-model`'s `bounded`.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::js;
use super::projection::{Projection, Record, Snapshot};
use super::wire;

pub use tern_server_projection_model::bounded::{build, projection_value, row_bytes};

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// `projectThreadProjectionForWire`. Items shared by `turnItems` and `visibleTurnItems` are
/// projected once.
pub fn project_for_wire(mut projection: Projection) -> Projection {
    let mut projected: HashMap<(String, String), Arc<Record>> = HashMap::new();
    let mut project = |item: &Arc<Record>| {
        let key = (
            text(item, "threadId").unwrap_or_default().to_owned(),
            text(item, "id").unwrap_or_default().to_owned(),
        );
        projected
            .entry(key)
            .or_insert_with(|| Arc::new(wire::project_turn_item((**item).clone())))
            .clone()
    };
    for checkpoint in &mut projection.checkpoints {
        wire::cap_checkpoint(checkpoint);
    }
    projection.context_handoffs = projection
        .context_handoffs
        .into_iter()
        .map(wire::project_context_handoff)
        .collect();
    projection.turn_items = projection.turn_items.iter().map(&mut project).collect();
    for row in &mut projection.visible_turn_items {
        row.item = project(&row.item);
    }
    projection
}

/// The snapshot item for a bounded snapshot (`buildBoundedThreadStreamSnapshot`).
pub fn bounded_item(snapshot: Snapshot) -> Value {
    let projection = project_for_wire(snapshot.projection);
    let bounded = build(projection, snapshot.sequence);
    let mut item = Map::new();
    item.insert("kind".into(), "snapshot".into());
    item.insert("snapshotSequence".into(), snapshot.sequence.into());
    item.insert("projection".into(), projection_value(&bounded.projection));
    item.insert(
        "historyCursor".into(),
        bounded.history_cursor.map_or(Value::Null, Value::String),
    );
    item.insert("hasMoreHistory".into(), bounded.has_more_history.into());
    item.insert(
        "latestLocalTurnOrdinal".into(),
        bounded
            .latest_local_turn_ordinal
            .map_or(Value::Null, Value::from),
    );
    let mut item = Value::Object(item);
    js::to_wire(&mut item);
    item
}

/// The snapshot item for a whole snapshot.
pub fn whole_item(snapshot: Snapshot) -> Value {
    let projection = project_for_wire(snapshot.projection);
    let mut item = json!({
        "kind": "snapshot",
        "snapshotSequence": snapshot.sequence,
        "projection": projection_value(&projection),
    });
    js::to_wire(&mut item);
    item
}
