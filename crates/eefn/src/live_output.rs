//! Live text from a running model part. A part asks for it with
//! `"live_output": true` in its approved parameters; while it runs, the text
//! a model writes is sent to the coordinator as `grant_progress` frames, so a
//! client can show the answer as it is written. The final report is still
//! the whole answer: live text is a preview, may skip pieces when the link is
//! slow, and never decides anything.
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Message type of a live-output frame from an eef node.
pub const KIND: &str = "grant_progress";
/// Most text one frame carries.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;
/// Most live text sent for one part; the rest arrives with the final report.
pub const MAX_PART_BYTES: usize = 64 * 1024;
/// Text is gathered this long before it is sent.
const BATCH: Duration = Duration::from_millis(200);

tokio::task_local! {
    static SINK: Sink;
}

/// Where a running model call puts the text it receives.
#[derive(Clone)]
pub struct Sink(mpsc::Sender<String>);
impl Sink {
    /// Never waits: when the frames fall behind, pieces are dropped.
    pub fn send(&self, text: &str) {
        if !text.is_empty() {
            let _ = self.0.try_send(text.to_owned());
        }
    }
}

/// The sink of the part running on this task, if it asked for live output.
pub fn current() -> Option<Sink> {
    SINK.try_with(Sink::clone).ok()
}

/// Whether a grant's approved parameters ask for live output.
pub fn wanted(capability: &str, params: &Value) -> bool {
    matches!(capability, "llm.infer" | "vlm.analyze")
        && params.get("interpreter_task").is_none()
        && params.get("live_output") == Some(&Value::Bool(true))
}

/// Run `operation` with a sink; `send` writes each frame. Frames stop when
/// the operation ends (after a last flush) or `send` fails.
pub async fn run<T, F, S, W>(request_id: &str, grant_id: &str, send: S, operation: F) -> T
where
    F: std::future::Future<Output = T>,
    S: Fn(Value) -> W,
    W: std::future::Future<Output = bool>,
{
    let (sender, mut receiver) = mpsc::channel::<String>(512);
    let (done, mut finished) = oneshot::channel::<()>();
    let forward = async {
        let mut sequence = 0u64;
        let mut sent = 0usize;
        let mut ending = false;
        loop {
            let mut text = String::new();
            if !ending {
                tokio::select! {
                    piece = receiver.recv() => match piece {
                        Some(piece) => text.push_str(&piece),
                        None => ending = true,
                    },
                    _ = &mut finished => ending = true,
                }
                if !ending {
                    tokio::select! {
                        _ = tokio::time::sleep(BATCH) => {}
                        _ = &mut finished => ending = true,
                    }
                }
            }
            while let Ok(piece) = receiver.try_recv() {
                text.push_str(&piece);
            }
            let text = clip(&text, MAX_FRAME_BYTES.min(MAX_PART_BYTES - sent));
            if !text.is_empty() {
                sequence += 1;
                sent += text.len();
                let frame = json!({"type": KIND, "id": request_id, "grant_id": grant_id,
                    "sequence": sequence, "text": text});
                if !send(frame).await {
                    return;
                }
            }
            if ending || sent >= MAX_PART_BYTES {
                return;
            }
        }
    };
    let operation = async {
        let output = SINK.scope(Sink(sender), operation).await;
        let _ = done.send(());
        output
    };
    let (output, ()) = tokio::join!(operation, forward);
    output
}

/// The longest prefix of `text` within `limit` bytes, on a character boundary.
pub fn clip(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// One validated frame from an eef node: its request, grant and text.
pub fn frame(message: &Value) -> Option<(&str, &str, u64, &str)> {
    let id = message.get("id")?.as_str()?;
    let grant = message.get("grant_id")?.as_str()?;
    let sequence = message.get("sequence")?.as_u64()?;
    let text = message.get("text")?.as_str()?;
    (message.get("type")?.as_str()? == KIND
        && !id.is_empty()
        && id.len() <= 128
        && !grant.is_empty()
        && grant.len() <= 64
        && sequence > 0
        && text.len() <= MAX_FRAME_BYTES)
        .then_some((id, grant, sequence, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn only_approved_model_parts_ask_for_live_output() {
        assert!(wanted("llm.infer", &json!({"live_output": true})));
        assert!(wanted("vlm.analyze", &json!({"live_output": true})));
        assert!(!wanted("llm.infer", &json!({"live_output": "yes"})));
        assert!(!wanted("llm.infer", &json!({})));
        assert!(!wanted("system.info", &json!({"live_output": true})));
        assert!(!wanted(
            "llm.infer",
            &json!({"live_output": true, "interpreter_task": {}})
        ));
    }

    #[test]
    fn frames_are_checked_and_text_is_clipped_on_characters() {
        let good = json!({"type": KIND, "id": "r1", "grant_id": "g1", "sequence": 1, "text": "hi"});
        assert_eq!(frame(&good), Some(("r1", "g1", 1, "hi")));
        for bad in [
            json!({"type": "other", "id": "r1", "grant_id": "g1", "sequence": 1, "text": "hi"}),
            json!({"type": KIND, "id": "r1", "grant_id": "g1", "sequence": 0, "text": "hi"}),
            json!({"type": KIND, "id": "", "grant_id": "g1", "sequence": 1, "text": "hi"}),
            json!({"type": KIND, "id": "r1", "grant_id": "g1", "sequence": 1,
                "text": "x".repeat(MAX_FRAME_BYTES + 1)}),
        ] {
            assert_eq!(frame(&bad), None);
        }
        assert_eq!(clip("héllo", 2), "h");
        assert_eq!(clip("héllo", 3), "hé");
        assert_eq!(clip("hi", 10), "hi");
    }

    #[tokio::test]
    async fn text_written_during_the_operation_is_sent_in_order_and_ends_with_it() {
        let frames = Arc::new(Mutex::new(Vec::<Value>::new()));
        let kept = frames.clone();
        let output = run(
            "r1",
            "g1",
            move |frame| {
                let kept = kept.clone();
                async move {
                    kept.lock().unwrap().push(frame);
                    true
                }
            },
            async {
                let sink = current().expect("a sink inside the operation");
                sink.send("Hel");
                sink.send("lo");
                tokio::time::sleep(Duration::from_millis(300)).await;
                sink.send(" there");
                42
            },
        )
        .await;
        assert_eq!(output, 42);
        assert!(current().is_none(), "no sink outside the operation");
        let frames = frames.lock().unwrap();
        let text: String = frames
            .iter()
            .map(|f| f["text"].as_str().unwrap())
            .collect();
        assert_eq!(text, "Hello there");
        let sequences: Vec<u64> = frames
            .iter()
            .map(|f| f["sequence"].as_u64().unwrap())
            .collect();
        assert_eq!(sequences, (1..=frames.len() as u64).collect::<Vec<_>>());
        assert!(frames.iter().all(|f| frame(f).is_some()));
    }

    #[tokio::test]
    async fn a_failed_send_stops_frames_but_not_the_operation() {
        let output = run(
            "r1",
            "g1",
            |_| async { false },
            async {
                let sink = current().unwrap();
                for _ in 0..3 {
                    sink.send("x");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                "done"
            },
        )
        .await;
        assert_eq!(output, "done");
    }
}
