//! Rebuild observations, not execution. A decision is a checkpoint of policy
//! state, not proof that the following request or public reply was committed.
use std::collections::HashSet;
use std::io;

use super::*;
use crate::components::agent_loop::model_outcome::ModelOutcomes;

impl Policy {
    pub(crate) fn restore(&mut self, ctx: &Ctx) -> Result<(), String> {
        let reader = ctx.log();
        let mut decision = None;
        let mut delivery = None;
        // Search index headers, not every old event body. Load only the two
        // selected records and the current unfinished work's observations.
        reader
            .scan_back_headers(|header, _| {
                if header.source == ctx.source() {
                    if header.event_type == DECISION && decision.is_none() {
                        decision = Some(header.clone());
                    }
                    if header.event_type == ce::OUTPUT_REPLY && delivery.is_none() {
                        delivery = Some(header.clone());
                    }
                }
                Ok((decision.is_some() && delivery.is_some()).then_some(()))
            })
            .map_err(|e| e.to_string())?;
        if let Some(header) = &delivery {
            let event = required(reader, &header.id).map_err(|e| e.to_string())?;
            self.last_delivery = Some(json!({"event":event.id,"payload":event.payload}));
        }
        let Some(header) = decision else {
            return Ok(());
        };
        let event = required(reader, &header.id).map_err(|e| e.to_string())?;
        let mut saved = event.payload["state"].clone();
        match saved["v"].as_u64() {
            Some(1) => {
                // Early states pointed at a candidate, not a public reply.
                // Derive the boundary from the actual delivery instead.
                saved["v"] = json!(2);
                saved["started"] = json!(delivery
                    .as_ref()
                    .filter(|h| h.seq < header.seq)
                    .map_or(1, |h| h.seq + 1));
                saved
                    .as_object_mut()
                    .ok_or("invalid Reflexion state")?
                    .remove("last_reply");
            }
            Some(2) => {}
            _ => return Err("unsupported Reflexion state version".into()),
        }
        let state: State = serde_json::from_value(saved)
            .map_err(|e| format!("invalid recorded Reflexion state: {e}"))?;
        if state.started == 0 || state.started > header.seq {
            return Err("invalid recorded Reflexion work boundary".into());
        }
        self.state = state;
        self.resumed = self.state.phase != Phase::Done
            || delivery
                .as_ref()
                .is_none_or(|reply| reply.seq <= header.seq);
        if self.resumed {
            if self.state.phase != Phase::Waiting {
                self.state.phase = Phase::Execute;
            }
            self.restore_observations(ctx, header.seq)
                .map_err(|e| e.to_string())?;
        }
        self.state.candidate = None;
        Ok(())
    }

    fn restore_observations(&mut self, ctx: &Ctx, checkpoint: u64) -> io::Result<()> {
        let reader = ctx.log();
        let mut models = ModelOutcomes::new(ctx.source());
        let mut verifying = HashSet::new();
        let mut tools = ce::PendingCalls::new(ce::TOOL_EXEC_STARTED);
        let mut owned_tools = HashSet::new();
        self.state.evidence.clear();
        self.state.tool_calls = 0;
        reader.try_visit_header_range(self.state.started, reader.snapshot_end(), |batch| {
            for header in batch {
                if crate::components::call_purpose::auxiliary_header(reader, header)? {
                    continue;
                }
                let accepted = models.accept(reader, header)?;
                if header.event_type == ce::MODEL_CALL_STARTED {
                    let private = if header.source == ctx.source() {
                        required(reader, &header.id)?.payload["presentation"] == "hidden"
                    } else {
                        header.causes.iter().any(|id| verifying.contains(id))
                    };
                    if private {
                        verifying.insert(header.id.clone());
                    }
                }
                if header.event_type == ce::TOOL_EXEC_STARTED && header.source == ctx.source() {
                    owned_tools.insert(header.id.clone());
                }
                tools.observe(ce::EventRelations {
                    id: &header.id,
                    event_type: &header.event_type,
                    causes: &header.causes,
                });
                if ce::is_outcome(&header.event_type) {
                    let pending: HashSet<_> = tools.requests().into_iter().collect();
                    let before = owned_tools.len();
                    owned_tools.retain(|id| pending.contains(id));
                    if owned_tools.len() < before {
                        self.tool(&required(reader, &header.id)?);
                    }
                }
                if header.seq > checkpoint
                    && header.source == ctx.source()
                    && header.event_type == crate::components::minimal_loop::WAITING
                {
                    self.state.phase = Phase::Waiting;
                }
                if header.seq > checkpoint
                    && matches!(header.event_type.as_str(), ce::USER_MESSAGE | ce::WAKE)
                {
                    self.input(&required(reader, &header.id)?);
                } else if header.event_type == ce::WAKE {
                    let event = required(reader, &header.id)?;
                    self.state.evidence.push(Evidence {
                        event: event.id,
                        kind: "wake".into(),
                        status: "reported".into(),
                        usable: true,
                    });
                }
                if header.event_type != ce::MODEL_CALL_COMPLETED || !accepted {
                    continue;
                }
                // Legacy uncorrelated material is readable, but is not an
                // outcome owned by this workflow and cannot become evidence.
                let mut targets_model = false;
                for cause in &header.causes {
                    targets_model |=
                        reader.event_type(cause)?.as_deref() == Some(ce::MODEL_CALL_STARTED);
                }
                if !targets_model {
                    continue;
                }
                let event = required(reader, &header.id)?;
                if event.payload["status"] != "ok" {
                    continue;
                }
                let native_work = self.observe_native(&event);
                let was_verifying = header.causes.iter().any(|id| verifying.contains(id));
                if !was_verifying {
                    self.state.tool_calls +=
                        event.payload["toolCalls"].as_array().map_or(0, Vec::len);
                } else if header.seq > checkpoint
                    && !native_work
                    && event.payload["toolCalls"]
                        .as_array()
                        .is_none_or(Vec::is_empty)
                {
                    // Feedback may be committed just before its policy decision.
                    // Retain the observation, never replay the proposed repair.
                    if let Some(verdict) = event.payload["text"]
                        .as_str()
                        .and_then(|text| serde_json::from_str::<Verdict>(text).ok())
                    {
                        if verdict.verdict == Choice::Revise
                            && !verdict.reflection.trim().is_empty()
                            && verdict
                                .evidence
                                .iter()
                                .all(|id| self.state.evidence.iter().any(|e| e.event == *id))
                        {
                            self.state.reflections.push(Reflection {
                                event: event.id,
                                advice: verdict.reflection,
                            });
                            self.state.repairs = self.state.repairs.saturating_add(1);
                        }
                    }
                }
            }
            Ok(())
        })
    }

    pub(crate) fn publishing(&mut self, payload: &mut Value, ctx: &Ctx) {
        if payload.get("verification").is_none() {
            payload["verification"] = json!({"basis":"unverified"});
        }
        // The engine buffers the reply BEFORE any follow-up request. That
        // request can include its exact text even before the reply has an id.
        self.last_delivery = Some(json!({"event":null,"payload":payload}));
        self.delivery_after = Some(ctx.log().snapshot_end());
    }

    pub(super) fn refresh_delivery(&mut self, ctx: &Ctx) -> Result<(), String> {
        let Some(after) = self.delivery_after else {
            return Ok(());
        };
        let found = ctx
            .log()
            .scan_back_headers(|header, _| {
                if header.seq <= after {
                    return Ok(Some(None));
                }
                Ok(
                    (header.source == ctx.source() && header.event_type == ce::OUTPUT_REPLY)
                        .then(|| Some(header.id.clone())),
                )
            })
            .map_err(|e| e.to_string())?
            .flatten();
        if let Some(id) = found {
            let event = required(ctx.log(), &id).map_err(|e| e.to_string())?;
            self.last_delivery = Some(json!({"event":event.id,"payload":event.payload}));
            self.delivery_after = None;
        }
        Ok(())
    }
}

fn required(reader: &crate::LogReader, id: &str) -> io::Result<EventEnvelope> {
    reader
        .get(id)?
        .ok_or_else(|| io::Error::other(format!("recorded workflow event is missing: {id}")))
}
