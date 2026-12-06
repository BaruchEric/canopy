use super::{
    Service,
    writer::{Writer, text},
};
use crate::{
    proposals::{ApprovalRequest, ProposalIn, ProposalQueue, ProposeCount},
    values,
};
use canopy_core::{
    secretcrypt::{ProposalRef, seal_proposal},
    secretimport::{mini_sources, scan_files},
    types::now_ms,
};
use serde_json::{Value, json};

pub(super) fn counts(count: ProposeCount) -> Value {
    json!({"added":count.added,"dropped":count.dropped,"inStep":count.in_step})
}

impl Service {
    pub(super) async fn flush(&self, queue: &mut ProposalQueue) {
        if let Err(e) = queue.flush().await {
            (self.log)(&format!(
                "secrets: the waiting proposals could not be kept for a restart: {e}"
            ));
        }
    }

    pub(super) async fn proposal_act(
        &self,
        writer: &mut Writer,
        queue: &mut ProposalQueue,
        kind: &str,
        act: &Value,
    ) -> Result<Value, String> {
        if kind == "import-scan" {
            let list = mini_sources(&self.stacks_dir.to_string_lossy(), &self.extra).await;
            let scan = scan_files(&list).await;
            let mut items = Vec::with_capacity(scan.found.len());
            for found in scan.found {
                let p = ProposalRef {
                    from: writer.machine.clone(),
                    source: found.source,
                    key: found.key,
                };
                let sealed = match found.value {
                    Some(v) => seal_proposal(&p, &v, &writer.store.recipient)?,
                    None => String::new(),
                };
                items.push(ProposalIn {
                    from: p.from,
                    source: p.source,
                    key: p.key,
                    sealed,
                    merges: None,
                    partial: found.partial,
                });
            }
            return queue
                .propose(&items, &writer.store.file, writer.store.identity())
                .map(counts);
        }
        let id = text(act, "proposal")?;
        if kind == "reject" {
            return if queue.reject(id) {
                Ok(Value::Null)
            } else {
                Err("no such proposal; it may have expired".into())
            };
        }
        let request: ApprovalRequest =
            serde_json::from_value(act.clone()).map_err(|_| "invalid approval request")?;
        let f = &writer.store.file;
        let approval = queue.prepare_approval(
            id,
            &request,
            f,
            writer.store.identity(),
            &writer.machine,
            &writer.roots,
        )?;
        let head = if approval.write_value || approval.sink.is_some() {
            let mut next = if approval.write_value {
                let meta = approval
                    .metadata
                    .as_ref()
                    .map(|m| (m.description.as_str(), m.tags.as_slice()));
                values::with_value(f, &approval.target, &approval.value, meta, now_ms())?
            } else {
                f.clone()
            };
            if let Some(sink) = approval.sink {
                next = writer.set_sink(next, &sink.id, Some(sink.def))?;
            }
            writer.change(next, &approval.message).await?
        } else {
            json!({"head":writer.store.head})
        };
        queue.finish(id);
        Ok(head)
    }
}
