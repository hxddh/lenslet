//! An account as a file: the calls that made it, in order, to send again to
//! a new engine. Saving the account keeps it past quitting; opening one
//! builds it again.
//!
//! The window also keeps the account it has in a file of its own, a few
//! seconds after each change, and offers it back the next time Lenslet
//! starts: never opened unasked.

use crate::session::Sent;

/// What a saved account says it is.
const KIND: &str = "lenslet-account";
const VERSION: u64 = 1;

/// The account that `log` made, as JSON.
pub fn to_json(log: &[Sent]) -> String {
    let calls: Vec<serde_json::Value> = log
        .iter()
        .map(|s| {
            // A value that is not text (bytes past ASCII) goes as hex.
            let headers: Vec<serde_json::Value> = s
                .headers
                .iter()
                .map(|(n, v)| match v.to_str() {
                    Ok(text) => serde_json::json!([n.as_str(), text]),
                    Err(_) => serde_json::json!([n.as_str(), "", hex(v.as_bytes())]),
                })
                .collect();
            let mut call = serde_json::json!({
                "at": s.at_ms,
                "method": s.method.as_str(),
                "uri": s.uri.to_string(),
                "headers": headers,
            });
            match std::str::from_utf8(&s.body) {
                Ok(text) => call["body"] = text.into(),
                Err(_) => call["bodyHex"] = hex(&s.body).into(),
            }
            if !s.issued.is_empty() {
                call["issued"] = s.issued.clone().into();
            }
            if let Some(role) = &s.grant {
                call["grant"] = role.as_str().into();
            }
            if let Some(target) = &s.fix {
                call["fix"] = target.as_str().into();
            }
            call
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "kind": KIND,
        "version": VERSION,
        "calls": calls,
    }))
    .unwrap_or_default()
}

/// The calls a saved account holds, in order.
pub fn from_json(text: &str) -> Result<Vec<Sent>, String> {
    let not_one = || "This file is not a saved Lenslet account.".to_string();
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| not_one())?;
    if value["kind"] != KIND {
        return Err(not_one());
    }
    if value["version"].as_u64().is_none_or(|v| v > VERSION) {
        return Err("This account was saved by a newer Lenslet.".into());
    }
    let calls = value["calls"].as_array().ok_or_else(not_one)?;
    calls
        .iter()
        .map(|c| {
            let method = c["method"]
                .as_str()
                .and_then(|m| http::Method::from_bytes(m.as_bytes()).ok())
                .ok_or_else(not_one)?;
            let uri = c["uri"]
                .as_str()
                .and_then(|u| u.parse::<http::Uri>().ok())
                .ok_or_else(not_one)?;
            let mut headers = http::HeaderMap::new();
            for pair in c["headers"].as_array().into_iter().flatten() {
                let Some(name) = pair[0]
                    .as_str()
                    .and_then(|n| http::HeaderName::from_bytes(n.as_bytes()).ok())
                else {
                    continue;
                };
                let value = match pair.get(2).and_then(|h| h.as_str()) {
                    Some(h) => unhex(h).and_then(|b| http::HeaderValue::from_bytes(&b).ok()),
                    None => pair[1]
                        .as_str()
                        .and_then(|v| http::HeaderValue::from_str(v).ok()),
                };
                if let Some(value) = value {
                    headers.append(name, value);
                }
            }
            let body = match (c["body"].as_str(), c["bodyHex"].as_str()) {
                (Some(text), _) => bytes::Bytes::from(text.to_string()),
                (None, Some(h)) => bytes::Bytes::from(unhex(h).ok_or_else(not_one)?),
                (None, None) => bytes::Bytes::new(),
            };
            let text = |name: &str| c[name].as_str().map(str::to_string);
            Ok(Sent {
                at_ms: c["at"].as_u64().unwrap_or_default(),
                method,
                uri,
                headers,
                body,
                issued: c["issued"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect(),
                grant: text("grant"),
                fix: text("fix"),
            })
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = text.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    bytes
        .chunks(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

/// Where the window keeps its account: the system's place for an app's
/// data (`~/Library/Application Support/Lenslet` on macOS, the XDG data
/// folder on Linux, `%APPDATA%\Lenslet` on Windows).
pub fn kept_dir() -> Option<std::path::PathBuf> {
    let env = |name| std::env::var_os(name).map(std::path::PathBuf::from);
    if cfg!(target_os = "macos") {
        Some(env("HOME")?.join("Library/Application Support/Lenslet"))
    } else if cfg!(windows) {
        Some(env("APPDATA")?.join("Lenslet"))
    } else {
        Some(
            env("XDG_DATA_HOME")
                .filter(|p| p.is_absolute())
                .or_else(|| Some(env("HOME")?.join(".local/share")))?
                .join("lenslet"),
        )
    }
}

/// The account kept as Lenslet last ran, set aside (renamed) so that this
/// run's keeping does not write over it: its path, and when it was saved.
/// A run that changed nothing kept nothing new: the one set aside before is
/// still the last.
pub fn set_aside_last(
    dir: &std::path::Path,
) -> Option<(std::path::PathBuf, std::time::SystemTime)> {
    let last = dir.join("account.json");
    let previous = dir.join("previous-account.json");
    if last.exists() {
        std::fs::rename(&last, &previous).ok()?;
    }
    let saved = std::fs::metadata(&previous)
        .and_then(|m| m.modified())
        .ok()?;
    Some((previous, saved))
}

/// The right to keep the account in `dir`, for one window at a time: held
/// while the returned lock is open; `None` while another window holds it.
pub fn claim(dir: &std::path::Path) -> Option<std::fs::File> {
    private_dir(dir).ok()?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("keeping.lock"))
        .ok()?;
    lock.try_lock().ok()?;
    Some(lock)
}

/// Keep the account `log` made in `dir`, replacing what was kept: written
/// beside it, then moved into place, readable by its owner only (it holds
/// what the calls sent: a secret's value, a parameter). An empty account
/// removes it.
pub fn keep(dir: &std::path::Path, log: &[Sent]) -> std::io::Result<()> {
    let kept = dir.join("account.json");
    if log.is_empty() {
        return match std::fs::remove_file(&kept) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    private_dir(dir)?;
    let writing = dir.join("account.json.part");
    let _ = std::fs::remove_file(&writing);
    let mut file = private_file(&writing)?;
    std::io::Write::write_all(&mut file, to_json(log).as_bytes())?;
    drop(file);
    std::fs::rename(&writing, &kept)
}

fn private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_comes_back_as_it_was_saved() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-amz-target",
            "DynamoDB_20120810.CreateTable".parse().unwrap(),
        );
        headers.insert(
            "x-amz-meta-name",
            http::HeaderValue::from_bytes("café".as_bytes()).unwrap(),
        );
        let log = vec![
            Sent {
                at_ms: 1,
                method: http::Method::POST,
                uri: "/".parse().unwrap(),
                headers,
                body: bytes::Bytes::from_static(b"{\"TableName\":\"orders\"}"),
                issued: Vec::new(),
                grant: Some("fn-role".into()),
                fix: None,
            },
            Sent {
                at_ms: 2,
                method: http::Method::PUT,
                uri: "/shop/logo.png".parse().unwrap(),
                headers: http::HeaderMap::new(),
                body: bytes::Bytes::from_static(&[0x89, 0x50, 0xff, 0x00]),
                issued: vec!["upload-1234".into()],
                grant: None,
                fix: None,
            },
        ];
        let back = from_json(&to_json(&log)).expect("reads back");
        assert_eq!(back.len(), 2);
        assert_eq!(
            back[0].headers.get("x-amz-target").unwrap(),
            "DynamoDB_20120810.CreateTable"
        );
        assert_eq!(back[0].body, log[0].body);
        assert_eq!(
            back[0].headers.get("x-amz-meta-name").unwrap().as_bytes(),
            "café".as_bytes()
        );
        assert_eq!(back[1].body, log[1].body);
        assert_eq!(back[1].uri.path(), "/shop/logo.png");
        // What Lenslet allowed, and the ids the account made up, are kept.
        assert_eq!(back[0].grant.as_deref(), Some("fn-role"));
        assert_eq!(back[1].issued, vec!["upload-1234".to_string()]);
        assert!(back[0].issued.is_empty() && back[1].grant.is_none());
        assert!(from_json("{\"kind\":\"something else\"}").is_err());
    }

    #[test]
    fn keeps_the_account_and_sets_last_times_aside() {
        let dir = std::env::temp_dir().join(format!("lenslet-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let request = http::Request::builder()
            .method("PUT")
            .uri("/bucket")
            .body(bytes::Bytes::new())
            .unwrap();
        let log = vec![crate::session::Sent::of(&request, 1)];
        keep(&dir, &log).unwrap();
        assert!(dir.join("account.json").exists());
        // Set aside for the next run, which offers it back.
        let (previous, _) = set_aside_last(&dir).expect("kept last time");
        assert_eq!(
            from_json(&std::fs::read_to_string(&previous).unwrap())
                .unwrap()
                .len(),
            1
        );
        assert!(!dir.join("account.json").exists());
        // A run that kept nothing new still offers the one set aside.
        assert_eq!(set_aside_last(&dir).map(|(p, _)| p), Some(previous.clone()));
        // Readable by its owner only.
        keep(&dir, &log).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("account.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // One window keeps it at a time.
        let held = claim(&dir).expect("the first window keeps it");
        assert!(claim(&dir).is_none(), "a second window does not");
        drop(held);
        assert!(claim(&dir).is_some());
        // Emptied: nothing is kept.
        keep(&dir, &log).unwrap();
        keep(&dir, &[]).unwrap();
        assert!(!dir.join("account.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
