//! The IAM policy for a set of permissions: one statement per resource, its
//! actions sorted, with the ARN fields AWS leaves empty kept empty.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::access::Access;

/// An IAM policy JSON document granting `access`: one statement per
/// resource, actions sorted. ARNs keep the empty region / account fields AWS
/// uses (S3, Route 53, IAM, API Gateway, Bedrock foundation models).
pub fn compile(access: &[Access]) -> String {
    let mut text =
        serde_json::to_string_pretty(&compile_value(access)).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

/// [`compile`], as a value.
pub fn compile_value(access: &[Access]) -> Value {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for item in access {
        groups
            .entry(aws_arn(&item.resource))
            .or_default()
            .insert(item.action.clone());
    }
    let mut used_sids: BTreeSet<String> = BTreeSet::new();
    let statements: Vec<Value> = groups
        .into_iter()
        .map(|(resource, actions)| {
            let actions: Vec<String> = actions.into_iter().collect();
            let base = make_sid(&actions, &resource);
            let mut sid = base.clone();
            let mut seq = 2usize;
            while !used_sids.insert(sid.clone()) {
                sid = format!("{base}{seq}");
                seq += 1;
            }
            json!({ "Sid": sid, "Effect": "Allow", "Action": actions, "Resource": resource })
        })
        .collect();
    json!({ "Version": "2012-10-17", "Statement": statements })
}

/// The statement a resource's own policy (a bucket's, a queue's, a key's, a
/// topic's) needs so `principal`, a role's or user's ARN, may do what
/// `access` needs there.
pub fn resource_statement(principal: &str, access: &[Access]) -> String {
    let actions: BTreeSet<&str> = access.iter().map(|a| a.action.as_str()).collect();
    let resources: BTreeSet<String> = access.iter().map(|a| aws_arn(&a.resource)).collect();
    let one_or_all = |items: Vec<String>| match items.len() {
        1 => Value::String(items[0].clone()),
        _ => json!(items),
    };
    let statement = json!({
        "Effect": "Allow",
        "Principal": { "AWS": principal },
        "Action": one_or_all(actions.into_iter().map(str::to_string).collect()),
        "Resource": one_or_all(resources.into_iter().collect()),
    });
    let mut text = serde_json::to_string_pretty(&statement).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

/// The caller an AWS denial names, as the ARN a resource policy allows: an
/// assumed role's session names its role.
pub fn caller(message: &str) -> Option<String> {
    let arn = message
        .split_whitespace()
        .find(|w| w.starts_with("arn:aws:"))?
        .trim_end_matches([',', '.', ';']);
    let parts: Vec<&str> = arn.splitn(6, ':').collect();
    let (account, name) = (parts.get(4)?, parts.get(5)?);
    match name.strip_prefix("assumed-role/") {
        Some(rest) => {
            let role = rest.split('/').next().filter(|r| !r.is_empty())?;
            Some(format!("arn:aws:iam::{account}:role/{role}"))
        }
        None => Some(arn.to_string()),
    }
}

/// What a policy document allows: each action of an `Allow` statement on
/// each of its resources (ignoring statements with `Condition` or `NotAction`/`NotResource`).
/// A document that is not valid JSON allows nothing.
pub fn allowed(document: &str) -> Vec<Access> {
    statements_with_effect(document, "Allow")
}

/// What a policy document explicitly denies (ignoring conditional `Deny` statements).
pub fn denied(document: &str) -> Vec<Access> {
    statements_with_effect(document, "Deny")
}

fn statements_with_effect(document: &str, effect: &str) -> Vec<Access> {
    let Ok(value) = serde_json::from_str::<Value>(document) else {
        return Vec::new();
    };
    let list = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(items) => items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        }
    };
    let statements = match &value["Statement"] {
        Value::Array(items) => items.clone(),
        one @ Value::Object(_) => vec![one.clone()],
        _ => Vec::new(),
    };
    statements
        .iter()
        .filter(|s| {
            s["Effect"] == effect
                && !s
                    .get("Condition")
                    .and_then(Value::as_object)
                    .is_some_and(|c| !c.is_empty())
        })
        .flat_map(|s| {
            let resources = list(&s["Resource"]);
            list(&s["Action"]).into_iter().flat_map(move |action| {
                resources
                    .clone()
                    .into_iter()
                    .map(move |resource| Access::new(action.clone(), resource))
            })
        })
        .collect()
}

/// A permission your code needed, and the exact resources it named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub access: Access,
    pub exact: Vec<String>,
}

/// Difference between the permissions code needed and an existing IAM policy document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyDiff {
    /// What the policy does not allow (or denies), each with the resources it
    /// does not allow it on.
    pub missing: Vec<Need>,
    /// `Allow` entries in the existing policy that matched none of the observed calls.
    pub unused: Vec<Access>,
    /// Statements that say more than can be told from the calls: with a
    /// `Condition`, a `NotAction` or a `NotResource`.
    pub not_compared: usize,
}

/// Wildcard glob matching (`*` matches any sequence, `?` matches one character).
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut back) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            pi += 1;
            back = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            back += 1;
            ti = back;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Whether the policy resource `has` covers the resource `named` in a call.
/// The local account's id and the Region the code ran in stand for the
/// policy's own, whatever those are.
fn covers_resource(has: &str, named: &str) -> bool {
    if glob(has, named) {
        return true;
    }
    fn split(s: &str) -> Option<Vec<&str>> {
        let parts: Vec<&str> = s.splitn(6, ':').collect();
        (parts.len() == 6 && parts[0] == "arn").then_some(parts)
    }
    match (split(has), split(named)) {
        (Some(has), Some(named)) => [1, 2, 5].iter().all(|&i| glob(has[i], named[i])),
        _ => false,
    }
}

/// Compare what the calls needed with an existing IAM policy JSON document.
pub fn diff(needs: &[Need], existing_document: &str) -> Result<PolicyDiff, String> {
    let existing: Value =
        serde_json::from_str(existing_document).map_err(|e| format!("not JSON: {e}"))?;
    let statements = match &existing["Statement"] {
        Value::Array(items) => items.as_slice(),
        one @ Value::Object(_) => std::slice::from_ref(one),
        _ => return Err("not an IAM policy: it has no Statement".into()),
    };
    let conditional = |s: &Value| s["Condition"].as_object().is_some_and(|c| !c.is_empty());
    let not_compared = statements
        .iter()
        .filter(|s| {
            conditional(s) || s["NotAction"] != Value::Null || s["NotResource"] != Value::Null
        })
        .count();
    let (allows, denies) = (allowed(existing_document), denied(existing_document));
    let covers = |entry: &Access, action: &str, resource: &str| {
        glob(
            &entry.action.to_ascii_lowercase(),
            &action.to_ascii_lowercase(),
        ) && covers_resource(&entry.resource, resource)
    };
    let named = |need: &Need| match need.exact.is_empty() {
        true => vec![need.access.resource.clone()],
        false => need.exact.clone(),
    };

    let mut missing = Vec::new();
    for need in needs {
        let action = &need.access.action;
        let mut exact = named(need);
        exact.retain(|resource| {
            !allows.iter().any(|a| covers(a, action, resource))
                || denies.iter().any(|d| covers(d, action, resource))
        });
        if !exact.is_empty() {
            missing.push(Need {
                access: need.access.clone(),
                exact,
            });
        }
    }
    let mut unused = Vec::new();
    for allow in &allows {
        let used = needs.iter().any(|need| {
            let mut named = named(need).into_iter();
            named.any(|resource| covers(allow, &need.access.action, &resource))
        });
        if !used && !unused.contains(allow) {
            unused.push(allow.clone());
        }
    }
    Ok(PolicyDiff {
        missing,
        unused,
        not_compared,
    })
}

/// Which fields of a service's ARNs are empty in AWS (region, account).
fn empty_fields(service: &str, resource: &str) -> (bool, bool) {
    match service {
        "s3" if resource.starts_with("accesspoint/") || resource.starts_with("outpost/") => {
            (false, false)
        }
        "s3" | "route53" => (true, true),
        "iam" | "sts" | "cloudfront" => (true, false),
        "apigateway" => (false, true),
        "bedrock" if resource.starts_with("foundation-model/") => (false, true),
        _ => (false, false),
    }
}

/// The ARN as AWS writes it: a field the service leaves empty stays empty.
fn aws_arn(arn: &str) -> String {
    let mut fields = arn.splitn(6, ':');
    let (Some("arn"), Some(partition), Some(service), Some(region), Some(account), Some(rest)) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return arn.to_string();
    };
    let (no_region, no_account) = empty_fields(service, rest);
    let region = if no_region { "" } else { region };
    let account = if no_account { "" } else { account };
    format!("arn:{partition}:{service}:{region}:{account}:{rest}")
}

fn make_sid(actions: &[String], resource: &str) -> String {
    let prefix = actions
        .first()
        .and_then(|action| action.split(':').next())
        .unwrap_or("Aws");
    // The resource part of the ARN (after the account), by its last named
    // `/` segment: `table/orders` → `Orders`, `function:f:prod` → `FunctionFProd`.
    let rest = resource.splitn(6, ':').nth(5).unwrap_or(resource);
    let tail = rest
        .rsplit('/')
        .map(|segment| segment.trim_end_matches(":*"))
        .find(|segment| !segment.is_empty() && *segment != "*")
        .map(pascal_case)
        .filter(|tail| !tail.is_empty())
        .unwrap_or_else(|| "Access".to_string());
    let clean: String = format!("{}{tail}", pascal_case(prefix))
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if clean.is_empty() {
        "AllowAccess".into()
    } else {
        clean
    }
}

fn pascal_case(input: &str) -> String {
    let mut out = String::new();
    for part in input.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;

    fn access(action: &str, resource: &str) -> Access {
        Access::new(action, resource)
    }

    #[test]
    fn reads_back_what_a_compiled_policy_allows() {
        let first = vec![access(
            "dynamodb:PutItem",
            "arn:aws:dynamodb:*:*:table/orders",
        )];
        let mut both = allowed(&compile(&first));
        assert_eq!(both, first);
        both.push(access(
            "dynamodb:PutItem",
            "arn:aws:dynamodb:*:*:table/carts",
        ));
        let mut again = allowed(&compile(&both));
        again.sort();
        both.sort();
        assert_eq!(again, both);
        assert!(
            allowed(r#"{"Statement":{"Effect":"Deny","Action":"*","Resource":"*"}}"#).is_empty()
        );
        assert!(
            allowed(
                r#"{"Statement":{"Effect":"Allow","Action":"s3:GetObject","Resource":"*","Condition":{"StringEquals":{"aws:PrincipalTag/env":"prod"}}}}"#
            )
            .is_empty()
        );
        assert!(allowed("not json").is_empty());
    }

    fn golden_access() -> Vec<Access> {
        vec![
            access("dynamodb:GetItem", "arn:aws:dynamodb:*:*:table/orders"),
            access("dynamodb:PutItem", "arn:aws:dynamodb:*:*:table/orders"),
            access("s3:GetObject", "arn:aws:s3:::shop-assets/*"),
            access("s3:ListBucket", "arn:aws:s3:::shop-assets"),
            access("sqs:SendMessage", "arn:aws:sqs:*:*:jobs"),
            access(
                "lambda:InvokeFunction",
                "arn:aws:lambda:*:*:function:thumbnailer:prod",
            ),
            access("apigateway:GET", "arn:aws:apigateway:*::/restapis/*"),
            access(
                "bedrock:InvokeModel",
                "arn:aws:bedrock:*::foundation-model/anthropic.claude-3-haiku-20240307-v1:0",
            ),
            access(
                "bedrock:InvokeModel",
                "arn:aws:bedrock:*:*:inference-profile/us.anthropic.claude-3-haiku-20240307-v1:0",
            ),
            access("iam:PassRole", "arn:aws:iam::*:role/service-role/worker"),
            access("kms:Decrypt", "arn:aws:kms:*:*:key/*"),
            access("route53:GetHostedZone", "arn:aws:route53:::hostedzone/Z123"),
            access("sts:GetSessionToken", "*"),
        ]
    }

    #[test]
    fn iam_json_matches_its_golden_file_and_keeps_empty_arn_fields() {
        let text = compile(&golden_access());
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/policy.json");
        if std::env::var_os("LENSLET_BLESS").is_some() {
            fs::write(&path, &text).expect("bless golden file");
        }
        assert_eq!(text, fs::read_to_string(&path).expect("golden file"));
        let doc: Value = serde_json::from_str(&text).expect("valid JSON");
        let resources: Vec<&str> = doc["Statement"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["Resource"].as_str().unwrap())
            .collect();
        assert!(resources.contains(&"arn:aws:s3:::shop-assets/*"));
        assert!(resources.contains(&"arn:aws:apigateway:*::/restapis/*"));
        assert!(resources.contains(&"arn:aws:iam::*:role/service-role/worker"));
    }

    #[test]
    fn says_what_a_resource_policy_needs_for_the_caller() {
        let message = "User: arn:aws:sts::000000000000:assumed-role/fn-role/resize is not authorized to perform: sqs:SendMessage on resource: arn:aws:sqs:us-east-1:000000000000:orders because no resource-based policy allows the sqs:SendMessage action";
        let who = caller(message).unwrap();
        assert_eq!(who, "arn:aws:iam::000000000000:role/fn-role");
        let text = resource_statement(
            &who,
            &[Access::new(
                "sqs:SendMessage",
                "arn:aws:sqs:us-east-1:000000000000:orders",
            )],
        );
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["Principal"]["AWS"], who);
        assert_eq!(value["Action"], "sqs:SendMessage");
        assert_eq!(
            value["Resource"],
            "arn:aws:sqs:us-east-1:000000000000:orders"
        );
        assert_eq!(
            caller("User: arn:aws:iam::000000000000:user/ci is not authorized").as_deref(),
            Some("arn:aws:iam::000000000000:user/ci")
        );
        assert!(caller("Access Denied").is_none());
    }

    #[test]
    fn diff_respects_explicit_deny_and_reports_missing_and_unused() {
        let existing = r#"{
            "Version": "2012-10-17",
            "Statement": [
                {"Effect": "Allow", "Action": ["s3:GetObject", "s3:DeleteObject", "sqs:SendMessage"], "Resource": ["arn:aws:s3:::prod/*", "arn:aws:sqs:us-east-1:000000000000:unused-q"]},
                {"Effect": "Deny", "Action": "s3:DeleteObject", "Resource": "arn:aws:s3:::prod/*"}
            ]
        }"#;
        assert_eq!(
            denied(existing),
            vec![Access::new("s3:DeleteObject", "arn:aws:s3:::prod/*")]
        );
        let need = |action: &str, resource: &str, exact: &str| Need {
            access: Access::new(action, resource),
            exact: vec![exact.to_string()],
        };
        let needed = vec![
            need(
                "dynamodb:PutItem",
                "arn:aws:dynamodb:*:*:table/orders",
                "arn:aws:dynamodb:us-east-1:000000000000:table/orders",
            ),
            need(
                "s3:DeleteObject",
                "arn:aws:s3:::prod/*",
                "arn:aws:s3:::prod/a.txt",
            ),
            need(
                "s3:GetObject",
                "arn:aws:s3:::prod/*",
                "arn:aws:s3:::prod/a.txt",
            ),
        ];
        let result = diff(&needed, existing).unwrap();
        assert_eq!(
            result
                .missing
                .iter()
                .map(|m| m.access.clone())
                .collect::<Vec<_>>(),
            vec![
                Access::new("dynamodb:PutItem", "arn:aws:dynamodb:*:*:table/orders"),
                Access::new("s3:DeleteObject", "arn:aws:s3:::prod/*"),
            ]
        );
        assert!(result.unused.contains(&Access::new(
            "sqs:SendMessage",
            "arn:aws:sqs:us-east-1:000000000000:unused-q"
        )));
    }

    /// A policy narrower than `bucket/*` that allows all the code named is
    /// neither short of anything nor too wide.
    #[test]
    fn diff_compares_the_resources_the_calls_named() {
        let policy = r#"{"Statement":[
            {"Effect":"Allow","Action":"s3:GetObject","Resource":"arn:aws:s3:::prod/in/*"},
            {"Effect":"Allow","Action":"dynamodb:GetItem","Resource":"arn:aws:dynamodb:eu-west-1:123456789012:table/orders"},
            {"Effect":"Allow","NotAction":"iam:*","Resource":"*"}]}"#;
        let need = |exact: &[&str]| Need {
            access: Access::new("s3:GetObject", "arn:aws:s3:::prod/*"),
            exact: exact
                .iter()
                .map(|e| format!("arn:aws:s3:::prod/{e}"))
                .collect(),
        };
        let table = Need {
            access: Access::new("dynamodb:GetItem", "arn:aws:dynamodb:*:*:table/orders"),
            exact: vec!["arn:aws:dynamodb:us-east-1:000000000000:table/orders".into()],
        };
        let same = diff(&[need(&["in/a", "in/b"]), table.clone()], policy).unwrap();
        assert_eq!(
            (same.missing, same.unused, same.not_compared),
            (vec![], vec![], 1)
        );
        let more = diff(&[need(&["in/a", "out/b"]), table], policy).unwrap();
        assert_eq!(more.missing, vec![need(&["out/b"])]);
        assert!(diff(&[], r#"{"hello":1}"#).is_err());
    }

    #[test]
    fn keeps_region_and_account_on_s3_access_point_arns() {
        let compiled = compile(&[Access::new(
            "s3:GetObject",
            "arn:aws:s3:us-east-1:123456789012:accesspoint/my-ap/object/*",
        )]);
        assert!(compiled.contains("arn:aws:s3:us-east-1:123456789012:accesspoint/my-ap/object/*"));
    }
}
