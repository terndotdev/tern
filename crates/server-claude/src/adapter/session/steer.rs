//! Steering (`steerTurn`): a message sent while the turn runs goes to Claude as the next prompt
//! of its native turn, and the run's `steer.updated` follows it from pending to read, or to
//! cancelled when Claude never reads it.
//!
//! A selection sent with a steer applies to the running turn when the live query can switch to
//! it. Moving foreground subagents to the background, so a steer does not wait for them, comes
//! with a later step.

use serde_json::{Value, json};
use tern_server_provider::AdapterError;
use tern_server_provider::adapter_error::{self, Tagged};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::model_options::ModelSelection;

use super::Session;
use super::echo::prompt_lifecycle;
use super::finalize::TurnEnd;
use super::prompt;
use super::state::{ActiveTurn, LiveQuery, PendingSteer, State};
use crate::adapter::attachments;
use crate::adapter::instance::DRIVER;
use crate::adapter::result::{self, join_fallback_text};
use crate::model;
use crate::usage::tokens;

impl Session {
    /// `emitSteerStatus`.
    pub(crate) fn emit_steer_status(&self, turn: &ActiveTurn, message_id: &str, status: &str) {
        self.emit(ProviderEvent::SteerUpdated {
            driver: DRIVER.into(),
            thread_id: turn.thread_id().to_owned(),
            run_id: turn.run_id().as_str().unwrap_or_default().to_owned(),
            message_id: message_id.to_owned(),
            status: status.to_owned(),
        });
    }

    /// `absorbHeldResult`: a held result's text and usage join the turn once another result
    /// settles it.
    pub(crate) fn absorb_held_result(turn: &mut ActiveTurn) {
        let Some((held, growth)) = turn.held_result.take() else {
            return;
        };
        let assistant = &mut turn.assistant;
        if !assistant.fallback_text.is_empty() {
            assistant.earlier_fallback_text =
                join_fallback_text(&assistant.earlier_fallback_text, &assistant.fallback_text);
            assistant.fallback_text.clear();
        }
        turn.steered_segment_usage.push(held["usage"].clone());
        turn.steered_ledger_usage = tokens::add_ledger_usage(turn.steered_ledger_usage, growth);
    }

    /// `markSteersAccepted`: Claude started a steer, or dropped one before reading it.
    pub(crate) fn mark_steers_accepted(&self, state: &mut State, message: &Value) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        // Completed alone does not prove acceptance: Claude also completes prompts it never
        // started.
        let lifecycle = prompt_lifecycle(message);
        let accepted: Vec<String> = match lifecycle {
            None => result::echoed_prompt_uuids(message),
            Some((uuid, "started")) => vec![uuid.to_owned()],
            Some(_) => Vec::new(),
        };
        for uuid in accepted {
            let Some(index) = turn.pending_steers.iter().position(|(id, _)| *id == uuid) else {
                continue;
            };
            let (_, steer) = turn.pending_steers.remove(index);
            // Claude now answers this steer, and that answer's result ends the turn.
            Self::absorb_held_result(turn);
            self.emit_steer_status(turn, &steer.message_id, "completed");
        }
        // Claude removed the steer before reading it. Its item stays pending, so the orchestrator
        // sends it as the next turn once this run ends.
        let Some((uuid, "cancelled" | "discarded" | "refused")) = lifecycle else {
            return;
        };
        let Some(index) = turn.pending_steers.iter().position(|(id, _)| id == uuid) else {
            return;
        };
        let (_, dropped) = turn.pending_steers.remove(index);
        // The follow-up turn sends the same files and notes again.
        if dropped.app_context_offered.is_some()
            && turn.app_context_offered == dropped.app_context_offered
        {
            turn.app_context_offered = dropped.app_context_before;
        }
        let native_thread_id = turn.native_thread_id.clone();
        if let Some(budget) = state.attachment_budgets.get_mut(&native_thread_id) {
            budget.refund(dropped.reserved);
        }
        self.persist_budget(state, &native_thread_id);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if turn.pending_steers.is_empty()
            && let Some((held, growth)) = turn.held_result.take()
        {
            self.finalize_turn(state, TurnEnd::Completed, None, Some(&held), growth);
        }
    }

    /// `steerTurn`: the message joins the running turn as Claude's next prompt, with its files
    /// and the app notes Claude has not seen.
    pub(crate) async fn steer_turn(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_thread_id = input["providerThread"]["id"].as_str().unwrap_or_default();
        let provider_turn_id = input["providerTurnId"].as_str().unwrap_or_default();
        let fail = |cause: Tagged| {
            adapter_error::steer_run(DRIVER, provider_thread_id, provider_turn_id, &cause)
                .into_adapter_error()
        };
        let protocol = |detail: String| fail(adapter_error::protocol(DRIVER, detail));
        self.host
            .reload_model_catalog(&self.instance().instance_id)
            .await;
        let catalog = self.host.model_catalog(&self.instance().instance_id);
        let steer_selection =
            serde_json::from_value::<ModelSelection>(input["modelSelection"].clone())
                .ok()
                .map(|selection| model::compile(&selection, &catalog));
        let app_context: Vec<Value> = input["appContext"].as_array().cloned().unwrap_or_default();
        // A selection sent with the steer applies to the running turn when the live query can
        // switch to it, unless a model change would carry it into another permission mode.
        let (live_change, native_thread_id, cwd, effort, unseen) = {
            let mut state = self.lock();
            let (live, turn) =
                steer_target(&mut state, provider_thread_id, provider_turn_id).map_err(protocol)?;
            let live_selection = steer_selection.as_ref().filter(|next| {
                live.selection.as_ref().is_some_and(|current| {
                    live.query_identity != next.query_identity
                        && current.can_apply_live(next)
                        && (current.api_model_id == next.api_model_id
                            || live.opened_permission_mode == turn.permission_mode)
                })
            });
            let effort = match live_selection {
                Some(selection) => selection.prompt_effort.clone(),
                None => serde_json::from_value(turn.input["modelSelection"].clone())
                    .ok()
                    .and_then(|selection| model::compile(&selection, &catalog).prompt_effort),
            };
            let live_change =
                live_selection.map(|next| (live.number, live.control.clone(), next.clone()));
            let native_thread_id = turn.native_thread_id.clone();
            let cwd = turn.input["runtimePolicy"]["cwd"]
                .as_str()
                .map(str::to_owned);
            // Notes this turn's prompt or an earlier steer carried are not sent again.
            let seen = turn
                .app_context_offered
                .clone()
                .or_else(|| state.delivered_app_context.get(&native_thread_id).cloned());
            let unseen = attachments::unseen_app_context(&app_context, seen.as_ref());
            (live_change, native_thread_id, cwd, effort, unseen)
        };
        let text = input["message"]["text"].as_str().unwrap_or_default();
        // Claude echoes this uuid once it takes the steer.
        let uuid = uuid::Uuid::new_v4().to_string();
        let prompt_text = prompt::with_effort_prefix(text, effort.as_deref());
        let built = self
            .build_prompt(prompt::Request {
                native_thread_id: &native_thread_id,
                text: &prompt_text,
                attachments: input["message"]["attachments"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                cwd: cwd.as_deref(),
                mentions_from: 0,
                // "now" would cancel the calls in flight and report them as a user refusal.
                priority: Some("next"),
                uuid: &uuid,
                app_context: unseen,
            })
            .await
            .map_err(|error| fail(*error))?;
        // Released when the steer never reaches Claude, and recorded on the thread either way.
        let mut hold = prompt::Hold::new(self, &native_thread_id, built.reserved);
        if let Some((number, control, next)) = live_change {
            self.apply_selection_live(number, &control, next)
                .await
                .map_err(|error| {
                    protocol(format!("Claude did not take the model change: {error}"))
                })?;
        }
        let offered = built
            .app_context_sent
            .then(|| attachments::app_context_digests(&app_context));
        let control = {
            let mut state = self.lock();
            // The turn can end while the change is answered; a steer sent then would start a
            // turn the orchestrator never asked for, so it fails and the orchestrator sends it as
            // the next turn.
            let (live, turn) =
                steer_target(&mut state, provider_thread_id, provider_turn_id).map_err(protocol)?;
            let (control, number) = (live.control.clone(), live.number);
            let message_id = input["message"]["messageId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            // Registered before the send: Claude can start the steer and end the turn first.
            turn.steer_uuids.insert(uuid.clone());
            turn.pending_steers.push((
                uuid.clone(),
                PendingSteer {
                    message_id: message_id.clone(),
                    text: text.to_owned(),
                    query: number,
                    reserved: hold.reserved(),
                    app_context_offered: offered.clone(),
                    app_context_before: turn.app_context_offered.clone(),
                },
            ));
            turn.steered = true;
            self.emit_steer_status(turn, &message_id, "pending");
            // Counted as the steer is handed over (`commitOffer`): Claude can read it and end
            // the turn before the send returns.
            if let Some(offered) = offered {
                turn.app_context_offered = Some(offered);
            }
            hold.delivered(&mut state);
            // Before any frame Claude sends back, as upstream's scope close records it.
            hold.record(&state);
            control
        };
        if let Err(error) = control.input(built.message).await {
            let mut state = self.lock();
            // Claude never saw it, so nothing refunded it yet.
            hold.taken_back(&mut state);
            if let Some(turn) = state.active_turn.as_mut()
                && let Some(index) = turn.pending_steers.iter().position(|(id, _)| *id == uuid)
            {
                let (_, steer) = turn.pending_steers.remove(index);
                if steer.app_context_offered.is_some()
                    && turn.app_context_offered == steer.app_context_offered
                {
                    turn.app_context_offered = steer.app_context_before;
                }
                self.emit_steer_status(turn, &steer.message_id, "completed");
            }
            return Err(protocol(format!("Claude did not take the steer: {error}")));
        }
        Ok(Value::Null)
    }

    /// What `finalizeActiveTurn` does with the steers Claude never read: a live Claude still
    /// runs one queued at a completed result, Stop drops them with a notice, and one whose
    /// query exited stays pending for the orchestrator to send as the next turn.
    pub(crate) fn settle_steers(
        &self,
        turn: &mut ActiveTurn,
        status: TurnEnd,
        live_query: Option<u64>,
        echoes_prompts: bool,
        completed_at: &str,
    ) {
        turn.steers_closed = true;
        let dropped = std::mem::take(&mut turn.pending_steers);
        for (_, steer) in &dropped {
            if status != TurnEnd::Interrupted && Some(steer.query) != live_query {
                continue;
            }
            let status = if status == TurnEnd::Completed {
                "completed"
            } else {
                "cancelled"
            };
            self.emit_steer_status(turn, &steer.message_id, status);
        }
        // Only a CLI proven to echo prompt uuids can leave a steer unconfirmed.
        if status != TurnEnd::Interrupted || !echoes_prompts {
            return;
        }
        for (uuid, steer) in dropped {
            let native_item_id = format!("unread-steer:{uuid}");
            let notice = format!(
                "Claude did not confirm reading your steer before Stop. It may not have been delivered. Resend it if needed: \"{}\"",
                steer.text
            );
            let ordinal = turn.item_ordinal(&native_item_id);
            self.emit_turn_item(tern_server_provider::schema::object(json!({
                "id": tern_server_provider::ids::provider_item(DRIVER, &native_item_id),
                "threadId": turn.thread_id(),
                "runId": turn.run_id(),
                "nodeId": turn.root_node_id(),
                "providerThreadId": turn.provider_thread_id(),
                "providerTurnId": turn.provider_turn_id,
                "nativeItemRef": super::text::native_ref(&native_item_id, "weak"),
                "parentItemId": null,
                "ordinal": ordinal,
                "type": "system_notice",
                "status": "completed",
                "title": "Steer delivery not confirmed",
                "message": notice,
                "startedAt": completed_at,
                "completedAt": completed_at,
                "updatedAt": completed_at,
            })));
        }
    }

    /// A reply, completed as the final answer of a native turn a steer continues (created when
    /// it started), or cut off by a steer (created when it was cut).
    pub(crate) fn publish_reply(
        &self,
        turn: &mut ActiveTurn,
        reply: &super::state::Reply,
        status: &str,
        completed_at: &str,
        final_answer: bool,
    ) {
        self.publish_assistant(
            turn,
            &reply.native_item_id,
            &reply.text,
            status,
            &reply.started_at,
            final_answer.then_some(reply.started_at.as_str()),
            completed_at,
            final_answer,
        );
    }
}

/// The live query and the turn a steer joins, or why it cannot: the turn may be another, or
/// ending.
fn steer_target<'a>(
    state: &'a mut State,
    provider_thread_id: &str,
    provider_turn_id: &str,
) -> Result<(&'a LiveQuery, &'a mut ActiveTurn), String> {
    let State {
        live, active_turn, ..
    } = state;
    let Some(live) = live.as_ref() else {
        return Err(format!(
            "Claude provider thread {provider_thread_id} has no live query."
        ));
    };
    let Some(turn) = active_turn
        .as_mut()
        .filter(|turn| turn.provider_turn_id == provider_turn_id)
    else {
        return Err(format!(
            "Claude provider turn {provider_turn_id} is not the active turn."
        ));
    };
    if turn.steers_closed || turn.query != live.number {
        return Err(format!(
            "Claude provider turn {provider_turn_id} ended before the steer was sent."
        ));
    }
    Ok((live, turn))
}
