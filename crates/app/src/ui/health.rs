//! How a resource is doing, from the calls that touched it: how many, how
//! many failed and the last that did; for a function, what its runs spent;
//! for a table, the writes it throttled; for a queue, where its failed
//! messages go, which queues send theirs to it, and which functions take its
//! messages.

use std::sync::Arc;

use crate::session::{Call, Group, ResourceId};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    pub calls: usize,
    pub failed: usize,
    /// The last call that failed: its `seq`, and its error.
    pub last_failure: Option<(usize, String)>,
    /// Answers that said slow down.
    pub throttled: usize,
    pub runs: Option<Runs>,
    pub queue: Option<Queue>,
}

/// What a function's runs spent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Runs {
    pub count: usize,
    pub failed: usize,
    pub p95_ms: f64,
    pub cold: usize,
    /// The most memory a run used, and what it could use.
    pub memory: Option<(u64, u64)>,
}

/// How a queue is wired.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    /// Where its failed messages go.
    pub redrive: Option<String>,
    /// The queues whose failed messages come to it.
    pub dead_letter_of: Vec<String>,
    /// The functions that take its messages.
    pub consumers: Vec<String>,
}

/// How the resource `id` is doing.
pub fn of(calls: &[Arc<Call>], resources: &[Group], id: &ResourceId) -> Health {
    let (service, name) = (id.service.as_str(), id.name.as_str());
    let mut health = Health::default();
    let mut runs = Runs::default();
    let mut durations = Vec::new();
    // A function's runs are its invocations (`fn/name`), not every call
    // that names it.
    let invokes =
        |c: &Call| crate::functions::invoked(c).is_some_and(|(function, _)| function == name);
    for c in calls
        .iter()
        .filter(|c| c.undelivered.is_none() && c.touches(id))
    {
        health.calls += 1;
        let failed = c.failed() && !c.unsupported;
        if failed {
            health.failed += 1;
            let code = c
                .failure
                .as_ref()
                .map_or_else(|| c.status.to_string(), |f| f.code.clone());
            health.last_failure = Some((c.seq, format!("{} · {code}", c.operation)));
        }
        if super::summary::throttled(c) {
            health.throttled += 1;
        }
        if service == "lambda" && invokes(c) {
            runs.count += 1;
            runs.failed += failed as usize;
            if let Some(r) = &c.function {
                durations.push(r.duration_ms);
                runs.cold += r.init_ms.is_some() as usize;
                if r.max_memory_mb > 0 && runs.memory.is_none_or(|(used, _)| r.max_memory_mb > used)
                {
                    runs.memory = Some((r.max_memory_mb, r.memory_mb));
                }
            }
        }
    }
    if runs.count > 0 {
        durations.sort_by(f64::total_cmp);
        runs.p95_ms = durations
            .get(((durations.len() as f64 - 1.0) * 0.95).round().max(0.0) as usize)
            .copied()
            .unwrap_or(0.0);
        health.runs = Some(runs);
    }
    if service == "sqs" {
        let queues: Vec<_> = resources
            .iter()
            .filter(|g| g.service == "sqs")
            .flat_map(|g| g.items.iter())
            .collect();
        if let Some(me) = queues.iter().find(|q| q.key("sqs") == *id) {
            let queue = Queue {
                redrive: me.redrive.clone(),
                dead_letter_of: queues
                    .iter()
                    .filter(|q| q.redrive.as_deref() == Some(name) && q.region == me.region)
                    .map(|q| q.name.clone())
                    .collect(),
                consumers: me.consumers.clone(),
            };
            if queue != Queue::default() {
                health.queue = Some(queue);
            }
        }
    }
    health
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Failure, Resource};

    fn invoke(seq: usize, ms: f64, cold: bool, code: Option<&str>) -> Arc<Call> {
        let mut c = Call {
            seq,
            service: "lambda".into(),
            operation: "Invoke".into(),
            target: Some("fn/resize".into()),
            request_id: Some(format!("r{seq}")),
            status: 200,
            ..Default::default()
        };
        c.function = Some(crate::functions::Report {
            duration_ms: ms,
            init_ms: cold.then_some(100.0),
            memory_mb: 128,
            max_memory_mb: 40 + seq as u64,
            ..Default::default()
        });
        c.failure = code.map(|code| Failure {
            code: code.into(),
            message: None,
            hint: None,
        });
        Arc::new(c)
    }

    #[test]
    fn says_how_a_function_is_doing() {
        let calls = vec![
            invoke(0, 100.0, true, None),
            invoke(1, 300.0, false, Some("ValueError")),
            invoke(2, 200.0, false, None),
        ];
        let h = of(&calls, &[], &ResourceId::new("lambda", None, "resize"));
        assert_eq!((h.calls, h.failed), (3, 1));
        assert_eq!(h.last_failure, Some((1, "Invoke · ValueError".into())));
        let runs = h.runs.unwrap();
        assert_eq!((runs.count, runs.failed, runs.cold), (3, 1, 1));
        assert_eq!(runs.p95_ms, 300.0);
        assert_eq!(runs.memory, Some((42, 128)));
        // Another function's page knows none of it.
        assert_eq!(
            of(&calls, &[], &ResourceId::new("lambda", None, "other")).calls,
            0
        );
    }

    #[test]
    fn says_how_a_queue_is_wired() {
        let queue = |name: &str, redrive: Option<&str>, consumers: &[&str]| Resource {
            name: name.into(),
            id: name.into(),
            redrive: redrive.map(str::to_string),
            consumers: consumers.iter().map(|c| c.to_string()).collect(),
            ..Default::default()
        };
        let resources = vec![Group {
            service: "sqs",
            items: vec![
                queue("orders", Some("orders-dlq"), &["worker"]),
                queue("orders-dlq", None, &[]),
                queue("jobs", None, &[]),
            ],
        }];
        let orders = of(&[], &resources, &ResourceId::new("sqs", None, "orders"))
            .queue
            .unwrap();
        assert_eq!(orders.redrive.as_deref(), Some("orders-dlq"));
        assert_eq!(orders.consumers, vec!["worker".to_string()]);
        let dlq = of(&[], &resources, &ResourceId::new("sqs", None, "orders-dlq"))
            .queue
            .unwrap();
        assert_eq!(dlq.dead_letter_of, vec!["orders".to_string()]);
        // Wired to nothing: nothing to say.
        assert!(
            of(&[], &resources, &ResourceId::new("sqs", None, "jobs"))
                .queue
                .is_none()
        );
    }
}
