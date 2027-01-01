//! Local read-only inspection API (`/_lenslet/v1/…`) and matching CLI
//! subcommands so terminal scripts and coding agents can read the running
//! Lenslet window's call tree, failure diagnosis, Lambda logs, resources, and
//! least-privilege IAM policy without touching the GUI.

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    time::Duration,
};

use bytes::Bytes;
use http::{HeaderMap, Method, StatusCode};
use http_body_util::Full;
use hyper::Response;
use serde_json::{Value, json};

use crate::{
    diagnosis::{Cause, Diagnosis},
    emulator::Emulator,
    session::{Call, Override, OverrideKind, Run, Session, Snapshot},
};

/// Whether `path` belongs to Lenslet's local inspection surface (never sent to
/// AWS Emulator and never recorded as an AWS call).
pub fn is_inspect_path(path: &str) -> bool {
    path == "/_lenslet" || path.starts_with("/_lenslet/")
}

/// Serve a read-only local inspection request under `/_lenslet/v1/…`.
/// Rejects browser cross-origin requests and non-GET methods.
pub async fn handle(
    method: &Method,
    uri: &http::Uri,
    headers: &HeaderMap,
    emulator: &Emulator,
    session: &Session,
) -> Response<Full<Bytes>> {
    if headers.contains_key(http::header::ORIGIN)
        || headers
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.eq_ignore_ascii_case("none"))
    {
        return json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": "cross-origin requests are not allowed on /_lenslet" }),
        );
    }
    if method != Method::GET {
        return json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "read-only endpoint: use GET" }),
        );
    }

    let full_path = uri.path_and_query().map_or(uri.path(), |pq| pq.as_str());
    let path = uri.path();
    let snap = session.snapshot();
    let run_param = lenslet_core::wire::query_param(full_path, "run");
    let selected_run = match resolve_run(&snap, run_param.as_deref()) {
        Ok(run) => run,
        Err(e) => return json_response(StatusCode::NOT_FOUND, json!({ "error": e })),
    };

    match path {
        "/_lenslet/v1/status" => {
            let latest_run = latest(&snap).map(run_json);
            let mut resource_counts = serde_json::Map::new();
            for g in snap.resources.iter() {
                resource_counts.insert(g.service.to_string(), json!(g.items.len()));
            }
            let active_fixes: Vec<Value> = snap.overrides.iter().map(override_json).collect();
            json_response(
                StatusCode::OK,
                json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "endpoint": emulator.endpoint(),
                    "regions": snap.regions,
                    "calls": snap.stats.all.calls,
                    "failed": snap.stats.all.failed,
                    "unsupported": snap.stats.all.unsupported,
                    "retried": snap.stats.all.retried,
                    "services": snap.stats.services.iter().collect::<Vec<_>>(),
                    "runs": snap.runs.len(),
                    "latestRun": latest_run,
                    "activeFixes": active_fixes,
                    "resources": resource_counts,
                }),
            )
        }
        "/_lenslet/v1/diagnosis" => {
            // Of a run, why it failed (nothing, of one that went well); of
            // every call only when there are no runs yet.
            let explained =
                crate::diagnosis::explain(&snap.calls, selected_run, &snap.runs, &snap.resources);
            let told = |diag: &Diagnosis| {
                let mut said = cause_json(diag);
                // (What a function died of has no words of AWS's.)
                if said["summary"] == "Call failed"
                    && let Some(call) = snap.calls.iter().find(|c| c.seq == diag.root)
                    && let Some(f) = &call.failure
                {
                    let what = crate::diagnosis::name_of(call);
                    let what = what.as_deref().unwrap_or(&call.operation);
                    said["summary"] = json!(format!("{what} failed: {}", f.code));
                }
                said
            };
            let diag = explained
                .why
                .filter(|_| selected_run.is_some() || run_param.is_none());
            let tests: Vec<Value> = explained
                .tests
                .iter()
                .map(|test| {
                    let why = &test.why;
                    json!({
                        "name": test.name,
                        "file": test.place.as_ref().map(|p| &p.file),
                        "line": test.place.as_ref().map(|p| p.line),
                        "root": why.as_ref().map(|d| d.root),
                        "cause": why.as_ref().map(told),
                        "certain": why.as_ref().map(|d| !d.unsure),
                        "also": test.also.iter().map(told).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let Some(diag) = diag else {
                return json_response(
                    StatusCode::OK,
                    json!({
                        "failed": false,
                        "run": selected_run.map(run_json),
                        "tests": tests,
                    }),
                );
            };
            let chain: Vec<Value> = diag
                .chain
                .iter()
                .filter_map(|&seq| snap.calls.iter().find(|c| c.seq == seq))
                .map(|c| call_summary_json(c))
                .collect();
            // Fetch Lambda log lines for the deepest Lambda invoke in the chain (if any).
            let mut function_logs: Option<Vec<String>> = None;
            for &seq in diag.chain.iter().rev() {
                if let Some(c) = snap.calls.iter().find(|c| c.seq == seq)
                    && let Some((function, request_id)) = crate::functions::invoked(c)
                {
                    let region = c.region.as_deref().unwrap_or(crate::engine::REGION);
                    if let Some(run) =
                        crate::functions::run_in(emulator, &function, &request_id, c.at_ms, region)
                            .await
                    {
                        function_logs = Some(run.lines);
                        break;
                    }
                }
            }
            json_response(
                StatusCode::OK,
                json!({
                    // (To wait is not yet to fail.)
                    "failed": diag.waiting.is_none(),
                    "waiting": diag.waiting.map(|w| json!({
                        "times": w.times,
                        "ms": w.ms,
                        "summary": w.said(false),
                    })),
                    "run": selected_run.map(run_json),
                    "root": diag.root,
                    "region": diag.region,
                    "chain": chain,
                    "cause": told(&diag),
                    "certain": !diag.unsure,
                    "functionLogs": function_logs,
                    "tests": tests,
                    "others": explained.others.iter().map(|d| json!({
                        "root": d.root,
                        "cause": told(d),
                    })).collect::<Vec<_>>(),
                }),
            )
        }
        "/_lenslet/v1/calls" => {
            let failed_only = lenslet_core::wire::query_param(full_path, "failed")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let service = lenslet_core::wire::query_param(full_path, "service");
            let region = lenslet_core::wire::query_param(full_path, "region");
            let run_id = selected_run.map(|r| r.id);
            let limit = match lenslet_core::wire::query_param(full_path, "limit") {
                None => 50,
                Some(raw) => match raw.parse::<usize>() {
                    Ok(limit) => limit.clamp(1, 500),
                    Err(_) => {
                        return json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": format!("not a number of calls: {raw}") }),
                        );
                    }
                },
            };

            let filtered: Vec<&Call> = snap
                .calls
                .iter()
                .map(|c| c.as_ref())
                .filter(|c| !failed_only || c.failed() || c.unsupported)
                .filter(|c| {
                    service
                        .as_deref()
                        .is_none_or(|s| c.service.eq_ignore_ascii_case(s))
                })
                .filter(|c| {
                    region
                        .as_deref()
                        .is_none_or(|r| c.region.as_deref().is_some_and(|cr| cr == r))
                })
                .filter(|c| run_id.is_none_or(|rid| c.run == Some(rid)))
                .collect();
            let total = filtered.len();
            let start = total.saturating_sub(limit);
            let calls: Vec<Value> = filtered[start..]
                .iter()
                .map(|c| call_summary_json(c))
                .collect();
            json_response(
                StatusCode::OK,
                json!({
                    "run": selected_run.map(run_json),
                    "total": total,
                    "shown": calls.len(),
                    "calls": calls,
                }),
            )
        }
        "/_lenslet/v1/policy" => {
            let accesses: Vec<lenslet_core::access::Access> = if let Some(run) = selected_run {
                snap.calls
                    .iter()
                    .filter(|c| c.run == Some(run.id))
                    .flat_map(|c| c.access.iter().cloned())
                    .collect()
            } else {
                session
                    .permissions()
                    .into_iter()
                    .map(|p| p.access)
                    .collect()
            };
            let policy_str = lenslet_core::policy::compile(&accesses);
            let body = Bytes::from(policy_str);
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json; charset=utf-8")
                .body(Full::new(body))
                .expect("static response")
        }
        "/_lenslet/v1/resources" => {
            let groups: Vec<Value> = snap
                .resources
                .iter()
                .map(|g| {
                    json!({
                        "service": g.service,
                        "items": g.items.iter().map(|r| json!({
                            "name": r.name,
                            "id": r.id,
                            "region": r.region.as_deref().unwrap_or(crate::engine::REGION),
                            "count": r.count,
                            "deadLetter": r.dead_letter,
                            "redrive": r.redrive,
                            "consumers": r.consumers,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json_response(
                StatusCode::OK,
                json!({
                    "regions": snap.regions,
                    "groups": groups,
                }),
            )
        }
        _ if path.starts_with("/_lenslet/v1/calls/") => {
            let seq_str = &path["/_lenslet/v1/calls/".len()..];
            let Ok(seq) = seq_str.parse::<usize>() else {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("invalid call sequence: {seq_str}") }),
                );
            };
            let Some(call) = snap.calls.iter().find(|c| c.seq == seq) else {
                return json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": format!("call #{seq} not found") }),
                );
            };
            let mut function_logs = None;
            if let Some((function, request_id)) = crate::functions::invoked(call) {
                let region = call.region.as_deref().unwrap_or(crate::engine::REGION);
                if let Some(run) =
                    crate::functions::run_in(emulator, &function, &request_id, call.at_ms, region)
                        .await
                {
                    function_logs = Some(run.lines);
                }
            }
            json_response(StatusCode::OK, call_detail_json(call, function_logs))
        }
        _ => json_response(
            StatusCode::NOT_FOUND,
            json!({
                "error": format!("unknown endpoint: {path}"),
                "endpoints": [
                    "/_lenslet/v1/status",
                    "/_lenslet/v1/diagnosis",
                    "/_lenslet/v1/calls",
                    "/_lenslet/v1/calls/{seq}",
                    "/_lenslet/v1/policy",
                    "/_lenslet/v1/resources"
                ]
            }),
        ),
    }
}

/// The run `param` asks for: `None` for all of them (or when there is none
/// yet). One there is not is an error, never every call.
fn resolve_run<'a>(snap: &'a Snapshot, param: Option<&str>) -> Result<Option<&'a Run>, String> {
    match param {
        Some("all") => Ok(None),
        Some("latest") | None => Ok(latest(snap)),
        Some(raw) => {
            let id: u64 = raw
                .parse()
                .map_err(|_| format!("not a run: '{raw}' (use all, latest or its number)"))?;
            snap.runs
                .iter()
                .find(|r| r.id == id)
                .map(Some)
                .ok_or_else(|| match snap.runs.last() {
                    Some(last) => format!("no run #{id}: the latest is #{}", last.id),
                    None => format!("no run #{id}: nothing has run yet"),
                })
        }
    }
}

/// The latest run that is about your code: not `lenslet diagnosis` itself,
/// asked in the window's own terminal, nor a script asking it before it made
/// any call.
fn latest(snap: &Snapshot) -> Option<&Run> {
    snap.runs.iter().rev().find(|run| {
        !inspects(&run.command)
            && (run.ended_ms.is_some() || snap.calls.iter().any(|c| c.run == Some(run.id)))
    })
}

/// Whether `command` only asks Lenslet about the session
/// (`lenslet diagnosis --json`, `X=1 ./lenslet calls | jq .`).
fn inspects(command: &str) -> bool {
    let mut words = command.split_whitespace().skip_while(|w| {
        w.split_once('=')
            .is_some_and(|(name, _)| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    });
    let program = words.next().unwrap_or_default().trim_matches(['"', '\'']);
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    // `diagnosis && pytest` runs more than Lenslet.
    let more = ["&&", "||", ";"].iter().any(|sep| command.contains(sep));
    !more
        && name
            .trim_end_matches(".exe")
            .eq_ignore_ascii_case("lenslet")
        && words
            .next()
            .is_some_and(|w| SUBCOMMANDS.contains(&w) || w == "help" || w.starts_with('-'))
}

/// The command line's, which read a running session.
const SUBCOMMANDS: &[&str] = &[
    "status",
    "diagnosis",
    "calls",
    "call",
    "policy",
    "resources",
];

fn run_json(r: &Run) -> Value {
    json!({
        "id": r.id,
        "command": r.command,
        "startedMs": r.started_ms,
        "endedMs": r.ended_ms,
        "exit": r.exit,
        "undone": r.undone,
        "reachedAws": r.reached_aws(),
        // Made while it ran with access keys that are not the terminal's:
        // perhaps its own, but not counted as its.
        "ownKeyCalls": r.own_key_calls(),
    })
}

fn override_json(o: &Override) -> Value {
    let (kind, summary) = match &o.what {
        OverrideKind::Grant { role, allowed } => {
            let mut actions: Vec<&str> = allowed.iter().map(|a| a.action.as_str()).collect();
            actions.sort_unstable();
            actions.dedup();
            ("grant", format!("{role}: allow {}", actions.join(", ")))
        }
        OverrideKind::Fix {
            target,
            setting,
            value,
        } => (
            "fix",
            match o.lets_in() {
                Some(who) => format!("{target}: allow {who}"),
                None => format!("{target}: {setting} = {value}"),
            },
        ),
    };
    json!({
        "key": o.key,
        "kind": kind,
        "summary": summary,
        "snippet": o.snippet(),
    })
}

fn call_summary_json(c: &Call) -> Value {
    json!({
        "seq": c.seq,
        "id": c.id,
        "parent": c.parent,
        "internal": c.internal,
        "run": c.run,
        "atMs": c.at_ms,
        "service": c.service,
        "operation": c.operation,
        "method": c.method,
        "path": c.path,
        "status": c.status,
        "ms": c.ms,
        "region": c.region,
        "target": c.target,
        "unsupported": c.unsupported,
        "failure": c.failure.as_ref().map(|f| json!({
            "code": f.code,
            "message": f.message,
            "hint": f.hint,
        })),
        "access": c.access.iter().map(|a| json!({
            "action": a.action,
            "resource": a.resource,
        })).collect::<Vec<_>>(),
        "undelivered": c.undelivered.as_ref().map(|u| json!({
            "from": u.from,
            "to": u.to,
            "refused": matches!(u.why, crate::delivery::Withheld::Refused { .. }),
            "reason": crate::delivery::reason(u, false),
        })),
        "function": c.function.as_ref().map(|r| json!({
            "durationMs": r.duration_ms,
            "billedMs": r.billed_ms,
            "initMs": r.init_ms,
            "memoryMb": r.memory_mb,
            "maxMemoryMb": r.max_memory_mb,
            "timeoutMs": r.timeout_ms,
        })),
    })
}

fn call_detail_json(c: &Call, function_logs: Option<Vec<String>>) -> Value {
    let mut v = call_summary_json(c);
    v["client"] = json!(c.client);
    v["attempt"] = json!(c.attempt);
    v["maxAttempts"] = json!(c.max_attempts);
    v["requestId"] = json!(c.request_id);
    v["request"] = json!({
        "headers": c.request.headers,
        "contentType": c.request.content_type,
        "bytes": c.request.bytes,
        "body": c.request.body,
    });
    v["response"] = json!({
        "headers": c.response.headers,
        "contentType": c.response.content_type,
        "bytes": c.response.bytes,
        "body": c.response.body,
    });
    if let Some(logs) = function_logs {
        v["functionLogs"] = json!(logs);
    }
    v
}

/// What an earlier run left, for a person at the command line.
fn left_json(left: &crate::left::Left) -> Value {
    use chrono::{Local, TimeZone};
    let at = Local
        .timestamp_millis_opt(left.at_ms as i64)
        .single()
        .map(|at| at.format("%m-%d %H:%M").to_string())
        .unwrap_or_default();
    json!({
        "summary": left.title(false),
        "reason": left.reason(false, &at),
        "seq": left.seq,
        "atMs": left.at_ms,
        "run": left.run,
        "command": left.command,
    })
}

fn cause_json(diag: &Diagnosis) -> Value {
    let mut said = cause_of_json(diag);
    if let Some(left) = &diag.left {
        let of = left_json(left);
        if !left.beside() {
            said = json!({
                "kind": if diag.quiet() { "left_over_read" } else { "left_over" },
                "summary": of["summary"],
                "reason": of["reason"],
            });
        }
        said["left"] = of;
    }
    said
}

fn cause_of_json(diag: &Diagnosis) -> Value {
    match &diag.cause {
        Cause::NotAllowed { role, accesses } => {
            let actions: Vec<&str> = accesses.iter().map(|a| a.action.as_str()).collect();
            json!({
                "kind": "not_allowed",
                "role": role,
                "accesses": accesses.iter().map(|a| json!({
                    "action": a.action,
                    "resource": a.resource,
                })).collect::<Vec<_>>(),
                "summary": match role {
                    Some(r) => format!("Role {r} is not allowed to perform {}", actions.join(", ")),
                    None => format!("Not allowed to perform {}", actions.join(", ")),
                },
            })
        }
        Cause::KeptFromRole { role, denial } => json!({
            "kind": "kept_from_role",
            "role": role,
            "denial": format!("{denial:?}"),
            "summary": format!("Blocked by role policy ({denial:?})"),
        }),
        Cause::ResourcePolicy { statement } => json!({
            "kind": "resource_policy",
            "statement": statement,
            "summary": "Blocked by resource-based policy",
        }),
        Cause::Missing(m) => json!({
            "kind": "missing",
            "name": m.name,
            "bucket": m.bucket,
            "deletedBy": m.deleted_by.as_ref().map(|(seq, cmd)| json!({ "seq": seq, "command": cmd })),
            "madeBefore": m.made_before,
            "region": m.elsewhere.as_ref().map(|(_, there)| there),
            "reason": Some(m.told(false)).filter(|said| !said.is_empty()),
            "like": m.like.iter().map(|r| r.label()).collect::<Vec<_>>(),
            "summary": match &m.bucket {
                Some(bucket) => format!("No object '{}' in bucket '{bucket}'", m.name),
                None if m.name.is_empty() => "What it names was not found".to_string(),
                None => match (&m.elsewhere, m.not_ready) {
                    (Some((asked, _)), _) => format!("Resource '{}' is not in {asked}", m.name),
                    (_, Some(_)) => format!("Resource '{}' is not ready yet", m.name),
                    _ => format!("Resource '{}' was not found", m.name),
                },
            },
        }),
        Cause::TimedOut {
            function,
            timeout_s,
            fix,
        } => json!({
            "kind": "timed_out",
            "function": function,
            "timeoutSeconds": timeout_s,
            "suggestedFix": { "target": fix.target(), "detail": format!("{fix:?}") },
            "summary": format!("Function {function} timed out after {timeout_s} s"),
        }),
        Cause::OutOfMemory {
            function,
            memory_mb,
            fix,
        } => json!({
            "kind": "out_of_memory",
            "function": function,
            "memoryMb": memory_mb,
            "suggestedFix": { "target": fix.target(), "detail": format!("{fix:?}") },
            "summary": format!("Function {function} ran out of memory ({memory_mb} MB)"),
        }),
        Cause::Throttled { table, fix } => json!({
            "kind": "throttled",
            "table": table,
            "suggestedFix": { "target": fix.target(), "detail": format!("{fix:?}") },
            "summary": format!("Table {table} exceeded provisioned throughput"),
        }),
        Cause::Visibility { fix } => json!({
            "kind": "visibility_timeout",
            "suggestedFix": fix.as_ref().map(|f| json!({ "target": f.target(), "detail": format!("{f:?}") })),
            "summary": "Queue visibility timeout is shorter than function timeout",
        }),
        Cause::YourApi { status } => json!({
            "kind": "your_api",
            "status": status,
            "summary": format!("Your own API answered {status}: the function or integration behind the route chose it"),
        }),
        Cause::ApiGateway { status } => json!({
            "kind": "api_gateway",
            "status": status,
            "summary": format!("API Gateway refused the request ({status}) before your integration: check the route, its method and its authorizer"),
        }),
        Cause::BadAnswer { function, what } => json!({
            "kind": "bad_answer",
            "function": function,
            "summary": format!("API Gateway cannot use what {function} returned"),
            "reason": what.told(false),
        }),
        Cause::Undelivered { what, fix } => json!({
            "kind": "Undelivered",
            "summary": crate::delivery::title(what, false),
            "reason": crate::delivery::reason(what, false),
            "from": what.from,
            "to": what.to,
            "fix": fix.as_ref().map(crate::fixes::Fix::target),
        }),
        Cause::Printed { function, lines } => json!({
            "kind": "Printed",
            "summary": format!("No call failed. {function} printed this"),
            "function": function,
            "lines": lines,
        }),
        Cause::Quiet(quiet) => json!({
            "kind": "nothing_there",
            "summary": quiet.title(false),
            "reason": quiet.reason(false),
        }),
        Cause::NotEmulated => json!({
            "kind": "not_emulated",
            "summary": "AWS Emulator does not emulate this service or operation",
        }),
        Cause::KnownGap { title, url } => json!({
            "kind": "known_gap",
            "title": title,
            "url": url,
            "summary": format!("Known AWS Emulator gap: {title}"),
        }),
        Cause::Refused(refused) => json!({
            "kind": "refused",
            "what": refused.kind,
            "summary": refused.title(false),
            "reason": Some(refused.reason(false)).filter(|r| !r.is_empty()),
        }),
        Cause::Other(words) => json!({
            "kind": "other",
            "summary": if words.is_empty() { "Call failed" } else { words },
        }),
    }
}

fn json_response(status: StatusCode, value: Value) -> Response<Full<Bytes>> {
    let body = serde_json::to_vec_pretty(&value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(Full::new(Bytes::from(body)))
        .expect("static response")
}

// -- CLI client ---------------------------------------------------------------

/// Handle CLI arguments before opening the GUI window.
/// Returns `None` when the GUI should start (optionally after switching working
/// directory when invoked as `lenslet <dir>`), or `Some(exit_code)` when a CLI
/// subcommand ran and the process should exit.
pub fn run_cli(args: &[String]) -> Option<i32> {
    let first = args.first()?.as_str();
    match first {
        "-h" | "--help" | "help" => {
            print_help();
            Some(0)
        }
        "-V" | "--version" | "version" => {
            println!("lenslet {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        _ if SUBCOMMANDS.contains(&first) => Some(exec_subcommand(first, &args[1..])),
        other if !other.starts_with('-') => {
            let path = Path::new(other);
            if path.is_dir() {
                if let Err(e) = std::env::set_current_dir(path) {
                    eprintln!("lenslet: cannot open directory '{}': {e}", path.display());
                    return Some(1);
                }
                None
            } else {
                eprintln!(
                    "lenslet: unknown command or directory '{other}'. Run `lenslet --help` for usage."
                );
                Some(2)
            }
        }
        other => {
            eprintln!("lenslet: unknown option '{other}'. Run `lenslet --help` for usage.");
            Some(2)
        }
    }
}

fn print_help() {
    println!(
        "\
Lenslet {} — a local AWS account in a window.

USAGE:
  lenslet [DIR]                          Open Lenslet (optionally in project DIR)
  lenslet status [--json]                Summary of the running Lenslet session
  lenslet diagnosis [--run all|latest|N] [--json]
                                         Root-cause chain, error, and Lambda logs
  lenslet calls [--failed] [--service S] [--region R] [--limit N] [--run all|latest|N] [--json]
                                         Recent AWS calls recorded by Lenslet
  lenslet call <SEQ> [--json]            Full request/response detail for one call
  lenslet policy [--run all|latest|N]    Compiled least-privilege IAM policy JSON
  lenslet resources [--json]             Resources currently in the local account

ENVIRONMENT:
  LENSLET_PORT       Port to listen on or query (default: {}; without it, the
                     window of the project you are in is asked)
  LENSLET_ENDPOINT   Full loopback endpoint URL to query (e.g. http://127.0.0.1:4510)",
        env!("CARGO_PKG_VERSION"),
        crate::engine::DEFAULT_PORT
    );
}

/// The host and port of an endpoint's URL.
fn endpoint_addr(url: &str) -> Option<(String, u16)> {
    let bare = url
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let (host, port) = bare.split('/').next()?.rsplit_once(':')?;
    (!host.is_empty()).then_some((host.to_string(), port.parse().ok()?))
}

/// The window to ask: the one named (by `LENSLET_ENDPOINT`, which its own
/// terminal sets, or `LENSLET_PORT`), else the first that answers of the
/// ones open, this folder's project's before others'.
fn window_addr() -> Result<(String, u16), String> {
    if let Ok(url) = std::env::var("LENSLET_ENDPOINT") {
        return endpoint_addr(&url)
            .ok_or_else(|| format!("LENSLET_ENDPOINT is not an endpoint: '{url}'"));
    }
    let local = |port| ("127.0.0.1".to_string(), port);
    if let Ok(port) = std::env::var("LENSLET_PORT") {
        return port
            .parse()
            .map(local)
            .map_err(|_| format!("LENSLET_PORT is not a port: '{port}'"));
    }
    let windows = crate::account::kept_dir()
        .map(|base| crate::windows::announced(&base))
        .unwrap_or_default();
    let here = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .unwrap_or_default();
    crate::windows::ports(&windows, &here)
        .into_iter()
        // Another program can have the default port, or a closed window's.
        .find(|&port| {
            get(&local(port), "/_lenslet/v1/status").is_ok_and(|(status, body)| {
                status == 200
                    && serde_json::from_str::<Value>(&body).is_ok_and(|v| v["endpoint"].is_string())
            })
        })
        .map(local)
        .ok_or_else(|| {
            "no Lenslet window is open (is Lenslet running? set LENSLET_PORT to its port)".into()
        })
}

fn http_get(path: &str) -> Result<(u16, String), String> {
    get(&window_addr()?, path)
}

fn get((host, port): &(String, u16), path: &str) -> Result<(u16, String), String> {
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr).map_err(|_| {
        format!(
            "cannot reach Lenslet at http://{addr} (is Lenslet running? set LENSLET_PORT if on another port)"
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: lenslet-cli/{}\r\nConnection: close\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write error: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read error: {e}"))?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Err("invalid HTTP response from Lenslet".into());
    };
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);
    // Decode chunked transfer-encoding if present.
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:")
            && l.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked {
        decode_chunked(body)
    } else {
        body.to_string()
    };
    Ok((status, body))
}

fn decode_chunked(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some((size_line, after)) = rest.split_once("\r\n") {
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if len == 0 || after.len() < len {
            break;
        }
        out.push_str(&after[..len]);
        rest = after[len..].strip_prefix("\r\n").unwrap_or(&after[len..]);
    }
    out
}

fn exec_subcommand(cmd: &str, args: &[String]) -> i32 {
    let mut as_json = false;
    let mut failed = false;
    let mut service: Option<String> = None;
    let mut region: Option<String> = None;
    let mut run: Option<String> = None;
    let mut limit: Option<usize> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => as_json = true,
            "--failed" => failed = true,
            "--service" if i + 1 < args.len() => {
                i += 1;
                service = Some(args[i].clone());
            }
            "--region" if i + 1 < args.len() => {
                i += 1;
                region = Some(args[i].clone());
            }
            "--run" if i + 1 < args.len() => {
                i += 1;
                run = Some(args[i].clone());
            }
            "--limit" if i + 1 < args.len() => {
                i += 1;
                limit = match args[i].parse() {
                    Ok(limit) => Some(limit),
                    Err(_) => {
                        eprintln!("lenslet {cmd}: --limit takes a number, not '{}'", args[i]);
                        return 2;
                    }
                };
            }
            other if other.starts_with('-') => {
                eprintln!("lenslet {cmd}: unknown flag '{other}'");
                return 2;
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }

    // As the endpoint reads them back.
    let encoded = |v: String| {
        v.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let (service, region, run) = (service.map(encoded), region.map(encoded), run.map(encoded));
    let path = match cmd {
        "status" => "/_lenslet/v1/status".to_string(),
        "diagnosis" => match run {
            Some(r) => format!("/_lenslet/v1/diagnosis?run={r}"),
            None => "/_lenslet/v1/diagnosis".to_string(),
        },
        "calls" => {
            let mut q = Vec::new();
            if failed {
                q.push("failed=true".to_string());
            }
            if let Some(s) = service {
                q.push(format!("service={s}"));
            }
            if let Some(r) = region {
                q.push(format!("region={r}"));
            }
            if let Some(l) = limit {
                q.push(format!("limit={l}"));
            }
            if let Some(r) = run {
                q.push(format!("run={r}"));
            }
            if q.is_empty() {
                "/_lenslet/v1/calls".to_string()
            } else {
                format!("/_lenslet/v1/calls?{}", q.join("&"))
            }
        }
        "call" => {
            let Some(seq) = positional.first() else {
                eprintln!("lenslet call: expected a call sequence number (e.g. `lenslet call 3`)");
                return 2;
            };
            format!("/_lenslet/v1/calls/{seq}")
        }
        "policy" => match run {
            Some(r) => format!("/_lenslet/v1/policy?run={r}"),
            None => "/_lenslet/v1/policy".to_string(),
        },
        "resources" => "/_lenslet/v1/resources".to_string(),
        _ => return 2,
    };

    let (status, body) = match http_get(&path) {
        Ok(res) => res,
        Err(e) => {
            eprintln!("lenslet: {e}");
            return 1;
        }
    };
    if status >= 400 {
        let error = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string));
        eprintln!("lenslet: {}", error.unwrap_or(body));
        return 1;
    }
    if as_json || cmd == "policy" {
        println!("{body}");
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        println!("{body}");
        return 0;
    };
    match cmd {
        "status" => print_status(&v),
        "diagnosis" => print_diagnosis(&v),
        "calls" => print_calls(&v),
        "call" => print_call_detail(&v),
        "resources" => print_resources(&v),
        _ => println!("{body}"),
    }
    0
}

fn print_status(v: &Value) {
    println!(
        "Lenslet {} ({})",
        v["version"].as_str().unwrap_or(""),
        v["endpoint"].as_str().unwrap_or("")
    );
    let regions: Vec<&str> = v["regions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    println!(
        "Regions: {} | Calls: {} (failed: {}, retried: {})",
        regions.join(", "),
        v["calls"].as_u64().unwrap_or(0),
        v["failed"].as_u64().unwrap_or(0),
        v["retried"].as_u64().unwrap_or(0)
    );
    if let Some(run) = v["latestRun"].as_object() {
        println!(
            "Latest run #{}: {} (exit: {})",
            run.get("id").and_then(Value::as_u64).unwrap_or(0),
            run.get("command").and_then(Value::as_str).unwrap_or(""),
            run.get("exit")
                .and_then(Value::as_i64)
                .map_or("running".to_string(), |e| e.to_string())
        );
    }
    if let Some(fixes) = v["activeFixes"].as_array()
        && !fixes.is_empty()
    {
        println!("Active local fixes:");
        for f in fixes {
            println!("  - {}", f["summary"].as_str().unwrap_or(""));
        }
    }
}

fn print_diagnosis(v: &Value) {
    if let Some(run) = v["run"].as_object() {
        println!(
            "Run #{}: {}",
            run.get("id").and_then(Value::as_u64).unwrap_or(0),
            run.get("command").and_then(Value::as_str).unwrap_or("")
        );
        let own = run.get("ownKeyCalls").and_then(Value::as_u64).unwrap_or(0);
        if own > 0 {
            println!(
                "Note: {own} calls came in while it ran that may be another program's, and are not counted as its (see --run all)."
            );
        }
    }
    // Each failed test, and why: the chain is the first one's that has one.
    let tests = v["tests"].as_array().map_or(&[][..], |t| t);
    if !tests.is_empty() {
        println!("Failed tests:");
        for test in tests {
            let at = match (test["file"].as_str(), test["line"].as_u64()) {
                (Some(file), Some(line)) => format!(" ({file}:{line})"),
                _ => String::new(),
            };
            let also: String = test["also"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|cause| Some(format!("; or {}", cause["summary"].as_str()?)))
                .collect();
            println!(
                "  {}{at}: {}{}{also}",
                test["name"].as_str().unwrap_or(""),
                if test["certain"] == false {
                    "maybe "
                } else {
                    ""
                },
                test["cause"]["summary"]
                    .as_str()
                    .unwrap_or("no AWS call explains it")
            );
        }
    }
    if v["cause"].is_null() {
        println!(
            "{}",
            match v["run"]["exit"].as_i64() {
                None if v["run"].is_object() => "Still running, and nothing to explain so far.",
                None | Some(0) => "No failures.",
                Some(_) if v["run"]["reachedAws"] == true =>
                    "It called AWS itself, which refused the terminal's keys: something sets an endpoint of its own (version 1 of the AWS CLI does for SQS, RDS and EMR). Add --endpoint-url $AWS_ENDPOINT_URL.",
                Some(_) => "No AWS call explains it: see what the command printed.",
            }
        );
        return;
    }
    println!(
        "{}: {}",
        if v["cause"]["kind"] == "nothing_there" || v["cause"]["kind"] == "left_over_read" {
            "Possible cause"
        } else if v["certain"].as_bool() == Some(false) {
            "Last call that failed (nothing says it is the cause)"
        } else {
            "Cause"
        },
        v["cause"]["summary"].as_str().unwrap_or("Call failed")
    );
    if let Some(reason) = v["cause"]["reason"].as_str() {
        println!("  {reason}");
    }
    if let Some(said) = v["waiting"]["summary"].as_str() {
        println!("  {said}");
    }
    // Said beside the cause: the code or the permissions of then.
    let left = &v["cause"]["left"];
    if let (true, Some(summary), Some(reason)) = (
        v["cause"]["summary"] != left["summary"],
        left["summary"].as_str(),
        left["reason"].as_str(),
    ) {
        println!("  {summary}: {reason}");
    }
    if let Some(chain) = v["chain"].as_array() {
        println!("Chain:");
        for (i, c) in chain.iter().enumerate() {
            let indent = "  ".repeat(i + 1);
            let target = c["target"].as_str().unwrap_or("");
            let code = c["failure"]["code"].as_str().unwrap_or("");
            let msg = c["failure"]["message"].as_str().unwrap_or("");
            if c["undelivered"].is_object() {
                println!(
                    "{indent}#{} {}.{} {target} [not delivered]",
                    c["seq"].as_u64().unwrap_or(0),
                    c["service"].as_str().unwrap_or(""),
                    c["operation"].as_str().unwrap_or(""),
                );
                continue;
            }
            println!(
                "{indent}#{} {}.{} {} [{} {}ms]{}",
                c["seq"].as_u64().unwrap_or(0),
                c["service"].as_str().unwrap_or(""),
                c["operation"].as_str().unwrap_or(""),
                target,
                c["status"].as_u64().unwrap_or(0),
                c["ms"].as_u64().unwrap_or(0),
                if code.is_empty() {
                    String::new()
                } else {
                    format!(" -> {code}: {msg}")
                }
            );
        }
    }
    let others = v["others"].as_array().map_or(&[][..], |o| o);
    if !others.is_empty() {
        println!("Before that:");
        for other in others {
            println!(
                "  #{} {}",
                other["root"].as_u64().unwrap_or(0),
                other["cause"]["summary"].as_str().unwrap_or("Call failed")
            );
        }
    }
    if let Some(logs) = v["functionLogs"].as_array()
        && !logs.is_empty()
    {
        println!("Function logs:");
        for line in logs {
            println!("  {}", line.as_str().unwrap_or(""));
        }
    }
}

fn print_calls(v: &Value) {
    let total = v["total"].as_u64().unwrap_or(0);
    let shown = v["shown"].as_u64().unwrap_or(0);
    println!("Calls ({shown}/{total}):");
    for c in v["calls"].as_array().into_iter().flatten() {
        let indent = if c["internal"].as_bool() == Some(true) {
            "  ↳ "
        } else {
            ""
        };
        let target = c["target"].as_str().unwrap_or("");
        let err = c["failure"]["code"].as_str().unwrap_or("");
        if let Some(why) = c["undelivered"]["reason"].as_str() {
            println!(
                "{indent}#{:<4} not delivered  {}.{target}  {why}",
                c["seq"].as_u64().unwrap_or(0),
                c["service"].as_str().unwrap_or(""),
            );
            continue;
        }
        println!(
            "{indent}#{:<4} {:>3} {:>5}ms  {}.{} {}{}",
            c["seq"].as_u64().unwrap_or(0),
            c["status"].as_u64().unwrap_or(0),
            c["ms"].as_u64().unwrap_or(0),
            c["service"].as_str().unwrap_or(""),
            c["operation"].as_str().unwrap_or(""),
            target,
            if err.is_empty() {
                String::new()
            } else {
                format!("  [{err}]")
            }
        );
    }
}

fn print_call_detail(v: &Value) {
    println!(
        "#{} {}.{} {} -> {} ({} ms)",
        v["seq"].as_u64().unwrap_or(0),
        v["service"].as_str().unwrap_or(""),
        v["operation"].as_str().unwrap_or(""),
        v["target"].as_str().unwrap_or(""),
        v["status"].as_u64().unwrap_or(0),
        v["ms"].as_u64().unwrap_or(0),
    );
    if let Some(r) = v["region"].as_str() {
        println!("Region: {r}");
    }
    if let Some(f) = v["failure"].as_object() {
        println!(
            "Error: {} — {}",
            f.get("code").and_then(Value::as_str).unwrap_or(""),
            f.get("message").and_then(Value::as_str).unwrap_or("")
        );
    }
    if let Some(body) = v["request"]["body"].as_str()
        && !body.is_empty()
    {
        println!("Request:\n{body}");
    }
    if let Some(body) = v["response"]["body"].as_str()
        && !body.is_empty()
    {
        println!("Response:\n{body}");
    }
    if let Some(logs) = v["functionLogs"].as_array()
        && !logs.is_empty()
    {
        println!("Function logs:");
        for line in logs {
            println!("  {}", line.as_str().unwrap_or(""));
        }
    }
}

fn print_resources(v: &Value) {
    let groups = v["groups"].as_array();
    if groups.is_none_or(Vec::is_empty) {
        println!("No resources.");
        return;
    }
    for g in groups.into_iter().flatten() {
        println!("{}:", g["service"].as_str().unwrap_or(""));
        for item in g["items"].as_array().into_iter().flatten() {
            let count = item["count"]
                .as_u64()
                .map_or(String::new(), |n| format!(" ({n})"));
            println!("  - {}{count}", item["name"].as_str().unwrap_or(""));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_inspect_paths() {
        assert!(is_inspect_path("/_lenslet"));
        assert!(is_inspect_path("/_lenslet/v1/status"));
        assert!(!is_inspect_path("/_aws/execute-api/abc/prod"));
        assert!(!is_inspect_path("/"));
    }

    #[test]
    fn asking_lenslet_is_not_a_run_to_diagnose() {
        for command in [
            "lenslet diagnosis",
            "lenslet diagnosis --json | jq .cause",
            "LENSLET_PORT=4511 ./target/debug/lenslet calls --failed",
            "/Applications/Lenslet.app/Contents/MacOS/Lenslet status",
            "lenslet --version",
        ] {
            assert!(inspects(command), "{command}");
        }
        for command in [
            "pytest",
            "python lenslet.py",
            "lenslet diagnosis && pytest",
            "lenslet",
            "cat lenslet calls",
        ] {
            assert!(!inspects(command), "{command}");
        }
        let session = Session::default();
        let seed = session.start_run("python seed.py".into());
        session.end_run(1);
        // Asked in the window's own terminal: it is running as it asks.
        session.start_run("lenslet diagnosis".into());
        assert_eq!(latest(&session.snapshot()).map(|r| r.id), Some(seed));
        session.end_run(0);
        session.start_run("./why.sh".into());
        assert_eq!(latest(&session.snapshot()).map(|r| r.id), Some(seed));
    }

    #[test]
    fn a_run_there_is_not_is_an_error_not_every_call() {
        let session = Session::default();
        assert_eq!(resolve_run(&session.snapshot(), None), Ok(None));
        let id = session.start_run("pytest".into());
        session.end_run(1);
        let snap = session.snapshot();
        let of = |param| resolve_run(&snap, Some(param)).map(|r| r.map(|r| r.id));
        assert_eq!(of("all"), Ok(None));
        assert_eq!(of("latest"), Ok(Some(id)));
        let said = id.to_string();
        assert_eq!(of(&said), Ok(Some(id)));
        assert!(of("99").unwrap_err().contains("no run #99"));
        assert!(of("lastest").unwrap_err().contains("'lastest'"));
    }

    #[test]
    fn reads_an_endpoints_address() {
        assert_eq!(
            endpoint_addr("http://127.0.0.1:4567/"),
            Some(("127.0.0.1".into(), 4567))
        );
        assert_eq!(endpoint_addr("http://127.0.0.1"), None);
        assert_eq!(endpoint_addr(""), None);
    }

    #[test]
    fn decodes_chunked_http_bodies() {
        let raw = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw), "hello world");
    }
}
