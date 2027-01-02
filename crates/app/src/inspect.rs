//! Local inspection API (`/_lenslet/v1/…`) and matching CLI subcommands so
//! terminal scripts and coding agents can run commands against the local AWS
//! account and read the call tree, failure diagnosis, Lambda logs, resources,
//! and least-privilege IAM policy without touching the GUI.

use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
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

/// Constant-time byte comparison for local Bearer tokens.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= (x ^ y) as usize;
    }
    std::hint::black_box(diff) == 0
}

/// Whether `headers` carries `Authorization: Bearer <expected>`.
pub fn bearer_matches(headers: &HeaderMap, expected: &str) -> bool {
    let Some(raw) = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, provided)) = raw.trim().split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer")
        && constant_time_eq(provided.trim().as_bytes(), expected.as_bytes())
}

/// Serve a local inspection request under `/_lenslet/v1/…`.
/// Rejects browser cross-origin requests, unauthenticated requests, and
/// unexpected HTTP methods.
pub async fn handle(
    method: &Method,
    uri: &http::Uri,
    headers: &HeaderMap,
    body: &[u8],
    token: &str,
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
    if !token.is_empty() && !bearer_matches(headers, token) {
        return json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "unauthorized: missing or invalid Bearer token" }),
        );
    }

    let full_path = uri.path_and_query().map_or(uri.path(), |pq| pq.as_str());
    let path = uri.path();

    // Isolated external run lifecycle (`lenslet run -- <cmd>`).
    if path == "/_lenslet/v1/runs/start" {
        if method != Method::POST {
            return json_response(
                StatusCode::METHOD_NOT_ALLOWED,
                json!({ "error": "use POST for /_lenslet/v1/runs/start" }),
            );
        }
        let Ok(v) = serde_json::from_slice::<Value>(body) else {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "expected JSON body with 'command'" }),
            );
        };
        let command = v["command"].as_str().unwrap_or("").trim().to_string();
        if command.is_empty() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "'command' must not be empty" }),
            );
        }
        let dir = v["dir"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(PathBuf::from);
        let (run_id, access_key) = session.start_external_run(command, dir);
        return json_response(
            StatusCode::OK,
            json!({
                "runId": run_id,
                "accessKeyId": access_key,
            }),
        );
    }
    if let Some(rest) = path
        .strip_prefix("/_lenslet/v1/runs/")
        .and_then(|s| s.strip_suffix("/end"))
    {
        if method != Method::POST {
            return json_response(
                StatusCode::METHOD_NOT_ALLOWED,
                json!({ "error": "use POST for /_lenslet/v1/runs/{id}/end" }),
            );
        }
        let Ok(run_id) = rest.parse::<u64>() else {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("invalid run id: {rest}") }),
            );
        };
        let Ok(v) = serde_json::from_slice::<Value>(body) else {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "expected JSON body with 'exit'" }),
            );
        };
        let exit = v["exit"].as_i64().unwrap_or(1) as i32;
        let printed = v["printed"].as_str().unwrap_or("").to_string();
        if !session.end_external_run(run_id, exit, printed) {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": format!("run #{run_id} not found") }),
            );
        }
        return json_response(StatusCode::OK, json!({ "ok": true }));
    }

    if method != Method::GET {
        return json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "error": "read-only endpoint: use GET" }),
        );
    }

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
            // Enrich with compact live emulator state for the root call's resource (if present).
            let resource_state = root_resource_state(emulator, &snap, diag.root).await;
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
                    "resourceState": resource_state,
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
            let by_role = lenslet_core::wire::query_param(full_path, "by_role")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            if by_role {
                let roles = policy_by_role(&snap, selected_run.map(|r| r.id));
                return json_response(StatusCode::OK, json!({ "roles": roles }));
            }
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
        "/_lenslet/v1/resource" => {
            let Some(service) =
                lenslet_core::wire::query_param(full_path, "service").filter(|s| !s.is_empty())
            else {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "missing required query parameter: service" }),
                );
            };
            let Some(name) =
                lenslet_core::wire::query_param(full_path, "name").filter(|s| !s.is_empty())
            else {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "missing required query parameter: name" }),
                );
            };
            let region = lenslet_core::wire::query_param(full_path, "region");
            let found = find_resource(&snap, &service, &name, region.as_deref());
            let Some((svc, res)) = found else {
                return json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": format!("resource {service}/{name} not found") }),
                );
            };
            let contents = crate::resources::contents(emulator, svc, res).await;
            json_response(
                StatusCode::OK,
                json!({
                    "service": svc,
                    "name": res.name,
                    "id": res.id,
                    "region": res.region.as_deref().unwrap_or(crate::engine::REGION),
                    "fields": contents.fields.iter().map(|(k, v)| json!({
                        "name": k,
                        "value": v,
                    })).collect::<Vec<_>>(),
                    "columns": contents.columns,
                    "rows": contents.rows,
                    "truncated": contents.truncated,
                    "text": contents.text,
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
                    "/_lenslet/v1/resources",
                    "/_lenslet/v1/resource",
                    "/_lenslet/v1/runs/start",
                    "/_lenslet/v1/runs/{id}/end"
                ]
            }),
        ),
    }
}

/// Find a resource in `snap` by service, name/id, and optional region.
fn find_resource<'a>(
    snap: &'a Snapshot,
    service: &str,
    name: &str,
    region: Option<&str>,
) -> Option<(&'static str, &'a crate::session::Resource)> {
    let matches_svc = |gsvc: &str| {
        gsvc.eq_ignore_ascii_case(service)
            || (gsvc == "apigateway"
                && (service.eq_ignore_ascii_case("execute-api")
                    || service.eq_ignore_ascii_case("apigatewayv2")))
    };
    for group in snap.resources.iter().filter(|g| matches_svc(g.service)) {
        for item in &group.items {
            let item_region = item.region.as_deref().unwrap_or(crate::engine::REGION);
            if let Some(want_region) = region
                && !item_region.eq_ignore_ascii_case(want_region)
            {
                continue;
            }
            if item.name == name
                || item.id == name
                || (group.service == "ssm"
                    && item.name.trim_start_matches('/') == name.trim_start_matches('/'))
            {
                return Some((group.service, item));
            }
        }
    }
    None
}

/// Compact live emulator state for the root call's resource, when present.
async fn root_resource_state(
    emulator: &Emulator,
    snap: &Snapshot,
    root_seq: usize,
) -> Option<Value> {
    let root = snap.calls.iter().find(|c| c.seq == root_seq)?;
    let name = crate::diagnosis::name_of(root)?;
    let (svc, res) = find_resource(snap, &root.service, &name, root.region.as_deref())?;
    let contents = crate::resources::contents(emulator, svc, res).await;
    Some(json!({
        "service": svc,
        "name": res.name,
        "region": res.region.as_deref().unwrap_or(crate::engine::REGION),
        "fields": contents.fields.iter().take(12).map(|(k, v)| json!({
            "name": k,
            "value": v,
        })).collect::<Vec<_>>(),
        "rowCount": contents.rows.len(),
        "truncated": contents.truncated,
    }))
}

/// Group compiled least-privilege IAM policies by assumed role / Lambda role / caller.
fn policy_by_role(snap: &Snapshot, run_id: Option<u64>) -> serde_json::Map<String, Value> {
    let mut key_to_role: HashMap<String, String> = HashMap::new();
    let mut fn_to_role: HashMap<String, String> = HashMap::new();
    let mut call_by_id: HashMap<u64, &Call> = HashMap::with_capacity(snap.calls.len());

    for c in snap.calls.iter() {
        call_by_id.insert(c.id, c.as_ref());
        if c.service == "sts" && c.operation == "AssumeRole" && !c.failed() {
            let role = lenslet_core::wire::form_field(&c.request.body, "RoleArn").or_else(|| {
                serde_json::from_str::<Value>(&c.request.body)
                    .ok()
                    .and_then(|v| v["RoleArn"].as_str().map(str::to_string))
            });
            let ak = xml_tag(&c.response.body, "AccessKeyId").or_else(|| {
                serde_json::from_str::<Value>(&c.response.body)
                    .ok()
                    .and_then(|v| v["Credentials"]["AccessKeyId"].as_str().map(str::to_string))
            });
            if let (Some(role), Some(ak)) = (role, ak) {
                key_to_role.insert(ak, role);
            }
        } else if c.service == "lambda"
            && matches!(
                c.operation.as_str(),
                "CreateFunction" | "UpdateFunctionConfiguration"
            )
            && !c.failed()
            && let Ok(v) = serde_json::from_str::<Value>(&c.request.body)
            && let Some(role) = v["Role"].as_str()
        {
            if let Some(name) = v["FunctionName"].as_str().or_else(|| c.target.as_deref())
                && !name.is_empty()
            {
                fn_to_role.insert(name.to_string(), role.to_string());
            }
        }
    }

    let mut grouped: BTreeMap<String, Vec<lenslet_core::access::Access>> = BTreeMap::new();
    for c in snap.calls.iter() {
        if run_id.is_some_and(|rid| c.run != Some(rid)) || c.access.is_empty() {
            continue;
        }
        let principal = principal_of(c, &call_by_id, &key_to_role, &fn_to_role);
        grouped
            .entry(principal)
            .or_default()
            .extend(c.access.iter().cloned());
    }

    let mut out = serde_json::Map::new();
    for (role, accesses) in grouped {
        out.insert(role, lenslet_core::policy::compile_value(&accesses));
    }
    out
}

fn xml_tag(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let rest = body.split(&open).nth(1)?;
    let val = rest.split(&close).next()?.trim();
    (!val.is_empty()).then(|| val.to_string())
}

fn principal_of(
    call: &Call,
    by_id: &HashMap<u64, &Call>,
    key_to_role: &HashMap<String, String>,
    fn_to_role: &HashMap<String, String>,
) -> String {
    if let Some(key) = call.key.as_deref()
        && let Some(role) = key_to_role.get(key)
    {
        return role.clone();
    }
    let mut cur = call.parent;
    let mut hops = 0usize;
    while let Some(pid) = cur
        && hops < 32
    {
        hops += 1;
        let Some(parent) = by_id.get(&pid) else {
            break;
        };
        if parent.service == "lambda"
            && parent.operation == "Invoke"
            && let Some(fname) = parent.target.as_deref()
            && !fname.is_empty()
        {
            return fn_to_role
                .get(fname)
                .cloned()
                .unwrap_or_else(|| format!("lambda:{fname}"));
        }
        cur = parent.parent;
    }
    if let Some(msg) = call.failure.as_ref().and_then(|f| f.message.as_deref())
        && let Some(caller) = lenslet_core::policy::caller(msg)
    {
        return caller;
    }
    "caller".to_string()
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
            .is_some_and(|w| READ_SUBCOMMANDS.contains(&w) || w == "help" || w.starts_with('-'))
}

/// Read-only inspection subcommands (excluded when selecting the latest code run).
const READ_SUBCOMMANDS: &[&str] = &[
    "status",
    "diagnosis",
    "calls",
    "call",
    "policy",
    "resources",
];

/// All CLI subcommands dispatched before opening the GUI window.
const SUBCOMMANDS: &[&str] = &[
    "status",
    "diagnosis",
    "calls",
    "call",
    "policy",
    "resources",
    "run",
    "mcp",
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
  lenslet run [--json] -- <CMD> [ARGS…]  Run a command against Lenslet with isolated run diagnosis
  lenslet mcp                            Run Lenslet's read-only MCP stdio server for coding agents
  lenslet status [--json]                Summary of the running Lenslet session
  lenslet diagnosis [--run all|latest|N] [--json]
                                         Root-cause chain, error, resource state, and Lambda logs
  lenslet calls [--failed] [--service S] [--region R] [--limit N] [--run all|latest|N] [--json]
                                         Recent AWS calls recorded by Lenslet
  lenslet call <SEQ> [--json]            Full request/response detail for one call
  lenslet policy [--run all|latest|N] [--by-role] [--diff <EXISTING.json>] [--json]
                                         Least-privilege IAM policy, per-role split, or policy diff
  lenslet resources [--json]             Resources currently in the local account

ENVIRONMENT:
  LENSLET_PORT       Port to listen on or query (default: {}; without it, the
                     window of the project you are in is asked)
  LENSLET_ENDPOINT   Full loopback endpoint URL to query (e.g. http://127.0.0.1:4510)
  LENSLET_TOKEN      Bearer token for /_lenslet/v1/* (auto-loaded from the window file)",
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

fn token_for_port(port: u16) -> Option<String> {
    if let Ok(tok) = std::env::var("LENSLET_TOKEN") {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    crate::account::kept_dir().and_then(|base| crate::windows::read_token(&base, port))
}

/// The window to ask and its local Bearer token: the one named (by
/// `LENSLET_ENDPOINT`, which its own terminal sets, or `LENSLET_PORT`), else
/// the first that answers of the ones open, this folder's project's before
/// others'.
fn resolve_window() -> Result<((String, u16), Option<String>), String> {
    if let Ok(url) = std::env::var("LENSLET_ENDPOINT") {
        let addr = endpoint_addr(&url)
            .ok_or_else(|| format!("LENSLET_ENDPOINT is not an endpoint: '{url}'"))?;
        let token = token_for_port(addr.1);
        return Ok((addr, token));
    }
    let local = |port| ("127.0.0.1".to_string(), port);
    if let Ok(port) = std::env::var("LENSLET_PORT") {
        let port: u16 = port
            .parse()
            .map_err(|_| format!("LENSLET_PORT is not a port: '{port}'"))?;
        return Ok((local(port), token_for_port(port)));
    }
    let base = crate::account::kept_dir();
    let windows = base
        .as_deref()
        .map(crate::windows::announced)
        .unwrap_or_default();
    let here = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .unwrap_or_default();
    for port in crate::windows::ports(&windows, &here) {
        let addr = local(port);
        let token = base
            .as_deref()
            .and_then(|b| crate::windows::read_token(b, port))
            .or_else(|| {
                std::env::var("LENSLET_TOKEN")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        // Another program can have the default port, or a closed window's.
        if http_request(
            &addr,
            "GET",
            "/_lenslet/v1/status",
            None,
            token.as_deref(),
            Duration::from_secs(2),
        )
        .is_ok_and(|(status, body)| {
            status == 200
                && serde_json::from_str::<Value>(&body).is_ok_and(|v| v["endpoint"].is_string())
        }) {
            return Ok((addr, token));
        }
    }
    Err("no Lenslet window is open (is Lenslet running? set LENSLET_PORT to its port)".into())
}

/// Authenticated GET against the discovered Lenslet window (shared by CLI and MCP).
pub(crate) fn query_window(path: &str) -> Result<(u16, String), String> {
    let (addr, token) = resolve_window()?;
    http_request(
        &addr,
        "GET",
        path,
        None,
        token.as_deref(),
        Duration::from_secs(10),
    )
}

fn http_request(
    (host, port): &(String, u16),
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    token: Option<&str>,
    read_timeout: Duration,
) -> Result<(u16, String), String> {
    let addr_str = format!("{host}:{port}");
    let sock_addr = addr_str
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
        .ok_or_else(|| format!("invalid Lenslet address: {addr_str}"))?;
    let mut stream =
        TcpStream::connect_timeout(&sock_addr, Duration::from_millis(500)).map_err(|_| {
            format!(
                "cannot reach Lenslet at http://{addr_str} (is Lenslet running? set LENSLET_PORT if on another port)"
            )
        })?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr_str}\r\nUser-Agent: lenslet-cli/{}\r\nConnection: close\r\n",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(tok) = token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(bytes) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write error: {e}"))?;
    if let Some(bytes) = body {
        stream
            .write_all(bytes)
            .map_err(|e| format!("write error: {e}"))?;
    }
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read error: {e}"))?;
    let Some(split) = find_bytes(&raw, b"\r\n\r\n") else {
        return Err("invalid HTTP response from Lenslet".into());
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let raw_body = &raw[split + 4..];
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);
    // Decode chunked transfer-encoding on raw bytes BEFORE UTF-8 decoding so
    // multi-byte characters split across chunks never panic or corrupt.
    let chunked = head.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked {
        String::from_utf8_lossy(&decode_chunked(raw_body)).into_owned()
    } else {
        String::from_utf8_lossy(raw_body).into_owned()
    };
    Ok((status, body))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_chunked(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some(crlf) = find_bytes(rest, b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..crlf]);
        let after = &rest[crlf + 2..];
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if len == 0 || after.len() < len {
            break;
        }
        out.extend_from_slice(&after[..len]);
        rest = after[len..].strip_prefix(b"\r\n").unwrap_or(&after[len..]);
    }
    out
}

/// Percent-encode a single query parameter value.
pub(crate) fn encode_query_value(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn is_valid_seq(seq: &str) -> bool {
    !seq.is_empty() && seq.bytes().all(|b| b.is_ascii_digit())
}

fn exec_subcommand(cmd: &str, args: &[String]) -> i32 {
    if cmd == "run" {
        return exec_run(args);
    }
    if cmd == "mcp" {
        return crate::mcp::run();
    }

    let mut as_json = false;
    let mut failed = false;
    let mut by_role = false;
    let mut diff_path: Option<String> = None;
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
            "--by-role" => by_role = true,
            "--diff" if i + 1 < args.len() => {
                i += 1;
                diff_path = Some(args[i].clone());
            }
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

    let service = service.as_deref().map(encode_query_value);
    let region = region.as_deref().map(encode_query_value);
    let run = run.as_deref().map(encode_query_value);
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
            if !is_valid_seq(seq) {
                eprintln!(
                    "lenslet call: invalid call sequence '{seq}' (must be a positive integer)"
                );
                return 2;
            }
            format!("/_lenslet/v1/calls/{seq}")
        }
        "policy" => {
            let mut q = Vec::new();
            if let Some(r) = run {
                q.push(format!("run={r}"));
            }
            if by_role && diff_path.is_none() {
                q.push("by_role=true".to_string());
            }
            if q.is_empty() {
                "/_lenslet/v1/policy".to_string()
            } else {
                format!("/_lenslet/v1/policy?{}", q.join("&"))
            }
        }
        "resources" => "/_lenslet/v1/resources".to_string(),
        _ => return 2,
    };

    let (status, body) = match query_window(&path) {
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

    if cmd == "policy"
        && let Some(existing_file) = diff_path
    {
        return print_policy_diff(&body, &existing_file, as_json);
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

fn print_policy_diff(compiled_policy: &str, existing_file: &str, as_json: bool) -> i32 {
    let existing = match std::fs::read_to_string(existing_file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("lenslet policy --diff: cannot read '{existing_file}': {e}");
            return 1;
        }
    };
    let needed = lenslet_core::policy::allowed(compiled_policy);
    let diff = match lenslet_core::policy::diff(&needed, &existing) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("lenslet policy --diff: {e}");
            return 1;
        }
    };
    if as_json {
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
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into())
        );
        return 0;
    }
    if diff.missing.is_empty() && diff.unused.is_empty() {
        println!("Policy matches observed permissions (0 missing, 0 unused).");
        return 0;
    }
    if !diff.missing.is_empty() {
        println!("Missing (needed by code, not allowed or explicitly denied):");
        for a in &diff.missing {
            println!("  + {} on {}", a.action, a.resource);
        }
    }
    if !diff.unused.is_empty() {
        println!("Unused (allowed in policy, not observed):");
        for a in &diff.unused {
            println!("  - {} on {}", a.action, a.resource);
        }
    }
    0
}

const RUN_OUTPUT_CAP: usize = 64 * 1024;

/// Run an arbitrary command against the running Lenslet window with an
/// isolated run ID & access key, printing concise diagnosis on failure.
fn exec_run(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--json" => {
                as_json = true;
                idx += 1;
            }
            "--" => {
                idx += 1;
                break;
            }
            _ => break,
        }
    }
    let Some(program) = args.get(idx) else {
        eprintln!("lenslet run: expected a command (e.g. `lenslet run -- pytest`)");
        return 2;
    };
    let cmd_args = &args[idx + 1..];
    let display_cmd = std::iter::once(program.as_str())
        .chain(cmd_args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");

    let (addr, token) = match resolve_window() {
        Ok(found) => found,
        Err(e) => {
            eprintln!("lenslet run: {e}");
            return 1;
        }
    };
    let endpoint = format!("http://{}:{}", addr.0, addr.1);
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let start_body = serde_json::to_vec(&json!({
        "command": display_cmd,
        "dir": cwd,
    }))
    .unwrap_or_default();
    let (status, body) = match http_request(
        &addr,
        "POST",
        "/_lenslet/v1/runs/start",
        Some(&start_body),
        token.as_deref(),
        Duration::from_secs(5),
    ) {
        Ok(res) => res,
        Err(e) => {
            eprintln!("lenslet run: {e}");
            return 1;
        }
    };
    if status >= 400 {
        eprintln!("lenslet run: failed to start run ({status}): {body}");
        return 1;
    }
    let Ok(started) = serde_json::from_str::<Value>(&body) else {
        eprintln!("lenslet run: invalid start response from Lenslet");
        return 1;
    };
    let (Some(run_id), Some(access_key)) =
        (started["runId"].as_u64(), started["accessKeyId"].as_str())
    else {
        eprintln!("lenslet run: missing runId/accessKeyId from Lenslet");
        return 1;
    };

    let mut command = Command::new(program);
    command
        .args(cmd_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AWS_ENDPOINT_URL", &endpoint)
        .env("LENSLET_ENDPOINT", &endpoint)
        .env("AWS_ACCESS_KEY_ID", access_key)
        .env("AWS_SECRET_ACCESS_KEY", "lenslet")
        .env("AWS_REGION", crate::engine::REGION)
        .env("AWS_DEFAULT_REGION", crate::engine::REGION)
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "false")
        .env("AWS_PAGER", "");
    if let Some(tok) = token.as_deref() {
        command.env("LENSLET_TOKEN", tok);
    }

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            let end_body = serde_json::to_vec(&json!({
                "exit": 127,
                "printed": format!("failed to spawn {program}: {e}"),
            }))
            .unwrap_or_default();
            let _ = http_request(
                &addr,
                "POST",
                &format!("/_lenslet/v1/runs/{run_id}/end"),
                Some(&end_body),
                token.as_deref(),
                Duration::from_secs(5),
            );
            eprintln!("lenslet run: failed to start '{program}': {e}");
            return 127;
        }
    };

    let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
    let pump = |mut reader: Box<dyn Read + Send>, to_stderr: bool, buf: Arc<Mutex<Vec<u8>>>| {
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let slice = &chunk[..n];
                        if to_stderr {
                            let _ = std::io::stderr().write_all(slice);
                            let _ = std::io::stderr().flush();
                        } else {
                            let _ = std::io::stdout().write_all(slice);
                            let _ = std::io::stdout().flush();
                        }
                        if let Ok(mut guard) = buf.lock() {
                            guard.extend_from_slice(slice);
                            if guard.len() > RUN_OUTPUT_CAP {
                                let drop_n = guard.len() - RUN_OUTPUT_CAP;
                                guard.drain(..drop_n);
                            }
                        }
                    }
                }
            }
        })
    };
    let t_out = child
        .stdout
        .take()
        .map(|s| pump(Box::new(s), as_json, Arc::clone(&captured)));
    let t_err = child
        .stderr
        .take()
        .map(|s| pump(Box::new(s), true, Arc::clone(&captured)));

    let exit_code = match child.wait() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("lenslet run: wait error: {e}");
            1
        }
    };
    if let Some(t) = t_out {
        let _ = t.join();
    }
    if let Some(t) = t_err {
        let _ = t.join();
    }

    let printed = captured
        .lock()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let end_body = serde_json::to_vec(&json!({
        "exit": exit_code,
        "printed": printed,
    }))
    .unwrap_or_default();
    let _ = http_request(
        &addr,
        "POST",
        &format!("/_lenslet/v1/runs/{run_id}/end"),
        Some(&end_body),
        token.as_deref(),
        Duration::from_secs(5),
    );

    if as_json || exit_code != 0 {
        if let Ok((200, diag_body)) = http_request(
            &addr,
            "GET",
            &format!("/_lenslet/v1/diagnosis?run={run_id}"),
            None,
            token.as_deref(),
            Duration::from_secs(10),
        ) {
            if as_json {
                println!("{diag_body}");
            } else if let Ok(v) = serde_json::from_str::<Value>(&diag_body) {
                let has_signal = !v["cause"].is_null()
                    || v["tests"].as_array().is_some_and(|t| !t.is_empty())
                    || v["run"]["reachedAws"] == true;
                if has_signal {
                    eprintln!("\n--- Lenslet diagnosis (run #{run_id}) ---");
                    print_diagnosis_to(&v, &mut std::io::stderr());
                }
            }
        }
    }

    exit_code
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
    print_diagnosis_to(v, &mut std::io::stdout());
}

fn print_diagnosis_to(v: &Value, out: &mut dyn Write) {
    if let Some(run) = v["run"].as_object() {
        let _ = writeln!(
            out,
            "Run #{}: {}",
            run.get("id").and_then(Value::as_u64).unwrap_or(0),
            run.get("command").and_then(Value::as_str).unwrap_or("")
        );
        let own = run.get("ownKeyCalls").and_then(Value::as_u64).unwrap_or(0);
        if own > 0 {
            let _ = writeln!(
                out,
                "Note: {own} calls came in while it ran that may be another program's, and are not counted as its (see --run all)."
            );
        }
    }
    // Each failed test, and why: the chain is the first one's that has one.
    let tests = v["tests"].as_array().map_or(&[][..], |t| t);
    if !tests.is_empty() {
        let _ = writeln!(out, "Failed tests:");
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
            let _ = writeln!(
                out,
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
        let _ = writeln!(
            out,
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
    let _ = writeln!(
        out,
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
        let _ = writeln!(out, "  {reason}");
    }
    if let Some(said) = v["waiting"]["summary"].as_str() {
        let _ = writeln!(out, "  {said}");
    }
    // Said beside the cause: the code or the permissions of then.
    let left = &v["cause"]["left"];
    if let (true, Some(summary), Some(reason)) = (
        v["cause"]["summary"] != left["summary"],
        left["summary"].as_str(),
        left["reason"].as_str(),
    ) {
        let _ = writeln!(out, "  {summary}: {reason}");
    }
    if let Some(rs) = v["resourceState"].as_object() {
        let svc = rs.get("service").and_then(Value::as_str).unwrap_or("");
        let name = rs.get("name").and_then(Value::as_str).unwrap_or("");
        let rows = rs.get("rowCount").and_then(Value::as_u64).unwrap_or(0);
        let _ = writeln!(out, "Resource state ({svc}/{name}, {rows} rows):");
        for f in rs
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(6)
        {
            let _ = writeln!(
                out,
                "  {}: {}",
                f["name"].as_str().unwrap_or(""),
                f["value"].as_str().unwrap_or("")
            );
        }
    }
    if let Some(chain) = v["chain"].as_array() {
        let _ = writeln!(out, "Chain:");
        for (i, c) in chain.iter().enumerate() {
            let indent = "  ".repeat(i + 1);
            let target = c["target"].as_str().unwrap_or("");
            let code = c["failure"]["code"].as_str().unwrap_or("");
            let msg = c["failure"]["message"].as_str().unwrap_or("");
            if c["undelivered"].is_object() {
                let _ = writeln!(
                    out,
                    "{indent}#{} {}.{} {target} [not delivered]",
                    c["seq"].as_u64().unwrap_or(0),
                    c["service"].as_str().unwrap_or(""),
                    c["operation"].as_str().unwrap_or(""),
                );
                continue;
            }
            let _ = writeln!(
                out,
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
        let _ = writeln!(out, "Before that:");
        for other in others {
            let _ = writeln!(
                out,
                "  #{} {}",
                other["root"].as_u64().unwrap_or(0),
                other["cause"]["summary"].as_str().unwrap_or("Call failed")
            );
        }
    }
    if let Some(logs) = v["functionLogs"].as_array()
        && !logs.is_empty()
    {
        let _ = writeln!(out, "Function logs:");
        for line in logs {
            let _ = writeln!(out, "  {}", line.as_str().unwrap_or(""));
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
            "lenslet run -- pytest",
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
    fn decodes_chunked_http_bodies_and_split_utf8() {
        let raw = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw), b"hello world");
        // Multi-byte UTF-8 character (`中` = E4 B8 AD) split across chunk boundaries.
        let mut split = Vec::new();
        split.extend_from_slice(b"2\r\n");
        split.extend_from_slice(&[0xE4, 0xB8]);
        split.extend_from_slice(b"\r\n1\r\n");
        split.extend_from_slice(&[0xAD]);
        split.extend_from_slice(b"\r\n0\r\n\r\n");
        assert_eq!(String::from_utf8(decode_chunked(&split)).unwrap(), "中");
    }

    #[test]
    fn bearer_auth_and_seq_validation() {
        let mut headers = HeaderMap::new();
        assert!(!bearer_matches(&headers, "secret-token"));
        headers.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_static("Bearer wrong"),
        );
        assert!(!bearer_matches(&headers, "secret-token"));
        headers.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_static("Bearer secret-token"),
        );
        assert!(bearer_matches(&headers, "secret-token"));

        assert!(is_valid_seq("42"));
        assert!(!is_valid_seq(""));
        assert!(!is_valid_seq("1 HTTP/1.1\r\nHost: evil"));
        assert!(!is_valid_seq("-1"));
    }
}
