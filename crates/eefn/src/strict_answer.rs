//! Answers in a fixed form from a model that was told not to think. The chat
//! route of llama.cpp lets a model that knows how to think begin with a
//! thought all the same, outside the form. A small model then may not find
//! its way out of it until its answer is cut off. So the chat is written out
//! first, by the model's own template, and what follows has the form from its
//! first letter on.
use anyhow::Result;
use serde_json::{Value, json};
use std::time::Duration;

/// Only for a chat that has a form and no thinking; none when this is not for
/// that, or when the server cannot do it. Then the chat route answers.
pub(crate) async fn ask(
    http: &reqwest::Client,
    base: &str,
    chat: &Value,
    timeout: Duration,
) -> Result<Option<Value>> {
    if chat["chat_template_kwargs"]["enable_thinking"] != false
        || !chat["response_format"]["schema"].is_object()
        || !only_text(chat)
    {
        return Ok(None);
    }
    let written = http
        .post(format!("{base}/apply-template"))
        .timeout(timeout.min(Duration::from_secs(10)))
        .json(&crate::generation_payload::Payload(chat))
        .send()
        .await?;
    if !written.status().is_success() {
        return Ok(None);
    }
    let written = crate::model_manager::bounded_json(written).await?;
    let Some(prompt) = written["prompt"].as_str() else {
        return Ok(None);
    };
    if let Some(steady) = steady(chat, prompt) {
        // Only to save time, so the answer does not depend on it.
        let first =
            json!({"prompt": steady, "n_predict": 0, "cache_prompt": true, "stream": false});
        let first = http
            .post(format!("{base}/completion"))
            .timeout(timeout)
            .json(&crate::generation_payload::Payload(&first))
            .send();
        if let Ok(read) = first.await {
            let _ = crate::model_manager::bounded_json(read).await;
        }
    }
    let ask = after(chat, prompt);
    let answer = http
        .post(format!("{base}/completion"))
        .timeout(timeout)
        .json(&crate::generation_payload::Payload(&ask))
        .send()
        .await?
        .error_for_status()?;
    let answer = crate::model_manager::bounded_json(answer).await?;
    Ok(Some(like_a_chat(&answer)))
}

fn only_text(chat: &Value) -> bool {
    let messages = chat["messages"].as_array();
    messages.is_some_and(|all| all.iter().all(|message| message["content"].is_string()))
}

/// What stands before the newest message, when that one is long. Some models
/// can only go back to a place the server kept, and in a chat written out it
/// keeps only one shortly before the end. Read on its own first, the steady
/// part is kept too, and the next question does not have to read it again.
fn steady<'a>(chat: &Value, prompt: &'a str) -> Option<&'a str> {
    /// Shorter than this is read quickly anyway, in bytes.
    const LONG: usize = 6000;
    /// So much at the end the server goes back over by itself.
    const NEAR: usize = 1400;
    let newest = chat["messages"].as_array()?.last()?["content"].as_str()?;
    let newest = newest.trim();
    if newest.is_empty() {
        return None;
    }
    let at = prompt.rfind(newest)?;
    (at >= LONG && prompt.len() - at >= NEAR).then(|| &prompt[..at])
}

/// The same question and settings, with the chat written out.
fn after(chat: &Value, prompt: &str) -> Value {
    let mut ask = chat.clone();
    ask["prompt"] = json!(prompt);
    ask["json_schema"] = chat["response_format"]["schema"].clone();
    ask["n_predict"] = chat["max_tokens"].clone();
    if let Some(ask) = ask.as_object_mut() {
        for name in [
            "messages",
            "response_format",
            "chat_template_kwargs",
            "reasoning_effort",
            "max_tokens",
        ] {
            ask.remove(name);
        }
    }
    ask
}

/// In the shape the chat route answers in.
fn like_a_chat(answer: &Value) -> Value {
    let reason = match answer["stop_type"].as_str() {
        Some("eos" | "word") => json!("stop"),
        Some("limit") => json!("length"),
        _ => Value::Null,
    };
    json!({"choices": [{"message": {"role": "assistant", "content": answer["content"]},
        "finish_reason": reason}], "timings": answer["timings"], "error": answer["error"]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};

    async fn server(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    fn chat() -> Value {
        json!({"messages": [{"role": "user", "content": "hi"}], "temperature": 0.7,
            "max_tokens": 32, "stream": false, "reasoning_effort": "none",
            "chat_template_kwargs": {"enable_thinking": false},
            "response_format": {"type": "json_object", "schema": {"type": "object"}}})
    }

    async fn asked(base: &str, chat: &Value) -> Option<Value> {
        let http = reqwest::Client::new();
        let answer = ask(&http, base, chat, Duration::from_secs(5)).await;
        answer.unwrap()
    }

    #[tokio::test]
    async fn the_form_holds_from_the_first_letter() {
        async fn template(Json(chat): Json<Value>) -> Json<Value> {
            assert_eq!(chat["chat_template_kwargs"]["enable_thinking"], false);
            Json(json!({"prompt": "<user>hi<model>"}))
        }
        async fn completion(Json(ask): Json<Value>) -> Json<Value> {
            assert_eq!(
                ask,
                json!({"prompt": "<user>hi<model>", "json_schema": {"type": "object"},
                    "n_predict": 32, "temperature": 0.7, "stream": false})
            );
            Json(json!({"content": "{}", "stop_type": "eos",
                "timings": {"predicted_n": 2, "predicted_ms": 1.0}}))
        }
        let app = Router::new()
            .route("/apply-template", post(template))
            .route("/completion", post(completion));
        let base = server(app).await;
        let answer = asked(&base, &chat()).await.unwrap();
        let backend = crate::model_selection::Backend::Llamacpp;
        assert_eq!(
            crate::model_response::normalize(&answer, backend).unwrap(),
            json!({"content": "{}", "finish_reason": "stop", "completion_complete": true})
        );
        assert_eq!(answer["timings"]["predicted_n"], 2);
        let cut = like_a_chat(&json!({"content": "{", "stop_type": "limit"}));
        assert_eq!(
            crate::model_response::normalize(&cut, backend).unwrap()["completion_complete"],
            false
        );
    }

    #[tokio::test]
    async fn the_steady_part_is_read_first_when_the_newest_is_long() {
        use std::sync::{Arc, Mutex};
        let rules = "rule ".repeat(2000);
        let newest = "figure ".repeat(300);
        let written = format!("<system>{rules}<user>{}<model>", newest.trim());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (prompt, asks) = (written.clone(), seen.clone());
        let app = Router::new()
            .route(
                "/apply-template",
                post(move || {
                    let prompt = prompt.clone();
                    async move { Json(json!({"prompt": prompt})) }
                }),
            )
            .route(
                "/completion",
                post(move |Json(ask): Json<Value>| {
                    asks.lock().unwrap().push(ask);
                    async { Json(json!({"content": "{}", "stop_type": "eos"})) }
                }),
            );
        let base = server(app).await;
        let mut chat = chat();
        chat["messages"] = json!([{"role": "system", "content": rules},
            {"role": "user", "content": newest}]);
        assert!(asked(&base, &chat).await.is_some());
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0]["n_predict"], 0);
            let first = seen[0]["prompt"].as_str().unwrap();
            assert!(first.ends_with("<user>") && written.starts_with(first));
            assert_eq!(seen[1]["prompt"], json!(written));
        }
        // A short one the server finds by itself, and a short chat is quick.
        for (rules, newest) in [(&*rules, "hi"), ("be kind", &*newest)] {
            chat["messages"] = json!([{"role": "system", "content": rules},
                {"role": "user", "content": newest}]);
            let written = format!("<system>{rules}<user>{newest}<model>");
            assert!(steady(&chat, &written).is_none());
        }
    }

    #[tokio::test]
    async fn everything_else_goes_the_usual_way() {
        // Nothing answers there: a question that is not for this never asks.
        let nowhere = "http://127.0.0.1:1";
        for change in [
            json!({"chat_template_kwargs": {"enable_thinking": true}}),
            json!({"chat_template_kwargs": null}),
            json!({"response_format": null}),
            json!({"messages": [{"role": "user", "content": [{"type": "image_url"}]}]}),
        ] {
            let mut chat = chat();
            for (name, value) in change.as_object().unwrap() {
                chat[name] = value.clone();
            }
            assert!(asked(nowhere, &chat).await.is_none());
        }
        // A server that does not know the way.
        let base = server(Router::new()).await;
        assert!(asked(&base, &chat()).await.is_none());
    }
}
