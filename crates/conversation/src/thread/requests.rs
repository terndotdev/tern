//! What the provider waits on the user for: approvals and questions.

use tern_protocol::thread::RuntimeRequest;

use super::*;
use crate::own_tools;

impl Thread {
    /// The requests of the approvals the provider waits on, oldest first.
    pub(crate) fn waiting_approvals(&self) -> impl Iterator<Item = &RuntimeRequest> {
        let requests = self.projection.iter();
        requests
            .flat_map(|projection| &projection.runtime_requests)
            .filter(|request| request.status == RuntimeRequestStatus::Pending)
            // Questions take answers, not a decision, and the other two are
            // handled without the user.
            .filter(|request| {
                !matches!(
                    request.kind,
                    RuntimeRequestKind::UserInput
                        | RuntimeRequestKind::AuthRefresh
                        | RuntimeRequestKind::DynamicToolCall
                )
            })
    }

    /// The approvals the provider waits on, oldest first. A request that
    /// brings no choices of its own gets the usual ones, labeled in `locale`.
    ///
    /// Ported from `derivePendingThreadRequests` in
    /// `upstream/packages/client-runtime/src/state/threadRequests.ts`.
    pub fn pending_approvals(&self, locale: Locale) -> Vec<PendingApproval<'_>> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        self.waiting_approvals()
            .map(|request| {
                // The item says what the request is about. Without it the
                // request still waits, so it is still offered.
                let item =
                    projection
                        .turn_items
                        .iter()
                        .rev()
                        .find_map(|item| match &item.content {
                            TurnItemContent::ApprovalRequest {
                                request_id,
                                tool_name,
                                prompt,
                                reason,
                                options,
                                ..
                            } if request_id == &request.id => {
                                Some((&item.id, tool_name, prompt, reason, options))
                            }
                            _ => None,
                        });
                let (item, tool, prompt, reason, options) = match item {
                    Some((id, tool, prompt, reason, options)) => {
                        (Some(id), tool, prompt, reason, options)
                    }
                    None => (None, &None, &None, &None, &None),
                };
                let own = tool
                    .as_deref()
                    .and_then(|tool| own_tools::approval(tool, locale == Locale::Korean));
                let options = match options {
                    // A decision this client does not know cannot be sent.
                    Some(options) => options
                        .iter()
                        .filter(|option| option.decision != ApprovalDecision::Unknown)
                        .cloned()
                        .collect(),
                    None => PendingApproval::default_options(locale),
                };
                PendingApproval {
                    request_id: &request.id,
                    item,
                    kind: request.kind,
                    prompt: own.or(prompt.as_deref().filter(|prompt| !prompt.is_empty())),
                    server: own.map(|_| own_tools::SERVER),
                    // The agent's reason to ask about tern's own tool may
                    // name it as the wire does, which says nothing more.
                    reason: reason.as_deref().filter(|reason| {
                        !reason.is_empty()
                            && (own.is_none() || !own_tools::names_wire_server(reason))
                    }),
                    options,
                    can_respond: request.response_capability.kind == ResponseCapabilityKind::Live,
                }
            })
            .collect()
    }

    /// The questions the provider waits on answers to, oldest first. A request
    /// whose item has not arrived has no questions to show yet, so it is left
    /// out.
    ///
    /// Ported from `derivePendingThreadRequests` in
    /// `upstream/packages/client-runtime/src/state/threadRequests.ts`.
    pub fn pending_questions(&self) -> Vec<PendingQuestions<'_>> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        projection
            .runtime_requests
            .iter()
            .filter(|request| {
                request.status == RuntimeRequestStatus::Pending
                    && request.kind == RuntimeRequestKind::UserInput
            })
            .filter_map(|request| {
                let questions = projection
                    .turn_items
                    .iter()
                    .rev()
                    .find_map(|item| match &item.content {
                        TurnItemContent::UserInputRequest {
                            request_id,
                            questions,
                        } if request_id == &request.id => Some(questions),
                        _ => None,
                    })?;
                Some(PendingQuestions {
                    request_id: &request.id,
                    questions,
                    can_respond: request.response_capability.kind
                        != ResponseCapabilityKind::NotResumable,
                })
            })
            .collect()
    }
}
