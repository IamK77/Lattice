//! Public replies are ordinary, compressible material. Only the interval
//! between buffering an emission and observing its ledger identity uses inline.
use std::collections::VecDeque;
use std::io;

use serde_json::{json, Value};

use super::{ce, material_store, AgentLoop};
use crate::LogReader;

#[cfg(test)]
#[path = "agent_loop_publications_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Publications {
    pub through: u64,
    pending: VecDeque<Pending>,
}

struct Pending {
    after: u64,
    causes: Vec<String>,
    payload: Value,
}

impl Publications {
    pub fn emitting(&mut self, after: u64, causes: &[&str], payload: &Value) {
        self.pending.push_back(Pending {
            after,
            causes: causes.iter().map(|id| (*id).to_owned()).collect(),
            payload: payload.clone(),
        });
    }

    fn scan(
        &mut self,
        reader: &LogReader,
        owner: &str,
        parts: &mut material_store::Store,
    ) -> io::Result<Vec<Value>> {
        let mut added = Vec::new();
        let through = reader.snapshot_end();
        reader.try_visit_header_range(self.through + 1, through, |batch| {
            for header in batch {
                if header.source == owner && header.event_type == ce::OUTPUT_REPLY {
                    parts.push(header.id.clone(), false)?;
                    added.push(json!({"event":header.id}));
                    if self.pending.front().is_some_and(|pending| {
                        header.seq > pending.after && header.causes == pending.causes
                    }) {
                        self.pending.pop_front();
                    }
                }
                // Only completed additions advance the scan. This watermark
                // says nothing about whether an input was delivered to us.
                self.through = header.seq;
            }
            Ok(())
        })?;
        Ok(added)
    }

    fn prepare(&self, reader: &LogReader, input: &mut Value) -> io::Result<()> {
        let parts = input["parts"]
            .as_array_mut()
            .expect("engine material parts");
        let mut ordered = Vec::with_capacity(parts.len());
        for part in std::mem::take(parts) {
            let id = part["event"].as_str().expect("stored event identity");
            let header = reader
                .header(id)?
                .ok_or_else(|| io::Error::other(format!("material event is missing: {id}")))?;
            ordered.push((header.seq, part));
        }
        // A reply can land after an input already queued for this component.
        // Sort the outbound view, not the immutable identities in paged storage.
        ordered.sort_unstable_by_key(|(seq, _)| *seq);
        parts.extend(ordered.into_iter().map(|(_, part)| part));
        for pending in &self.pending {
            parts.push(json!({"inline":{"role":"assistant","content":format!("Reply queued for publication (not private model output):\n{}", pending.payload)}}));
        }
        let fingerprint = crate::components::model_common::material_fingerprint(parts);
        input["fingerprint"] = json!(fingerprint);
        Ok(())
    }
}

impl AgentLoop {
    pub(super) fn request_material(
        &mut self,
        reader: &LogReader,
        owner: &str,
    ) -> io::Result<Value> {
        let mut input = self.material_input().or_else(|error| {
            eprintln!("slow recovery for live material: {error}");
            self.repair_material_pages(reader)?;
            self.material_input()
        })?;
        if let Some(publications) = &mut self.publications {
            let added = publications.scan(reader, owner, &mut self.parts)?;
            input["parts"]
                .as_array_mut()
                .expect("engine material parts")
                .extend(added);
            publications.prepare(reader, &mut input)?;
        }
        Ok(input)
    }
}
