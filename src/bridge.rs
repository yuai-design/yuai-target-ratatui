use yuai::ir::Bundle;
use yuai::protocol::{InputEvent, OutputBatch, RenderedNode};
use yuai::vm::Vm;
pub use yuai_bridge::{
    BridgeBatchRequest, BridgeBatchResponse, BridgeRequest, BridgeResponse, HandoffEnvelope,
    HandoffMode, WIRE_VERSION,
};

pub const DEFAULT_MAX_ROUNDS: usize = 8;

/// Client-side VM-to-VM handoff & Source Bridge session (`yuai-wire/v1`).
///
/// Restores a local `Vm` from a server-issued `HandoffEnvelope`, handles local UI events
/// immediately at 0ms latency, and forwards only remote `BridgeRequest`s (source demands
/// and commands) across the provided transport.
pub struct BridgeSession {
    pub vm: Vm,
    pub bridge_url: String,
    pub mode: HandoffMode,
    pub max_rounds: usize,
}

impl BridgeSession {
    /// Restore a local client `Vm` from a `yuai-wire/v1` `HandoffEnvelope`.
    pub fn from_handoff(bundle: Bundle, envelope: &HandoffEnvelope) -> Result<Self, String> {
        let vm = envelope.restore_vm_client(bundle)?;
        Ok(Self {
            vm,
            bridge_url: envelope.bridge_url.clone(),
            mode: envelope.mode,
            max_rounds: DEFAULT_MAX_ROUNDS,
        })
    }

    pub fn with_max_rounds(mut self, max_rounds: usize) -> Self {
        self.max_rounds = max_rounds;
        self
    }

    pub fn rendered(&self) -> &[RenderedNode] {
        &self.vm.rendered
    }

    /// Dispatch an `InputEvent` to the local `Vm`, forwarding only remote `BridgeRequest`s
    /// to `transport` and feeding `BridgeResponse`s back into the `Vm` until settled.
    pub fn dispatch_with_bridge<F, E>(
        &mut self,
        event: InputEvent,
        mut transport: F,
    ) -> Result<OutputBatch, E>
    where
        F: FnMut(BridgeBatchRequest) -> Result<BridgeBatchResponse, E>,
    {
        let first = self.vm.dispatch(event);
        let mut combined = OutputBatch {
            patches: first.patches.clone(),
            demands: Vec::new(),
            commands: Vec::new(),
            listeners: first.listeners.clone(),
            routes: first.routes.clone(),
        };

        let mut pending = BridgeRequest::from_output_batch(&first);
        for _ in 0..self.max_rounds {
            if pending.is_empty() {
                break;
            }
            let reply = transport(BridgeBatchRequest { requests: pending })?;
            if reply.responses.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for response in &reply.responses {
                if let Some(input_event) = response.to_input_event() {
                    let out = self.vm.dispatch(input_event);
                    combined.patches.extend(out.patches.iter().cloned());
                    combined.listeners.extend(out.listeners.iter().cloned());
                    combined.routes.extend(out.routes.iter().cloned());
                    next.extend(BridgeRequest::from_output_batch(&out));
                }
            }
            pending = next;
        }

        Ok(combined)
    }

    /// Apply an asynchronous server-pushed `BridgeResponse` (SSE / WebSocket) to the local `Vm`.
    pub fn apply_bridge_response(&mut self, response: &BridgeResponse) -> Option<OutputBatch> {
        let ev = response.to_input_event()?;
        Some(self.vm.dispatch(ev))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yuai::protocol::Route;
    use yuai::value::Value;

    fn find_all_tag_ids(nodes: &[RenderedNode], target: &str) -> Vec<u32> {
        let mut out = Vec::new();
        for n in nodes {
            if let RenderedNode::Element {
                id, tag, children, ..
            } = n
            {
                if tag == target {
                    out.push(*id);
                }
                out.extend(find_all_tag_ids(children, target));
            }
        }
        out
    }

    #[test]
    fn handoff_and_source_bridge_session() {
        let src = r##"
use generic.*

source Greeter {
  query greeting(name: String) : String
  command rename(next: String) : Result(String, String) invalidates [greeting]
}

component Main {
  signal localCount = 0
  signal greeting => Greeter.greeting(name: "World")
  signal rename = Greeter.rename

  render {
    <Column>
      <Text>"local:#{localCount}"</Text>
      {when greeting {
        Pending => <Text>"loading"</Text>
        Ready(msg) => <Text>"remote:#{msg}"</Text>
      }}
      <Button onClick={localCount = localCount + 1}>"IncLocal"</Button>
      <Button onClick={rename(next: "Ratatui")}>"RenameRemote"</Button>
    </Column>
  }
}
"##;
        let bundle = yuai::compile(src).expect("compile");
        let secret = b"ratatui-bridge-secret";

        // Server VM hydrates initial query and signs handoff envelope
        let (mut server_vm, init_batch) = Vm::init(bundle.clone(), Route::default());
        let init_reqs = BridgeRequest::from_output_batch(&init_batch);
        let demand_id = match &init_reqs[0] {
            BridgeRequest::Subscribe { demand_id, .. } => demand_id.clone(),
            other => panic!("expected Subscribe, got {other:?}"),
        };
        let _ = server_vm.dispatch(
            BridgeResponse::DataResult {
                demand_id: demand_id.clone(),
                ok: true,
                value: serde_json::json!("Hello World"),
            }
            .to_input_event()
            .unwrap(),
        );
        let envelope = HandoffEnvelope::from_vm(
            &server_vm,
            secret,
            "/assets/app.ybc",
            "/_yuai/bridge",
            HandoffMode::Hydrate,
        )
        .expect("envelope");

        // Client session restores from envelope
        let mut session = BridgeSession::from_handoff(bundle, &envelope).expect("from_handoff");
        assert!(yuai::html::render_nodes_html(session.rendered()).contains("remote:Hello World"));

        let btns = find_all_tag_ids(session.rendered(), "Button");
        let mut transport_calls = 0usize;

        // 1. Local click must not hit transport
        let local_out = session
            .dispatch_with_bridge(
                InputEvent::UserEvent {
                    node_id: btns[0],
                    event: "click".into(),
                    payload: Value::Null,
                },
                |_req| -> Result<BridgeBatchResponse, String> {
                    transport_calls += 1;
                    Ok(BridgeBatchResponse::default())
                },
            )
            .expect("local dispatch");
        assert_eq!(transport_calls, 0);
        assert!(!local_out.patches.is_empty());
        assert!(yuai::html::render_nodes_html(session.rendered()).contains("local:1"));

        // 2. Remote command crosses bridge and triggers query refresh
        let remote_out = session
            .dispatch_with_bridge(
                InputEvent::UserEvent {
                    node_id: btns[1],
                    event: "click".into(),
                    payload: Value::Null,
                },
                |batch| -> Result<BridgeBatchResponse, String> {
                    transport_calls += 1;
                    let mut responses = Vec::new();
                    for req in batch.requests {
                        match req {
                            BridgeRequest::Command { command_id, .. } => {
                                responses.push(BridgeResponse::CommandResult {
                                    command_id,
                                    ok: true,
                                    value: serde_json::json!("Hi Ratatui"),
                                });
                            }
                            BridgeRequest::Refresh { demand_id, .. } => {
                                responses.push(BridgeResponse::DataResult {
                                    demand_id,
                                    ok: true,
                                    value: serde_json::json!("Hi Ratatui World"),
                                });
                            }
                            _ => {}
                        }
                    }
                    Ok(BridgeBatchResponse { responses })
                },
            )
            .expect("remote dispatch");

        assert_eq!(transport_calls, 2);
        assert!(!remote_out.patches.is_empty());
        let html = yuai::html::render_nodes_html(session.rendered());
        assert!(html.contains("local:1"));
        assert!(html.contains("remote:Hi Ratatui World"));
    }
}
