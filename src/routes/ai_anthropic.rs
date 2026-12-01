//! The Anthropic Messages API format, for AI providers that speak it (Kimi's coding API). The
//! assistant keeps its conversation in OpenAI's chat format (see `ai.rs`); this turns that into a
//! Messages request and a Messages reply back into text and tool calls.

use serde_json::{json, Map, Value};

/// One tool call the model asked for: its id, the tool's name, and the arguments as JSON text.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub text: String,
    pub tool_uses: Vec<ToolUse>,
}

/// The request body for `POST /v1/messages`, from chat-format `messages` (roles system, user,
/// assistant with optional `tool_calls`, and tool) and chat-format `tools`.
pub fn request_body(model: &str, max_tokens: u32, temperature: f64, messages: &[Value], tools: &Value) -> Value {
    let mut system = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for message in messages {
        let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
        match message.get("role").and_then(Value::as_str).unwrap_or_default() {
            "system" => system.push(content.to_string()),
            "user" => out.push(json!({ "role": "user", "content": content })),
            "assistant" => {
                let mut blocks = Vec::new();
                if !content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": content }));
                }
                for call in message.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                    let function = call.get("function").cloned().unwrap_or_default();
                    let arguments = function.get("arguments").and_then(Value::as_str).unwrap_or("{}");
                    // The model's arguments go back as it sent them; ones that aren't a JSON
                    // object (the tool already reported them as invalid) become an empty one.
                    let input = serde_json::from_str::<Value>(arguments)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| Value::Object(Map::new()));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.get("id").and_then(Value::as_str).unwrap_or_default(),
                        "name": function.get("name").and_then(Value::as_str).unwrap_or_default(),
                        "input": input,
                    }));
                }
                if !blocks.is_empty() {
                    out.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
            "tool" => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": message.get("tool_call_id").and_then(Value::as_str).unwrap_or_default(),
                    "content": content,
                });
                // The results of one turn's tool calls go back together, in one user message.
                match out.last_mut() {
                    Some(last)
                        if last["role"] == "user"
                            && last["content"].as_array().is_some_and(|blocks| {
                                blocks.iter().all(|b| b["type"] == "tool_result")
                            }) =>
                    {
                        last["content"].as_array_mut().expect("checked above").push(block);
                    }
                    _ => out.push(json!({ "role": "user", "content": [block] })),
                }
            }
            _ => {}
        }
    }

    let tools: Vec<Value> = tools
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool.get("function"))
        .map(|function| {
            json!({
                "name": function.get("name").cloned().unwrap_or_default(),
                "description": function.get("description").cloned().unwrap_or_default(),
                "input_schema": function.get("parameters").cloned().unwrap_or_else(|| json!({ "type": "object" })),
            })
        })
        .collect();

    let mut body = json!({
        "model": model,
        "max_tokens": max_tokens,
        "temperature": temperature,
        "system": system.join("\n\n"),
        "messages": out,
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        body["tool_choice"] = json!({ "type": "auto" });
    }
    body
}

/// The text and tool calls of a Messages reply.
pub fn parse_reply(text: &str) -> Result<Reply, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| format!("unexpected answer: {error}"))?;
    let blocks = value
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| "the answer has no content".to_string())?;
    let mut reply = Reply { text: String::new(), tool_uses: Vec::new() };
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if !reply.text.is_empty() {
                    reply.text.push('\n');
                }
                reply.text.push_str(block.get("text").and_then(Value::as_str).unwrap_or_default());
            }
            Some("tool_use") => reply.tool_uses.push(ToolUse {
                id: block.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
                name: block.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                arguments: block.get("input").cloned().unwrap_or_else(|| json!({})).to_string(),
            }),
            // Thinking and other blocks aren't shown.
            _ => {}
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Value {
        json!([{
            "type": "function",
            "function": {
                "name": "soropg_read_file",
                "description": "Read one file.",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
            }
        }])
    }

    #[test]
    fn a_chat_conversation_becomes_a_messages_request() {
        let messages = vec![
            json!({ "role": "system", "content": "You help." }),
            json!({ "role": "user", "content": "Fix it" }),
            json!({ "role": "assistant", "content": "Looking.", "tool_calls": [
                { "id": "t1", "type": "function", "function": { "name": "soropg_read_file", "arguments": "{\"path\":\"src/lib.rs\"}" } },
                { "id": "t2", "type": "function", "function": { "name": "soropg_read_file", "arguments": "not json" } }
            ] }),
            json!({ "role": "tool", "tool_call_id": "t1", "content": "fn main() {}" }),
            json!({ "role": "tool", "tool_call_id": "t2", "content": "{\"ok\":false}" }),
        ];
        let body = request_body("k3.1-pro", 8192, 0.2, &messages, &tools());
        assert_eq!(body["model"], "k3.1-pro");
        assert_eq!(body["max_tokens"], 8192);
        assert_eq!(body["system"], "You help.");
        assert_eq!(
            body["messages"],
            json!([
                { "role": "user", "content": "Fix it" },
                { "role": "assistant", "content": [
                    { "type": "text", "text": "Looking." },
                    { "type": "tool_use", "id": "t1", "name": "soropg_read_file", "input": { "path": "src/lib.rs" } },
                    { "type": "tool_use", "id": "t2", "name": "soropg_read_file", "input": {} }
                ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "t1", "content": "fn main() {}" },
                    { "type": "tool_result", "tool_use_id": "t2", "content": "{\"ok\":false}" }
                ] }
            ])
        );
        assert_eq!(body["tools"][0]["name"], "soropg_read_file");
        assert_eq!(body["tools"][0]["input_schema"]["required"][0], "path");
        assert_eq!(body["tool_choice"], json!({ "type": "auto" }));
    }

    #[test]
    fn a_messages_reply_gives_text_and_tool_calls() {
        let reply = parse_reply(
            r#"{"id":"m1","type":"message","role":"assistant","content":[
                {"type":"thinking","thinking":"hmm"},
                {"type":"text","text":"Reading it."},
                {"type":"tool_use","id":"t9","name":"soropg_read_file","input":{"path":"src/lib.rs"}}
            ],"stop_reason":"tool_use","usage":{"input_tokens":10,"output_tokens":5}}"#,
        )
        .unwrap();
        assert_eq!(reply.text, "Reading it.");
        assert_eq!(
            reply.tool_uses,
            vec![ToolUse { id: "t9".into(), name: "soropg_read_file".into(), arguments: r#"{"path":"src/lib.rs"}"#.into() }]
        );
        assert!(parse_reply("{}").is_err());
        assert!(parse_reply("<html>").is_err());
    }
}
