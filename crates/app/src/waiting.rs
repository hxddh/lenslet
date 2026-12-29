//! A command that does not end: it asks the same thing over and over, and is
//! answered the same each time. What it waits for, and why that does not
//! come, is said by the rules a failed command is explained with; this only
//! tells that it waits. A worker with nothing to do asks over and over too:
//! nothing is said of it unless one of those rules has a reason.

use std::sync::Arc;

use crate::{diagnosis::name_of, session::Call};

/// How often it asked so far, and for how long.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waiting {
    pub times: usize,
    pub ms: u64,
}

impl Waiting {
    pub fn said(&self, zh: bool) -> String {
        let seconds = self.ms / 1000;
        if zh {
            format!("{seconds} 秒内问了 {} 次，每次结果都一样。", self.times)
        } else {
            format!(
                "Asked {} times in {seconds} s, and answered the same each time.",
                self.times
            )
        }
    }
}

/// As few times, and as short, as is not yet called waiting: an SDK's own
/// retries are over by then.
const TIMES: usize = 3;
const MS: u64 = 5000;
/// As many different calls as one turn of such a loop makes.
const TURN: usize = 4;
/// As far back as is looked: long enough to count.
const FAR: usize = 2000;

/// What a call that did not get what it asked for was answered.
fn fruitless(c: &Call) -> Option<(&str, &str)> {
    if let Some(f) = &c.failure {
        return Some((&f.code, f.message.as_deref().unwrap_or_default()));
    }
    let nothing = match (c.service.as_str(), c.operation.as_str()) {
        _ if c.failed() => true,
        ("dynamodb", "GetItem") => crate::quiet::no_item_in(c),
        ("sqs", "ReceiveMessage") => !crate::quiet::received(c),
        _ => false,
    };
    nothing.then_some(("", ""))
}

/// The call the command asks over and over at the end of `scope`: the last
/// time it did.
pub fn on<'a>(scope: &[&'a Arc<Call>]) -> Option<(&'a Arc<Call>, Waiting)> {
    let ids: std::collections::HashSet<u64> =
        scope.iter().map(|c| c.id).filter(|&id| id != 0).collect();
    let own = || {
        scope
            .iter()
            .rev()
            .copied()
            .filter(|c| !c.internal && c.undelivered.is_none())
            .filter(|c| c.parent.is_none_or(|p| !ids.contains(&p)))
            .take(FAR)
    };
    // What is asked: a failure is of the whole table, a read of one item.
    let asked = |c: &Call| {
        let what = match c.failed() {
            true => name_of(c).or_else(|| c.target.clone()),
            false => c.target.clone(),
        };
        (
            c.service.clone(),
            c.operation.clone(),
            c.region.clone(),
            what,
        )
    };
    let last = own().take(TURN).find(|c| fruitless(c).is_some())?;
    let mut turn = Vec::new();
    let (mut times, mut since) = (0, last.at_ms);
    for c in own() {
        let (what, answer) = (asked(c), fruitless(c));
        match turn.iter().find(|(w, _)| *w == what) {
            Some((_, before)) if *before != answer => break,
            Some(_) => {}
            None if turn.len() == TURN => break,
            None => turn.push((what.clone(), answer)),
        }
        if what == asked(last) {
            times += 1;
            since = since.min(c.at_ms);
        }
    }
    let ms = (last.at_ms + last.ms).saturating_sub(since);
    (times >= TIMES && ms >= MS).then_some((last, Waiting { times, ms }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Failure;

    /// `what`: `get`, `got`, `poll`, `took`, `put` or `lost` (a call that
    /// failed), each to `target`.
    fn made(turns: &[(&str, &str, u64)]) -> Vec<Arc<Call>> {
        let of = |(seq, &(what, target, at_ms)): (usize, &(&str, &str, u64))| {
            let (service, operation, body) = match what {
                "get" => ("dynamodb", "GetItem", "{}"),
                "got" => ("dynamodb", "GetItem", r#"{"Item":{"id":{"S":"1"}}}"#),
                "poll" => ("sqs", "ReceiveMessage", "{}"),
                "took" => (
                    "sqs",
                    "ReceiveMessage",
                    r#"{"Messages":[{"ReceiptHandle":"x"}]}"#,
                ),
                _ => ("dynamodb", "PutItem", "{}"),
            };
            let mut c = Call {
                seq,
                id: seq as u64 + 1,
                at_ms,
                status: 200,
                service: service.into(),
                operation: operation.into(),
                target: Some(target.into()),
                ..Call::default()
            };
            c.response.body = body.into();
            if what == "lost" {
                c.status = 400;
                c.failure = Some(Failure {
                    code: "ResourceNotFoundException".into(),
                    message: None,
                    hint: None,
                });
            }
            Arc::new(c)
        };
        turns.iter().enumerate().map(of).collect()
    }

    fn times(turns: &[(&str, &str, u64)]) -> usize {
        let calls = made(turns);
        on(&calls.iter().collect::<Vec<_>>()).map_or(0, |(_, w)| w.times)
    }

    #[test]
    fn tells_a_command_that_asks_over_and_over() {
        let get = "table/orders · id=\"7\"";
        let every = |what, target, n: u64| (0..n).map(move |i| (what, target, i * 1000));
        assert_eq!(times(&every("get", get, 7).collect::<Vec<_>>()), 7);
        assert_eq!(
            times(&every("poll", "queue/jobs", 7).collect::<Vec<_>>()),
            7
        );
        // Another item each time, of a table that is not there.
        let lost: Vec<String> = (0..7)
            .map(|i| format!("table/ordres · id=\"{i}\""))
            .collect();
        let lost: Vec<_> = (0..7)
            .map(|i| ("lost", &*lost[i], i as u64 * 1000))
            .collect();
        assert_eq!(times(&lost), 7);
        // Two calls a turn, after others.
        let mut two = vec![
            ("put", "table/a", 0),
            ("put", "table/b", 1),
            ("put", "table/c", 2),
        ];
        for i in 0..6 {
            two.push(("got", "table/orders · id=\"1\"", 10 + i * 1500));
            two.push(("poll", "queue/jobs", 20 + i * 1500));
        }
        assert_eq!(times(&two), 6);
    }

    #[test]
    fn a_command_that_gets_on_does_not_wait() {
        let get = "table/orders · id=\"7\"";
        // Twice, or for a moment.
        assert_eq!(times(&[("get", get, 0), ("get", get, 9000)]), 0);
        let quick: Vec<_> = (0..9).map(|i| ("get", get, i * 100)).collect();
        assert_eq!(times(&quick), 0);
        // It came.
        let mut came: Vec<_> = (0..9).map(|i| ("get", get, i * 1000)).collect();
        came.push(("got", get, 9000));
        assert_eq!(times(&came), 0);
        // A worker that was given something a moment ago.
        let worker: Vec<_> = (0..9)
            .map(|i| {
                (
                    if i % 3 == 0 { "took" } else { "poll" },
                    "queue/jobs",
                    i * 1000,
                )
            })
            .collect();
        assert_eq!(times(&worker), 0);
        // Items looked for one after another.
        let keys: Vec<String> = (0..9)
            .map(|i| format!("table/orders · id=\"{i}\""))
            .collect();
        let keys: Vec<_> = (0..9)
            .map(|i| ("get", &*keys[i], i as u64 * 1000))
            .collect();
        assert_eq!(times(&keys), 0);
    }
}
