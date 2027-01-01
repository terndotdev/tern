//! What goes with a message as the backend sends it: its attachments, each
//! with the record of its chip in the text, which names the stored
//! attachment once the server stored it.
//!
//! The composer makes them (`tern_composer::composer_attachments`) and the
//! backend stores them before it sends the message.

use std::sync::Arc;

use serde_json::Value;
use tern_protocol::attachments::Attachment;
use tern_protocol::command::ContextRecord;

/// An attachment as it goes with a message.
#[derive(Debug, Clone, PartialEq)]
pub struct Outgoing {
    pub attachment: Arc<Attachment>,
    /// The record of its chip, when the text has one, short of the id the
    /// server gives the stored attachment.
    pub chip: Option<ChipRecord>,
}

/// The record of an attachment's chip, short of the id the server gives the
/// stored attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipRecord {
    /// Whether it goes as an image, or as a file.
    pub image: bool,
    pub context_id: String,
    pub label: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

impl ChipRecord {
    /// The record, naming the attachment by `attachment_id`.
    pub fn record(self, attachment_id: String) -> ContextRecord {
        let Self {
            image,
            context_id,
            label,
            name,
            mime_type,
            size_bytes,
        } = self;
        if image {
            ContextRecord::Image {
                version: 1,
                context_id,
                label,
                attachment_id,
                name,
                mime_type,
                size_bytes,
            }
        } else {
            ContextRecord::File {
                version: 1,
                context_id,
                label,
                attachment_id,
                name,
                mime_type,
                size_bytes,
            }
        }
    }
}

/// The records of what the chips of a message name, once the server stored
/// its attachments. `stored` is in the order of `chips`, which is the order
/// the attachments went in.
pub fn context_records(chips: Vec<Option<ChipRecord>>, stored: &[Value]) -> Vec<ContextRecord> {
    chips
        .into_iter()
        .zip(stored)
        .filter_map(|(chip, stored)| {
            let id = stored.get("id")?.as_str()?;
            Some(chip?.record(id.to_owned()))
        })
        .collect()
}
