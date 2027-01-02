//! Zero-dependency stdio Model Context Protocol (MCP) server (`lenslet mcp`)
//! exposing read-only ground-truth tools over Lenslet's local inspection API.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::inspect::{encode_query_value, query_window};

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Run the newline-delimited JSON-RPC 2.0 MCP server on stdin/stdout.
pub fn run() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = handle_line(trimmed, query_window);
        if let Some(resp) = response {
            if serde_json::to_writer(&mut out, &resp).is_err()
                || out.write_all(b"\n").is_err()
                || out.flush().is_err()
            {
                break;
            }
        }
    }
    0
}

/// Process a single JSON-RPC request line, returning `None` for notifications.
pub(crate) fn handle_line<F>(line: &str, query: F) -> Option<Value>
where
    F: Fn(&str) -> Result<(u16, String), String>,
{
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}")));
        }
    };
    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return id.map(|id| rpc_error(id, -32600, "invalid request: missing method"));
    };

    // Notifications have no `id` and must not produce a response.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap();
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": "lenslet",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => call_tool(&params, query),
        other => Err((-32601, format!("method not found: {other}"))),
    };

    Some(match result {
        Ok(res) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": res,
        }),
        Err((code, msg)) => rpc_error(id, code, &msg),
    })
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_ok(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false,
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true,
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "lenslet_status",
            "description": "Summarize the running Lenslet local AWS session: endpoint, regions, call/failure/retry counts, latest run, active local fixes, and resource counts.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "lenslet_diagnosis",
            "description": "Get Lenslet's root-cause diagnosis for a failed run or session: failure cause, call chain, live resource state, failed tests, and Lambda logs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run": {
                        "type": "string",
                        "description": "Run selector: 'latest' (default), 'all', or a numeric run ID."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "lenslet_calls",
            "description": "List recent AWS API calls recorded by Lenslet, optionally filtered by run, failure status, service, region, or limit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run": { "type": "string", "description": "Run selector: 'latest', 'all', or numeric run ID." },
                    "failed": { "type": "boolean", "description": "If true, return only failed or unsupported calls." },
                    "service": { "type": "string", "description": "AWS service filter (e.g. 's3', 'dynamodb', 'lambda', 'sqs')." },
                    "region": { "type": "string", "description": "AWS region filter (e.g. 'us-east-1')." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum number of calls to return (default 50)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "lenslet_call",
            "description": "Inspect the full request/response headers, bodies, error details, IAM accesses, and Lambda logs of a single recorded AWS call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "seq": { "type": "integer", "minimum": 1, "description": "Call sequence number from lenslet_calls or lenslet_diagnosis." }
                },
                "required": ["seq"],
                "additionalProperties": false
            }
        },
        {
            "name": "lenslet_policy",
            "description": "Compile the least-privilege IAM policy from observed AWS calls. Supports grouping by role (by_role) or deny-aware diffing against an existing IAM policy JSON document (diff_policy).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "run": { "type": "string", "description": "Run selector: 'latest', 'all', or numeric run ID." },
                    "by_role": { "type": "boolean", "description": "If true, return separate least-privilege policies grouped by assumed role / Lambda role / caller." },
                    "diff_policy": { "type": "string", "description": "Existing IAM policy JSON string to diff against observed needed permissions (returns missing, unused, and missingPolicy)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "lenslet_resources",
            "description": "List resources in the local AWS account, or inspect one specific resource's live attributes and rows when both service and name are provided.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "service": { "type": "string", "description": "Optional service name (e.g. 'dynamodb', 'sqs', 's3', 'lambda') to inspect a single resource." },
                    "name": { "type": "string", "description": "Optional resource name or ID (requires service) to fetch live attributes and rows." },
                    "region": { "type": "string", "description": "Optional AWS region when inspecting a single resource." }
                },
                "additionalProperties": false
            }
        }
    ])
}

fn call_tool<F>(params: &Value, query: F) -> Result<Value, (i32, String)>
where
    F: Fn(&str) -> Result<(u16, String), String>,
{
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err((-32602, "missing tool 'name'".into()));
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let run_str = || -> Option<String> {
        args.get("run").and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
    };

    match name {
        "lenslet_status" => Ok(run_query("/_lenslet/v1/status", query)),
        "lenslet_diagnosis" => {
            let path = match run_str() {
                Some(r) => format!("/_lenslet/v1/diagnosis?run={}", encode_query_value(&r)),
                None => "/_lenslet/v1/diagnosis".to_string(),
            };
            Ok(run_query(&path, query))
        }
        "lenslet_calls" => {
            let mut q = Vec::new();
            if args.get("failed").and_then(Value::as_bool) == Some(true) {
                q.push("failed=true".to_string());
            }
            if let Some(s) = args.get("service").and_then(Value::as_str)
                && !s.is_empty()
            {
                q.push(format!("service={}", encode_query_value(s)));
            }
            if let Some(r) = args.get("region").and_then(Value::as_str)
                && !r.is_empty()
            {
                q.push(format!("region={}", encode_query_value(r)));
            }
            if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
                q.push(format!("limit={}", limit.clamp(1, 500)));
            }
            if let Some(r) = run_str() {
                q.push(format!("run={}", encode_query_value(&r)));
            }
            let path = if q.is_empty() {
                "/_lenslet/v1/calls".to_string()
            } else {
                format!("/_lenslet/v1/calls?{}", q.join("&"))
            };
            Ok(run_query(&path, query))
        }
        "lenslet_call" => {
            let Some(seq) = args.get("seq").and_then(Value::as_u64) else {
                return Ok(tool_err("lenslet_call requires integer argument 'seq'"));
            };
            Ok(run_query(&format!("/_lenslet/v1/calls/{seq}"), query))
        }
        "lenslet_policy" => {
            let diff_policy = args.get("diff_policy").and_then(Value::as_str);
            let by_role =
                args.get("by_role").and_then(Value::as_bool) == Some(true) && diff_policy.is_none();
            let mut q = Vec::new();
            if let Some(r) = run_str() {
                q.push(format!("run={}", encode_query_value(&r)));
            }
            if by_role {
                q.push("by_role=true".to_string());
            }
            let path = if q.is_empty() {
                "/_lenslet/v1/policy".to_string()
            } else {
                format!("/_lenslet/v1/policy?{}", q.join("&"))
            };
            if let Some(existing) = diff_policy {
                match query(&path) {
                    Ok((status, body)) if status < 400 => {
                        let needed = lenslet_core::policy::allowed(&body);
                        match lenslet_core::policy::diff(&needed, existing) {
                            Ok(diff) => {
                                let payload = json!({
                                    "missing": diff.missing.iter().map(|a| json!({
                                        "action": a.action,
                                        "resource": a.resource,
                                    })).collect::<Vec<_>>(),
                                    "unused": diff.unused.iter().map(|a| json!({
                                        "action": a.action,
                                        "resource": a.resource,
                                    })).collect::<Vec<_>>(),
                                    "missingPolicy": lenslet_core::policy::compile_value(&diff.missing),
                                });
                                Ok(tool_ok(
                                    serde_json::to_string_pretty(&payload)
                                        .unwrap_or_else(|_| "{}".into()),
                                ))
                            }
                            Err(e) => Ok(tool_err(e)),
                        }
                    }
                    Ok((status, body)) => Ok(tool_err(format!("HTTP {status}: {body}"))),
                    Err(e) => Ok(tool_err(e)),
                }
            } else {
                Ok(run_query(&path, query))
            }
        }
        "lenslet_resources" => {
            let service = args
                .get("service")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let name = args
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let region = args
                .get("region")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let path = match (service, name) {
                (Some(svc), Some(n)) => {
                    let mut p = format!(
                        "/_lenslet/v1/resource?service={}&name={}",
                        encode_query_value(svc),
                        encode_query_value(n)
                    );
                    if let Some(reg) = region {
                        p.push_str(&format!("&region={}", encode_query_value(reg)));
                    }
                    p
                }
                (None, Some(_)) => {
                    return Ok(tool_err(
                        "lenslet_resources: 'service' is required when 'name' is provided",
                    ));
                }
                _ => "/_lenslet/v1/resources".to_string(),
            };
            Ok(run_query(&path, query))
        }
        other => Err((-32602, format!("unknown tool: {other}"))),
    }
}

fn run_query<F>(path: &str, query: F) -> Value
where
    F: Fn(&str) -> Result<(u16, String), String>,
{
    match query(path) {
        Ok((status, body)) if status < 400 => tool_ok(body),
        Ok((status, body)) => tool_err(format!("HTTP {status}: {body}")),
        Err(e) => tool_err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok_stub(path: &str) -> Result<(u16, String), String> {
        if path.starts_with("/_lenslet/v1/policy") {
            Ok((
                200,
                r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:GetObject","dynamodb:PutItem"],"Resource":"*"}]}"#
                    .to_string(),
            ))
        } else {
            Ok((200, json!({ "path": path }).to_string()))
        }
    }

    #[test]
    fn initialize_and_tools_list_follow_mcp_schema() {
        let init = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            ok_stub,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], "lenslet");

        // Notifications return None.
        assert!(
            handle_line(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                ok_stub
            )
            .is_none()
        );

        let list =
            handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, ok_stub).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                "lenslet_status",
                "lenslet_diagnosis",
                "lenslet_calls",
                "lenslet_call",
                "lenslet_policy",
                "lenslet_resources",
            ]
        );
    }

    #[test]
    fn dispatches_tools_and_policy_diff() {
        let res = handle_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"lenslet_resources","arguments":{"service":"dynamodb","name":"orders"}}}"#,
            ok_stub,
        )
        .unwrap();
        assert_eq!(res["result"]["isError"], false);
        let text = res["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("/_lenslet/v1/resource?service=dynamodb&name=orders"));

        let diff_call = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "lenslet_policy",
                "arguments": {
                    "diff_policy": r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:GetObject","Resource":"*"},{"Effect":"Allow","Action":"sqs:SendMessage","Resource":"*"}]}"#
                }
            }
        });
        let diff_res = handle_line(&diff_call.to_string(), ok_stub).unwrap();
        assert_eq!(diff_res["result"]["isError"], false);
        let diff_json: Value =
            serde_json::from_str(diff_res["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(diff_json["missing"][0]["action"], "dynamodb:PutItem");
        assert_eq!(diff_json["unused"][0]["action"], "sqs:SendMessage");

        let bad = handle_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"no_such_tool"}}"#,
            ok_stub,
        )
        .unwrap();
        assert_eq!(bad["error"]["code"], -32602);
    }
}
