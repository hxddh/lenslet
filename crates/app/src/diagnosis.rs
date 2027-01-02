//! Why a run failed: the chain from what the run did to the failure at the
//! bottom of it (an upload, the function its notification invoked, the
//! table write that function was denied), and what that failure says to do.
//!
//! Every answer comes from rules over what Lenslet recorded: the calls and
//! what caused them, their errors and the policies that denied them, the
//! account's history, what the function runs spent. Nothing is guessed.

use std::{collections::HashMap, sync::Arc};

use lenslet_core::{access::Access, problem::Denial};

use crate::{
    delivery::{self, Undelivered, Withheld},
    fixes::Fix,
    left::Left,
    quiet::Quiet,
    refused::Refused,
    session::{Call, Group, ResourceId, Run},
    waiting::{self, Waiting},
};

/// A failed run, explained.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnosis {
    /// From the run's own call down to the failure that started it all:
    /// each call's `seq`.
    pub chain: Vec<usize>,
    /// The failure at the bottom.
    pub root: usize,
    /// The region of the root call, if signed for one.
    pub region: Option<String>,
    pub cause: Cause,
    /// Nothing says this is why: it is only the last call that failed, or
    /// what is known of the last read.
    pub unsure: bool,
    /// What an earlier run left in the account that this one met: the reason
    /// itself where `cause` has none, else said beside it.
    pub left: Option<Left>,
    /// The command did not end: it asks for this over and over.
    pub waiting: Option<Waiting>,
}

impl Diagnosis {
    /// What an earlier run left, where that is the reason.
    pub fn left_over(&self) -> Option<&Left> {
        self.left.as_ref().filter(|left| !left.beside())
    }

    /// Whether it is what is known of the last read, and no call failed.
    pub fn quiet(&self) -> bool {
        matches!(self.cause, Cause::Quiet(_)) || self.left.as_ref().is_some_and(Left::quiet)
    }
}

/// What the failure at the bottom of a chain says.
#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    /// No policy of the role allows it: allowing the role fixes it.
    NotAllowed {
        role: Option<String>,
        accesses: Vec<Access>,
    },
    /// A Deny, a permissions boundary or a session policy of the role is in
    /// the way: the fix is on the role.
    KeptFromRole {
        role: Option<String>,
        denial: Denial,
    },
    /// The resource's own policy is in the way: the statement it needs.
    ResourcePolicy { statement: Option<String> },
    /// What it names is not in the account.
    Missing(Missing),
    /// The function ran out of time.
    TimedOut {
        function: String,
        timeout_s: u64,
        fix: Fix,
    },
    /// The function ran out of memory.
    OutOfMemory {
        function: String,
        memory_mb: u64,
        fix: Fix,
    },
    /// A table's provisioned capacity was spent.
    Throttled { table: String, fix: Fix },
    /// A queue's visibility timeout is shorter than the function that would
    /// take its messages may run.
    Visibility { fix: Option<Fix> },
    /// Your own API answered with an error: the function or integration
    /// behind its route chose the status.
    YourApi { status: u16 },
    /// API Gateway refused the request before your integration saw it: no
    /// such route, or its authorizer said no.
    ApiGateway { status: u16 },
    /// The function behind the route ran, and returned what API Gateway
    /// cannot make an answer of.
    BadAnswer { function: String, what: Malformed },
    /// A message, an event or a notification AWS did not pass on, and the fix
    /// where one lets it through. No call failed of it.
    Undelivered { what: Undelivered, fix: Option<Fix> },
    /// No call failed, nor was anything kept back: what the run's function
    /// printed of an error it went on from. What it means is not said.
    Printed {
        function: String,
        lines: Vec<String>,
    },
    /// Nothing failed: why the last read found nothing, or not all.
    Quiet(Quiet),
    /// AWS Emulator does not serve this.
    NotEmulated,
    /// AWS Emulator is known to differ from AWS here, with this very error.
    KnownGap { title: &'static str, url: String },
    /// What is wrong with the request.
    Refused(Refused),
    /// Nothing more to say than the error itself: in AWS's words, where they
    /// are few.
    Other(String),
}

/// Why what a call named is not there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Missing {
    /// Its name, as the call gave it: an object's is its key.
    pub name: String,
    /// The bucket, when what is not there is an object in it.
    pub bucket: Option<String>,
    /// The call that deleted it, and the command that made that call.
    pub deleted_by: Option<(usize, Option<String>)>,
    /// The call that made it in an account since replaced (a rewind, a new
    /// account).
    pub made_before: Option<usize>,
    /// The table was made this many milliseconds before, and is not ready:
    /// until it is, AWS says it is not there.
    pub not_ready: Option<u64>,
    /// The Region the call asked in, and the one it is in.
    pub elsewhere: Option<(String, String)>,
    /// Resources of the same kind with names like it.
    pub like: Vec<ResourceId>,
    /// The object that is there, when its key was asked for as an S3 event
    /// spells it.
    pub encoded: Option<String>,
}

impl Missing {
    /// What became of it, or what may have been meant; empty when nothing of
    /// either is known.
    pub fn told(&self, zh: bool) -> String {
        let mut parts = Vec::new();
        if let Some(key) = &self.encoded {
            parts.push(match zh {
                true => format!("“{key}”就在那里：S3 事件里的键是编码过的，先解码再用（Python 用 unquote_plus）。"),
                false => format!("“{key}” is there: a key in an S3 event is encoded. Decode it first (unquote_plus in Python)."),
            });
        }
        if let Some((_, command)) = &self.deleted_by {
            let by = command.as_deref().unwrap_or(match zh {
                true => "终端以外的调用",
                false => "a call outside the terminal",
            });
            parts.push(match zh {
                true => format!("它被“{by}”删掉了。"),
                false => format!("“{by}” deleted it."),
            });
        } else if self.made_before.is_some() {
            parts.push(match zh {
                true => "它是在账户回退或更换之前创建的。".into(),
                false => "It was made before the account was rewound or replaced.".into(),
            });
        }
        if let Some((_, there)) = &self.elsewhere {
            parts.push(match zh {
                true => format!("它在 {there}：代码查的是另一个区域。"),
                false => format!("It is in {there}: the code looks in another Region."),
            });
        } else if let Some(ms) = self.not_ready {
            let units = match zh {
                true => ["毫秒", "秒", "分", "小时"],
                false => ["ms", "s", "min", "h"],
            };
            let took = crate::functions::duration(ms as f64, units);
            parts.push(match zh {
                true => format!("它 {took}前才开始创建。先等它就绪（table_exists 等待器）再使用。"),
                false => format!("Creating it began {took} before. Wait for it (the table_exists waiter) before using it."),
            });
        } else if !self.like.is_empty() && self.encoded.is_none() {
            let like: Vec<String> = self.like.iter().map(ResourceId::label).collect();
            parts.push(match zh {
                true => format!("是不是指 {}？", like.join("、")),
                false => format!("Did you mean {}?", like.join(", ")),
            });
        }
        parts.join(if zh { "" } else { " " })
    }
}

/// What is wrong with what a function returned to API Gateway.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Malformed {
    NotAnObject,
    NoStatus,
    Body,
    Other,
}

impl Malformed {
    fn of(answer: &str) -> Self {
        let answer: serde_json::Value = serde_json::from_str(answer).unwrap_or_default();
        if !answer.is_object() {
            Malformed::NotAnObject
        } else if answer["statusCode"].is_null() {
            Malformed::NoStatus
        } else if !answer["body"].is_string() && !answer["body"].is_null() {
            Malformed::Body
        } else {
            Malformed::Other
        }
    }

    pub fn told(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Malformed::NotAnObject, false) => {
                "It has to be an object with a statusCode and a body."
            }
            (Malformed::NotAnObject, true) => "返回的必须是带 statusCode 和 body 的对象。",
            (Malformed::NoStatus, false) => "It has no statusCode.",
            (Malformed::NoStatus, true) => "里面没有 statusCode。",
            (Malformed::Body, false) => {
                "Its body has to be a string: turn it into JSON text first."
            }
            (Malformed::Body, true) => "body 必须是字符串：先把它转成 JSON 文本。",
            (Malformed::Other, false) => {
                "It may hold only statusCode, headers, multiValueHeaders, body and isBase64Encoded, each of its own type."
            }
            (Malformed::Other, true) => {
                "里面只能有 statusCode、headers、multiValueHeaders、body 和 isBase64Encoded，且类型要对。"
            }
        }
    }
}

/// Why a command failed: of itself, or of each test of its that did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Explained {
    pub why: Option<Diagnosis>,
    /// Its failed tests; `why` is the first of these that has one.
    pub tests: Vec<FailedTest>,
    /// Of a command that goes on (a server): what else went wrong in it
    /// before `why`, the latest first.
    pub others: Vec<Diagnosis>,
}

/// A test that failed.
#[derive(Clone, Debug, PartialEq)]
pub struct FailedTest {
    pub name: String,
    /// The line of your code it failed at.
    pub place: Option<crate::failures::Place>,
    /// The call to blame, where there is one.
    pub why: Option<Diagnosis>,
    /// Where `why` is only one of what it may have died of: the others.
    pub also: Vec<Diagnosis>,
}

/// Why `run` failed: `explain`'s first reason.
pub fn diagnose(
    calls: &[Arc<Call>],
    run: Option<&Run>,
    runs: &[Run],
    resources: &[Group],
) -> Option<Diagnosis> {
    explain(calls, run, runs, resources).why
}

/// Why `run` failed. Where its output tells its tests apart, each that failed
/// is explained by its own calls alone, and what a test that passed saw fail
/// is no reason: it was meant to.
pub fn explain(
    calls: &[Arc<Call>],
    run: Option<&Run>,
    runs: &[Run],
    resources: &[Group],
) -> Explained {
    let id = run.map(|r| r.id);
    let scope: Vec<&Arc<Call>> = calls
        .iter()
        .filter(|c| id.is_none() || c.run == id)
        .collect();
    let why = |scope: &[&Arc<Call>], end: End| {
        let (chain, cause_of) = reason(scope, calls, runs, resources, end)?;
        finish(scope, chain, cause_of, calls, runs, resources)
    };
    let Some(run) = run else {
        return Explained {
            why: why(&scope, End::Unknown),
            ..Explained::default()
        };
    };
    if run.exit == Some(0) {
        return Explained::default();
    }
    // (Interrupted, or not said to have ended: not a failure yet.)
    let failed = run.exit.is_some_and(|e| !matches!(e, -1 | 130));
    let whole = End::Command {
        printed: &run.printed,
        failed,
    };
    if !failed {
        let mut each = meanwhile(&scope, &run.printed)
            .into_iter()
            .filter_map(|chain| finish(&scope, chain, None, calls, runs, resources));
        let why = match each.next() {
            // (Stopped, it may have printed the error it kept meeting.)
            Some(why) => Some(Diagnosis {
                waiting: waiting::on(&scope)
                    .filter(|(last, _)| why.chain[0] == last.seq)
                    .map(|(_, waiting)| waiting),
                ..why
            }),
            None => stuck(&scope, calls, runs, resources),
        };
        return Explained {
            why,
            others: each.collect(),
            ..Explained::default()
        };
    }
    if run.tests.is_empty() {
        return Explained {
            why: why(&scope, whole),
            ..Explained::default()
        };
    }
    // Told apart by what each died of alone.
    if run.tests.iter().any(|t| t.to.is_none()) {
        let tests = by_text(&scope, &run.tests, calls, runs, resources);
        let why = tests
            .iter()
            .find_map(|t| t.why.clone())
            .or_else(|| why(&scope, whole));
        return Explained {
            why,
            tests,
            ..Explained::default()
        };
    }
    let (of_test, rest) = by_test(&scope, &run.tests);
    let tests: Vec<_> = run
        .tests
        .iter()
        .zip(&of_test)
        .filter(|(test, _)| test.failed())
        .map(|(test, own)| {
            let end = End::Test { said: &test.said };
            // One that made no such call itself died of a fixture's that
            // failed before it, and is told again.
            let d = why(own, end).or_else(|| {
                let tree = Tree::of(&scope, true);
                let top = tree.named(&test.said, true)?;
                finish(&scope, tree.down(top), None, calls, runs, resources)
            });
            FailedTest {
                name: test.name.clone(),
                place: test.place.clone(),
                why: d,
                also: Vec::new(),
            }
        })
        .collect();
    Explained {
        why: if tests.is_empty() {
            why(&rest, whole)
        } else {
            tests.iter().find_map(|t| t.why.clone())
        },
        tests,
        ..Explained::default()
    }
}

/// What a command that does not end waits for, and why that does not come.
fn stuck(
    scope: &[&Arc<Call>],
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
) -> Option<Diagnosis> {
    let (last, waiting) = waiting::on(scope)?;
    let (chain, told) = if last.failed() {
        (Tree::of(scope, true).down(last), None)
    } else if let Some(call) = withheld(scope).or_else(|| grumbling(scope)) {
        (above(call, scope), None)
    } else {
        let quiet = crate::quiet::of(last, scope, calls, runs, resources, "")?;
        (vec![last.seq], Some(Told::Quiet(quiet)))
    };
    let why = finish(scope, chain, told, calls, runs, resources)?;
    Some(Diagnosis {
        waiting: Some(waiting),
        ..why
    })
}

/// The chains of what went wrong so far in a command that has not failed: it
/// still runs, or was stopped. A server answers one request after another,
/// each of which may fail for a reason of its own: every call whose error it
/// printed, and what failed inside AWS, each kind once, the latest first. A
/// call that went through since is no longer one.
fn meanwhile(scope: &[&Arc<Call>], printed: &str) -> Vec<Vec<usize>> {
    /// As many as are told, and as many calls as are looked at.
    const MOST: usize = 20;
    let tree = Tree::of(scope, true);
    let mut refused: Vec<_> = tree.refused().collect();
    refused.drain(..refused.len().saturating_sub(300));
    let (sure, maybe): (Vec<_>, Vec<_>) = refused
        .into_iter()
        .partition(|c| crate::printed::identified(printed, c));
    let words = |c: &Call| {
        c.failure
            .as_ref()
            .map(|f| (f.code.clone(), f.message.clone()))
    };
    // Told by words alone: the last of those the same words fit, unless they
    // are known to be another's.
    let mut by_words: HashMap<usize, &Arc<Call>> = HashMap::new();
    for c in maybe {
        if let Some(at) = crate::printed::named(printed, c)
            && !sure.iter().any(|s| words(s) == words(c))
        {
            by_words.insert(at, c);
        }
    }
    let mut tops: Vec<_> = sure
        .into_iter()
        .chain(by_words.into_values())
        .chain(tree.tops().filter(|c| tree.inner(c)))
        .collect();
    tops.sort_by_key(|c| std::cmp::Reverse(c.seq));
    let mut kinds = std::collections::HashSet::new();
    tops.retain(|c| kinds.insert(kind(c)));
    tops.truncate(MOST);
    tops.into_iter().map(|top| tree.down(top)).collect()
}

/// Why each of the tests failed, from its own error alone: when it ran is
/// not known. An error names its call; where several calls fit several tests
/// alike, they go in order, and that is no more than likely. The tests that
/// died of no call may have of what went wrong inside AWS, each kind of it,
/// or was kept from arriving: which of them did is not known.
fn by_text(
    scope: &[&Arc<Call>],
    tests: &[crate::suite::Test],
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
) -> Vec<FailedTest> {
    /// As many tests as are explained, and failures as are looked at.
    const MOST: usize = 200;
    /// As many reasons as a test that names none may have.
    const LIKELY: usize = 3;
    let tree = Tree::of(scope, true);
    let mut refused: Vec<_> = tree.refused().collect();
    refused.drain(..refused.len().saturating_sub(5 * MOST));
    // The calls each test's error names, each kind once.
    let named: Vec<Vec<&Arc<Call>>> = tests
        .iter()
        .take(MOST)
        .map(|test| {
            let of = |fits: &dyn Fn(&Call) -> bool| {
                let mut kinds = std::collections::HashSet::new();
                let mut found: Vec<_> = refused.iter().copied().filter(|c| fits(c)).collect();
                found.retain(|c| kinds.insert(kind(c)));
                found
            };
            let sure = of(&|c| crate::printed::identified(&test.said, c));
            if sure.is_empty() {
                of(&|c| crate::printed::named(&test.said, c).is_some())
            } else {
                sure
            }
        })
        .collect();
    let seqs = |found: &[&Arc<Call>]| found.iter().map(|c| c.seq).collect::<Vec<_>>();
    let mut alike: HashMap<Vec<usize>, Vec<usize>> = HashMap::new();
    for (i, found) in named.iter().enumerate() {
        alike.entry(seqs(found)).or_default().push(i);
    }
    let mut explained = std::collections::HashSet::new();
    let mut whys: Vec<Option<Diagnosis>> = named
        .iter()
        .enumerate()
        .map(|(i, found)| {
            let (top, told) = match found[..] {
                [] => return None,
                [one] => (one, None),
                _ => {
                    let tests = &alike[&seqs(found)];
                    if tests.len() != found.len() {
                        return None;
                    }
                    let at = tests.iter().position(|t| *t == i)?;
                    (found[at], Some(Told::Unsure))
                }
            };
            let chain = tree.down(top);
            explained.extend(chain.iter().copied());
            finish(scope, chain, told, calls, runs, resources)
        })
        .collect();
    whys.resize(tests.len(), None);
    let mut likely = Vec::new();
    if named.iter().any(|found| found.is_empty()) {
        // What failed at the bottom, each kind once: many uploads to one
        // function that may not write are one reason.
        let mut kinds = std::collections::HashSet::new();
        let mut chains: Vec<Vec<usize>> = tree
            .tops()
            .filter(|c| !explained.contains(&c.seq) && tree.inner(c))
            .map(|top| tree.down(top))
            .filter(|chain| {
                let root = chain
                    .last()
                    .and_then(|seq| scope.iter().find(|c| c.seq == *seq));
                root.is_some_and(|c| {
                    let code = c.failure.as_ref().map(|f| &f.code);
                    kinds.insert((&c.service, &c.operation, name_of(c), code))
                })
            })
            .take(LIKELY)
            .collect();
        if chains.is_empty() {
            chains.extend(
                withheld(scope)
                    .or_else(|| grumbling(scope))
                    .map(|call| above(call, scope)),
            );
        }
        likely.extend(
            chains.into_iter().filter_map(|chain| {
                finish(scope, chain, Some(Told::Unsure), calls, runs, resources)
            }),
        );
    }
    tests
        .iter()
        .zip(whys)
        .enumerate()
        .map(|(i, (test, why))| {
            let mut may = match named.get(i) {
                Some(found) if found.is_empty() => likely.clone(),
                _ => Vec::new(),
            }
            .into_iter();
            FailedTest {
                name: test.name.clone(),
                place: test.place.clone(),
                why: why.or_else(|| may.next()),
                also: may.collect(),
            }
        })
        .collect()
}

/// The calls of each test, and those after the last. A call goes where the
/// one that caused it does.
#[allow(clippy::type_complexity)]
fn by_test<'a>(
    scope: &[&'a Arc<Call>],
    tests: &[crate::suite::Test],
) -> (Vec<Vec<&'a Arc<Call>>>, Vec<&'a Arc<Call>>) {
    let by_id: HashMap<u64, &Arc<Call>> = scope
        .iter()
        .filter(|c| c.id != 0)
        .map(|c| (c.id, *c))
        .collect();
    let mut of_test = vec![Vec::new(); tests.len()];
    let mut rest = Vec::new();
    for &c in scope {
        let mut top = c;
        for _ in 0..32 {
            let Some(parent) = top.parent.and_then(|p| by_id.get(&p)) else {
                break;
            };
            top = parent;
        }
        let at = tests.partition_point(|t| t.to <= Some(top.after));
        of_test.get_mut(at).unwrap_or(&mut rest).push(c);
    }
    (of_test, rest)
}

/// How what is explained ended.
#[derive(Clone, Copy)]
enum End<'a> {
    /// Every call there is, of no command.
    Unknown,
    /// A command: the end of what it printed.
    Command { printed: &'a str, failed: bool },
    /// A test that failed: the error it died of.
    Test { said: &'a str },
}

/// How a chain is told to be a reason, where its last call does not say.
enum Told {
    /// Nothing says it is: it is only the last call that failed.
    Unsure,
    Quiet(Quiet),
    Left(Left),
}

/// The chain of calls that explains `scope`. A call that failed is not yet a
/// reason: code handles failures all the time. The error the command ended
/// with is in what it printed, and names its call; so that call it is,
/// followed down what it caused. Else what failed inside AWS, where no code
/// of the command's could see it, then what AWS kept from arriving. Else the
/// last call the command made, if that failed, and only as that; else what
/// its functions printed of an error; else why the last thing it read was not
/// there, or whose what it read was. `None` when there is nothing to say. Of every call (no command),
/// the first failure.
fn reason(
    scope: &[&Arc<Call>],
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
    end: End,
) -> Option<(Vec<usize>, Option<Told>)> {
    let tree = Tree::of(scope, !matches!(end, End::Unknown));
    let (said, test, failed) = match end {
        End::Unknown => {
            let top = tree.tops().find(|c| tree.fails(c, 0))?;
            return Some((tree.down(top), None));
        }
        End::Command { printed, failed } => (printed, false, failed),
        End::Test { said } => (said, true, true),
    };
    if let Some(top) = tree
        .named(said, test)
        .or_else(|| tree.inside(&Default::default()))
    {
        return Some((tree.down(top), None));
    }
    if !failed {
        return None;
    }
    if let Some(call) = withheld(scope) {
        return Some((above(call, scope), None));
    }
    let own = if test {
        crate::printed::own_mistake(said)
    } else {
        crate::printed::own_error(said, 0)
    };
    let last = tree.tops().filter(|c| !c.internal).last();
    if let Some(top) = last.filter(|c| tree.fails(c, 0) && !own) {
        return Some((tree.down(top), Some(Told::Unsure)));
    }
    // It tried the same thing until it gave up, with an error of its own.
    if let Some((last, _)) = waiting::on(scope)
        && last.failed()
        && !crate::printed::own_mistake(crate::printed::ending(said))
    {
        return Some((tree.down(last), Some(Told::Unsure)));
    }
    if let Some(call) = grumbling(scope) {
        return Some((above(call, scope), None));
    }
    if let Some((seq, quiet)) = crate::quiet::found(scope, calls, runs, resources, said) {
        return Some((vec![seq], Some(Told::Quiet(quiet))));
    }
    let (seq, left) = crate::left::found(scope, calls, runs)?;
    Some((vec![seq], Some(Told::Left(left))))
}

fn finish(
    scope: &[&Arc<Call>],
    mut chain: Vec<usize>,
    told: Option<Told>,
    calls: &[Arc<Call>],
    runs: &[Run],
    resources: &[Group],
) -> Option<Diagnosis> {
    // A call refused for what its own check found: that is why.
    let bottom = scope.iter().find(|c| Some(&c.seq) == chain.last())?;
    if let Some(refused) = scope
        .iter()
        .find(|c| bottom.id != 0 && bottom.failed() && c.parent == Some(bottom.id) && refused(c))
    {
        chain.push(refused.seq);
    }
    let root = *chain.last()?;
    let call = scope.iter().find(|c| c.seq == root)?;
    let unsure = told.is_some();
    let (cause, left) = match told {
        Some(Told::Quiet(quiet)) => (Cause::Quiet(quiet), None),
        Some(Told::Left(left)) => (Cause::Other(String::new()), Some(left)),
        _ => match crate::left::met(call, calls, runs) {
            Some(left) => (Cause::Other(String::new()), Some(left)),
            None => {
                let cause = cause(call, calls, runs, resources);
                let steps: Vec<_> = chain
                    .iter()
                    .filter_map(|seq| scope.iter().copied().find(|c| c.seq == *seq))
                    .collect();
                let left = crate::left::stale(&steps, &cause, calls, runs);
                (cause, left)
            }
        },
    };
    Some(Diagnosis {
        region: call.region.clone(),
        chain,
        root,
        unsure,
        cause,
        left,
        waiting: None,
    })
}

/// The calls of a run, each under the one that caused it.
struct Tree<'a> {
    scope: &'a [&'a Arc<Call>],
    by_id: HashMap<u64, &'a Arc<Call>>,
    children: HashMap<u64, Vec<&'a Arc<Call>>>,
    ids: std::collections::HashSet<u64>,
    /// The last success of each kind of call, by who made it and to what.
    fine: HashMap<Kind<'a>, usize>,
    /// Memoized `fails()` results by `call.seq`.
    fails_memo: std::cell::RefCell<HashMap<usize, bool>>,
    /// Leave out the failures that were handled.
    strict: bool,
}

/// Who made a call, and what it is: a retry is another of the same kind.
type Kind<'a> = (
    Option<u64>,
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
);

fn kind(c: &Call) -> Kind<'_> {
    (
        c.parent,
        &c.service,
        &c.operation,
        c.target.as_deref(),
        c.region.as_deref(),
    )
}

impl<'a> Tree<'a> {
    fn of(scope: &'a [&'a Arc<Call>], strict: bool) -> Self {
        let mut ids = std::collections::HashSet::with_capacity(scope.len());
        let mut by_id = HashMap::with_capacity(scope.len());
        for &c in scope {
            if c.id != 0 {
                ids.insert(c.id);
                by_id.insert(c.id, c);
            }
        }
        let mut children: HashMap<u64, Vec<&Arc<Call>>> = HashMap::new();
        let mut fine = HashMap::new();
        for c in scope.iter().copied() {
            if let Some(parent) = c.parent.filter(|p| ids.contains(p)) {
                children.entry(parent).or_default().push(c);
            }
            if !c.failed() && !c.unsupported && c.undelivered.is_none() {
                fine.insert(kind(c), c.seq);
            }
        }
        Tree {
            scope,
            by_id,
            children,
            ids,
            fine,
            fails_memo: std::cell::RefCell::new(HashMap::new()),
            strict,
        }
    }

    /// The calls the command itself made, and those of no known cause.
    fn tops(&self) -> impl Iterator<Item = &'a Arc<Call>> + '_ {
        self.scope
            .iter()
            .copied()
            .filter(|c| c.parent.is_none_or(|p| !self.ids.contains(&p)))
    }

    /// Whether the same call went through afterwards.
    fn recovered(&self, c: &Call) -> bool {
        self.fine.get(&kind(c)).is_some_and(|&seq| seq > c.seq)
    }

    /// Whether AWS itself looked for something, did not find it, and went on:
    /// the role of a function being created. (What code of yours looks for is
    /// weighed where it runs.)
    fn looked(&self, c: &Call) -> bool {
        c.internal
            && (c.operation.starts_with("Get") || c.operation.starts_with("Describe"))
            && c.failure
                .as_ref()
                .is_some_and(|f| MISSING.contains(&f.code.as_str()))
            && c.parent
                .and_then(|id| self.by_id.get(&id))
                .is_some_and(|p| {
                    !p.failed() && p.service != "states" && crate::functions::invoked(p).is_none()
                })
    }

    /// Whether a call, or anything it caused, failed.
    fn fails(&self, c: &Call, depth: usize) -> bool {
        if let Some(&cached) = self.fails_memo.borrow().get(&c.seq) {
            return cached;
        }
        let result = if c.failed() || c.unsupported {
            !(self.strict && (self.recovered(c) || self.looked(c)))
        } else {
            depth < 32 && self.next(c, depth + 1).is_some()
        };
        if depth == 0 || result {
            self.fails_memo.borrow_mut().insert(c.seq, result);
        }
        result
    }

    /// The call under `c` to blame for its failure.
    fn next(&self, c: &Call, depth: usize) -> Option<&'a Arc<Call>> {
        let kids = self.children.get(&c.id)?;
        let failing = || kids.iter().copied().filter(|k| self.fails(k, depth));
        let run = crate::functions::invoked(c).is_some() && (c.function.is_some() || c.failed());
        if !self.strict {
            return failing().next();
        }
        // The last thing a workflow did is what it failed of: it catches.
        if c.service == "states" {
            return failing().last();
        }
        if !run {
            return failing().next();
        }
        // A function is code of yours: it handles failures too. The one it
        // died of is in its error; one it went on from, in what it printed.
        let mut said = c
            .function
            .as_ref()
            .map(|f| f.grumbles.join("\n"))
            .unwrap_or_default();
        let mut own = false;
        if let Some(f) = c.failure.as_ref().filter(|_| c.failed()) {
            let message = f.message.as_deref().unwrap_or_default();
            said.push_str(&format!("\n{}: {message}", f.code));
            own = crate::printed::own_type(&f.code)
                || f.code.starts_with("Runtime.")
                || message.contains("timed out");
        }
        if let Some(named) = failing()
            .filter(|k| crate::printed::named(&said, k).is_some())
            .last()
        {
            return Some(named);
        }
        let denied = |k: &&Arc<Call>| {
            k.failure.as_ref().is_some_and(|f| {
                let message = f.message.as_deref().unwrap_or_default();
                lenslet_core::problem::denial(&f.code, message).is_some()
            })
        };
        // Else the last call it made, when it gave up right after with an
        // error of its own making (or an answer that says so).
        let gave_up = (c.failed() && !own)
            || c.parent
                .and_then(|id| self.by_id.get(&id))
                .is_some_and(|p| p.service == "execute-api" && p.failed());
        failing().find(denied).or_else(|| {
            kids.iter()
                .copied()
                // (The runtime keeps its log after it.)
                .rfind(|k| k.undelivered.is_none() && k.service != "logs")
                // A function it invoked that failed was answered as well: its
                // code may not have looked.
                .filter(|k| gave_up || (c.failed() && k.status < 400))
                .filter(|k| self.fails(k, depth))
        })
    }

    /// `top` followed down to the failure that started it.
    fn down(&self, top: &Call) -> Vec<usize> {
        let mut chain = vec![top.seq];
        let mut at = self.next(top, 0);
        while let Some(call) = at.filter(|_| chain.len() < 32) {
            chain.push(call.seq);
            at = self.next(call, 0);
        }
        chain
    }

    /// The call whose error the command ended with: the last one `printed`
    /// names, unless an error of the code's own came after (a test's error is
    /// one, with what it came of), or the same call went through later.
    fn named(&self, printed: &str, test: bool) -> Option<&'a Arc<Call>> {
        if printed.is_empty() {
            return None;
        }
        // The last ones: what a command ended with, it did at its end.
        let mut last: Vec<_> = self.refused().collect();
        last.drain(..last.len().saturating_sub(300));
        let (at, call) = last
            .into_iter()
            .filter_map(|c| Some((crate::printed::named(printed, c)?, c)))
            .max_by_key(|(at, c)| (*at, c.seq))?;
        (test || !crate::printed::own_error(printed, at)).then_some(call)
    }

    /// The command's own calls that failed, and did not go through later.
    fn refused(&self) -> impl Iterator<Item = &'a Arc<Call>> + '_ {
        self.tops()
            .filter(|c| !c.internal && self.fails(c, 0) && c.failed())
    }

    /// The first of the command's calls that was answered as well, and yet
    /// something failed: a function, what a delivery set off, some entries of
    /// a batch, the integration of an API.
    /// (Of those not `known` to be of something else.)
    fn inside(&self, known: &std::collections::HashSet<usize>) -> Option<&'a Arc<Call>> {
        self.tops()
            .filter(|c| !known.contains(&c.seq))
            .find(|c| self.inner(c))
    }

    /// Whether `c` was answered as well, and yet something in it failed.
    fn inner(&self, c: &Call) -> bool {
        let answered = c.status < 400 || c.service == "execute-api" || c.internal;
        // (What a call that was refused shows it had failed inside, too.)
        (answered || self.next(c, 0).is_some()) && !c.unsupported && self.fails(c, 0)
    }
}

/// A delivery the destination refused.
fn refused(c: &Call) -> bool {
    c.undelivered
        .as_ref()
        .is_some_and(|u| matches!(u.why, Withheld::Refused { .. }) && !delivery::duplicate(u))
}

/// The delivery that did not arrive which best accounts for a command that
/// found something missing: one refused, else one filtered out. Filters are
/// there to keep things out, so one counts only where nothing at all came of
/// what was sent; and neither counts where another like it did arrive. Last,
/// a message its queue took for one it already had.
fn withheld<'a>(scope: &[&'a Arc<Call>]) -> Option<&'a Arc<Call>> {
    let by_id: HashMap<u64, &Arc<Call>> = scope.iter().map(|c| (c.id, *c)).collect();
    // What was sent, and to what: `Publish` to the topic `orders`.
    let source = |c: &Call| {
        let parent = by_id.get(&c.parent?)?;
        Some((parent.operation.clone(), name_of(parent)))
    };
    let mut arrived = std::collections::HashSet::new();
    let mut fruitful = std::collections::HashSet::new();
    for c in scope
        .iter()
        .filter(|c| c.internal && c.undelivered.is_none() && !c.failed())
        .filter(|c| {
            matches!(
                c.operation.as_str(),
                "SendMessage" | "Invoke" | "Publish" | "StartExecution" | "PutRecord"
            )
        })
    {
        arrived.insert((source(c), c.operation.as_str(), name_of(c)));
        fruitful.insert(c.parent);
    }
    let candidates = || {
        scope.iter().copied().filter(|c| {
            c.undelivered.is_some()
                && !arrived.contains(&(source(c), c.operation.as_str(), name_of(c)))
        })
    };
    let duplicate = |c: &Call| c.undelivered.as_ref().is_some_and(delivery::duplicate);
    candidates()
        .find(|c| refused(c))
        .or_else(|| candidates().find(|c| !duplicate(c) && !fruitful.contains(&c.parent)))
        .or_else(|| candidates().find(|c| duplicate(c)))
}

/// The last run of a function that printed something of an error and went on.
fn grumbling<'a>(scope: &[&'a Arc<Call>]) -> Option<&'a Arc<Call>> {
    scope
        .iter()
        .copied()
        .filter(|c| c.function.as_ref().is_some_and(|f| !f.grumbles.is_empty()))
        .last()
}

/// `call` under the calls it happened inside, from the run's own down.
fn above(call: &Call, scope: &[&Arc<Call>]) -> Vec<usize> {
    let mut chain = vec![call.seq];
    let mut at = call.parent;
    while let Some(parent) = at.and_then(|id| scope.iter().find(|c| c.id == id && id != 0)) {
        if chain.contains(&parent.seq) || chain.len() > 32 {
            break;
        }
        chain.push(parent.seq);
        at = parent.parent;
    }
    chain.reverse();
    chain
}

/// Why `what` did not arrive, and what lets the next one through.
fn undelivered(what: &Undelivered, calls: &[Arc<Call>], resources: &[Group]) -> Cause {
    let service = delivery::service(&what.to);
    let name = delivery::name(&what.to).to_string();
    let to = ResourceId::new(service, delivery::region(&what.to), name.clone());
    let there = resources
        .iter()
        .any(|g| g.service == service && g.items.iter().any(|r| r.key(g.service) == to))
        || calls
            .iter()
            .any(|c| whole(c, "Create") && !c.failed() && c.touches(&to));
    let principal = delivery::principal(&what.from);
    let fix = match service {
        _ if !delivery::kept_out(what) || !there => None,
        "sqs" => Some(Fix::QueuePolicy {
            queue: name,
            principal,
            source: what.from.clone(),
        }),
        "lambda" => Some(Fix::Invoke {
            function: name,
            principal,
        }),
        _ => None,
    };
    Cause::Undelivered {
        what: what.clone(),
        fix,
    }
}

/// The errors that say what a call named is not there.
const MISSING: &[&str] = &[
    "NoSuchBucket",
    "NoSuchKey",
    "NoSuchEntity",
    "NoSuchEntityException",
    "QueueDoesNotExist",
    "AWS.SimpleQueueService.NonExistentQueue",
    "ResourceNotFoundException",
    "ResourceNotFound",
    "ResourceNotFoundFault",
    "NotFoundException",
    "NotFound",
    "ParameterNotFound",
    "StateMachineDoesNotExist",
    "ExecutionDoesNotExist",
];

/// What the failure of `call` says.
pub fn cause(call: &Call, calls: &[Arc<Call>], runs: &[Run], resources: &[Group]) -> Cause {
    if call.unsupported {
        let code = call.failure.as_ref().map_or("", |f| f.code.as_str());
        if let Some(known) = crate::gaps::known(&call.service, &call.operation, code) {
            return Cause::KnownGap {
                title: known.title,
                url: known.url,
            };
        }
        return Cause::NotEmulated;
    }
    if let Some(what) = &call.undelivered {
        return undelivered(what, calls, resources);
    }
    if let (false, Some(run), Some((function, _))) = (
        call.failed(),
        &call.function,
        crate::functions::invoked(call),
    ) && !run.grumbles.is_empty()
    {
        return Cause::Printed {
            function,
            lines: run.grumbles.clone(),
        };
    }
    let Some(failure) = call.failure.as_ref() else {
        return Cause::Other(String::new());
    };
    let message = failure.message.as_deref().unwrap_or_default();
    let code = failure.code.as_str();
    if let Some(denial) = lenslet_core::problem::denial(code, message) {
        let role = crate::resources::denied_role(message);
        return match denial {
            Denial::NotAllowed => Cause::NotAllowed {
                role,
                accesses: call.access.clone(),
            },
            Denial::Resource => Cause::ResourcePolicy {
                statement: message
                    .to_ascii_lowercase()
                    .contains("resource-based policy")
                    .then(|| {
                        lenslet_core::policy::caller(message)
                            .filter(|_| !call.access.is_empty())
                            .map(|who| lenslet_core::policy::resource_statement(&who, &call.access))
                    })
                    .flatten(),
            },
            denial => Cause::KeptFromRole { role, denial },
        };
    }
    if call.service == "execute-api" {
        // The statuses are the API's, not AWS's: a 404 is a route's answer.
        let status = call.status;
        let named = call
            .response
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("x-amzn-errortype"));
        // The function ran and did not fail: it is what it returned (skipping
        // Lambda authorizer invocations whose payload is a policy/auth answer).
        let ran = calls.iter().rfind(|c| {
            call.id != 0
                && c.parent == Some(call.id)
                && c.operation == "Invoke"
                && !c.failed()
                && !c.response.body.contains("\"policyDocument\"")
                && !c.response.body.contains("\"isAuthorized\"")
        });
        let looks_valid_same_status = ran.is_some_and(|r| {
            let v: serde_json::Value = serde_json::from_str(&r.response.body).unwrap_or_default();
            v["statusCode"].as_u64() == Some(u64::from(status))
                && (v["body"].is_string() || v["body"].is_null())
        });
        if let (500 | 502, Some(ran)) = (status, ran)
            && (named || (message == "Internal Server Error" && !looks_valid_same_status))
            && let Some(function) = name_of(ran)
        {
            return Cause::BadAnswer {
                function,
                what: Malformed::of(&ran.response.body),
            };
        }
        // An HTTP API names nothing: it has two answers of its own, given
        // without calling anything.
        let own = matches!(
            (status, message),
            (404, "Not Found") | (500, "Internal Server Error")
        ) && !calls
            .iter()
            .any(|c| call.id != 0 && c.parent == Some(call.id));
        return if named || own {
            Cause::ApiGateway { status }
        } else {
            Cause::YourApi { status }
        };
    }
    if !MISSING.contains(&code) || call.service == "kinesis" {
        if let Some(refused) = crate::refused::of(call, calls, runs) {
            return Cause::Refused(refused);
        }
    }
    if MISSING.contains(&code) {
        return Cause::Missing(missing(call, calls, runs, resources));
    }
    // Memory first: a function short of it is slow too, and more time would
    // not help it.
    if let Some(oom) = out_of_memory(call) {
        return oom;
    }
    if let Some(timed_out) = timed_out(call) {
        return timed_out;
    }
    if call.throttled()
        && call.service == "dynamodb"
        && let Some(table) = name_of(call)
    {
        return Cause::Throttled {
            fix: Fix::OnDemand {
                table: table.clone(),
            },
            table,
        };
    }
    if code == "InvalidParameterValueException" && message.contains("visibility timeout") {
        return Cause::Visibility {
            fix: visibility(call, message, calls, resources),
        };
    }
    if let Some(known) = crate::gaps::known(&call.service, &call.operation, code) {
        return Cause::KnownGap {
            title: known.title,
            url: known.url,
        };
    }
    Cause::Other(words(call, message))
}

/// What AWS said of a request it refused, where that is short enough to be a
/// title. (What a function died of is its own.)
fn words(call: &Call, message: &str) -> String {
    const LONG: usize = 140;
    let message = message.trim();
    let said = [
        "1 validation error detected: ",
        "One or more parameter values were invalid: ",
    ]
    .iter()
    .fold(message, |m, start| m.strip_prefix(start).unwrap_or(m))
    .trim_end_matches('.');
    let function = call.service == "lambda" && call.operation.starts_with("Invoke");
    if function || call.status < 400 || said.contains('\n') || said.chars().count() > LONG {
        return String::new();
    }
    said.into()
}

/// The resource a call named, from its target (`table/orders · id="1"`,
/// `s3://assets/a.txt`, `fn/resize:live`, `param/shop/db/url`): its whole
/// name, slashes and all. `None` when it names none, or several.
pub fn name_of(call: &Call) -> Option<String> {
    let target = call.target.as_deref()?.split(" · ").next()?.trim();
    // Several (`tables: a, b`), a statement, a count.
    if target.contains(char::is_whitespace) && !target.starts_with("s3://") {
        return None;
    }
    let first = |rest: &str, end: char| rest.split(end).next().unwrap_or(rest).to_string();
    let name = if let Some(rest) = target.strip_prefix("s3://") {
        first(rest, '/')
    } else if target.starts_with('/') || call.service == "logs" {
        // A log group, which is its own name (`/aws/lambda/resize` or `my-group`).
        target.to_string()
    } else {
        match target.split_once('/') {
            Some(("table" | "stream", rest)) if rest.starts_with("arn:") => {
                delivery::name(rest).to_string()
            }
            Some(("table" | "stream", rest)) => first(rest, '/'),
            Some(("fn", rest)) => first(rest, ':'),
            // A name with a path begins with a slash the target leaves out.
            Some(("param", rest)) if rest.contains('/') => format!("/{rest}"),
            Some((_, rest)) => rest.to_string(),
            None => first(target, ':'),
        }
    };
    (!name.is_empty()).then_some(name)
}

/// The bucket and key of the object a call named.
pub(crate) fn object_of(call: &Call) -> Option<(String, String)> {
    let target = call
        .target
        .as_deref()
        .filter(|_| call.service == "s3")?
        .split(" · ")
        .next()?
        .trim();
    let (bucket, key) = target.strip_prefix("s3://")?.split_once('/')?;
    (!key.is_empty()).then(|| (bucket.to_string(), key.to_string()))
}

/// What a call made or deleted whole, by its operation's name: a
/// `DeleteItem` leaves its table there, a `DeleteObject` its bucket.
fn whole(call: &Call, verb: &str) -> bool {
    let operation = call.operation.as_str();
    let what = match call.service.as_str() {
        "s3" => "Bucket",
        "dynamodb" => "Table",
        "sqs" => "Queue",
        "sns" => "Topic",
        "lambda" => "Function",
        "kinesis" => "Stream",
        "logs" => "LogGroup",
        "states" => "StateMachine",
        "secretsmanager" => "Secret",
        "ssm" if verb == "Create" => return operation == "PutParameter",
        "events" if verb == "Create" && operation == "PutRule" => return true,
        _ => return operation.starts_with(verb),
    };
    operation.strip_prefix(verb) == Some(what)
}

fn missing(call: &Call, calls: &[Arc<Call>], runs: &[Run], resources: &[Group]) -> Missing {
    let Some(name) = name_of(call) else {
        return Missing::default();
    };
    let earlier = || calls.iter().filter(|c| c.seq < call.seq && !c.failed());
    let told = |c: &Arc<Call>| {
        let command = c
            .run
            .and_then(|id| runs.iter().find(|r| r.id == id))
            .map(|r| r.command.clone());
        (c.seq, command)
    };
    // The bucket is there: what is not is the object.
    let code = call.failure.as_ref().map_or("", |f| f.code.as_str());
    let holds = |bucket: &str| {
        resources
            .iter()
            .any(|g| g.service == "s3" && g.items.iter().any(|r| r.name == bucket))
    };
    if let Some((bucket, key)) = object_of(call)
        && (code == "NoSuchKey" || (code != "NoSuchBucket" && holds(&bucket)))
    {
        let same = |c: &&Arc<Call>| object_of(c).is_some_and(|(b, k)| b == bucket && k == key);
        let deletes = |c: &&Arc<Call>| {
            (c.operation == "DeleteObject" && same(c))
                || (c.operation == "DeleteObjects"
                    && name_of(c).as_deref() == Some(&bucket)
                    && c.request.body.contains(&format!("<Key>{key}</Key>")))
        };
        let puts = |c: &&Arc<Call>| {
            matches!(
                c.operation.as_str(),
                "PutObject" | "CopyObject" | "CompleteMultipartUpload"
            )
        };
        // Keys put in this bucket, near enough to be the one meant.
        let mut like: Vec<ResourceId> = Vec::new();
        for (b, k) in earlier()
            .filter(|c| c.generation == call.generation)
            .filter(puts)
            .filter_map(|c| object_of(c))
        {
            let id = ResourceId::new("s3", None, k);
            if b == bucket && id.name != key && alike(&id.name, &key) && !like.contains(&id) {
                like.push(id);
            }
        }
        like.truncate(3);
        // As an event spells it: a space is a `+`, the rest in percents.
        let plain = lenslet_core::wire::percent_decode_query(&key);
        let encoded = (plain != key
            && earlier()
                .filter(|c| c.generation == call.generation)
                .filter(puts)
                .filter_map(|c| object_of(c))
                .any(|(b, k)| b == bucket && k == plain))
        .then_some(plain);
        return Missing {
            encoded,
            deleted_by: earlier()
                .filter(|c| c.generation == call.generation)
                .filter(deletes)
                .last()
                .map(told),
            made_before: earlier()
                .filter(|c| c.generation < call.generation)
                .filter(puts)
                .filter(same)
                .last()
                .map(|c| c.seq),
            not_ready: None,
            elsewhere: None,
            like,
            name: key,
            bucket: Some(bucket),
        };
    }
    let id = ResourceId::of_call(call, &name);
    let deleted_by = earlier()
        .filter(|c| whole(c, "Delete") && c.generation == call.generation && c.touches(&id))
        .last()
        .map(told);
    let made_before = earlier()
        .filter(|c| whole(c, "Create") && c.generation < call.generation && c.touches(&id))
        .last()
        .map(|c| c.seq);
    // The last thing done to the table as a whole made it.
    let not_ready = (call.service == "dynamodb")
        .then(|| {
            earlier()
                .filter(|c| c.generation == call.generation && c.touches(&id))
                .filter(|c| whole(c, "Create") || whole(c, "Delete"))
                .last()
        })
        .flatten()
        .filter(|c| whole(c, "Create"))
        .map(|c| call.at_ms.saturating_sub(c.at_ms));
    // One of the same name in another Region is the likeliest of all: the
    // code looks in the wrong one.
    let mut like: Vec<ResourceId> = resources
        .iter()
        .filter(|g| g.service == call.service)
        .flat_map(|g| g.items.iter().map(|r| r.key(g.service)))
        .filter(|r| *r != id && alike(&r.name, &name))
        .collect();
    like.sort_by_key(|r| (r.name != name, r.region != id.region));
    like.truncate(3);
    let elsewhere = like
        .first()
        .filter(|r| r.name == name && r.region != id.region)
        .and_then(|r| Some((id.region.clone()?, r.region.clone()?)));
    Missing {
        encoded: None,
        not_ready,
        elsewhere,
        name,
        bucket: None,
        deleted_by,
        made_before,
        like,
    }
}

/// Whether two names are near enough to be mistaken for each other: the
/// same but for case, one in the other, or a couple of letters apart.
pub(crate) fn alike(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    if a == b || (b.len() >= 3 && a.contains(&b)) || (a.len() >= 3 && b.contains(&a)) {
        return true;
    }
    // Levenshtein, for short names.
    if a.len() > 64 || b.len() > 64 {
        return false;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (previous + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(here + 1);
            previous = here;
        }
    }
    row[b.len()] <= 2
}

/// A function that ran out of time: its timeout, and a longer one.
fn timed_out(call: &Call) -> Option<Cause> {
    let report = call.function.as_ref()?;
    let failure = call.failure.as_ref()?;
    // Lambda's own words only: a function whose code gave up on something
    // else (`ConnectTimeoutError`), or failed late, was not cut off.
    let timed_out = failure.code == "Sandbox.Timedout"
        || failure
            .message
            .as_deref()
            .is_some_and(|m| m.contains("Task timed out after"))
        || report
            .timeout_ms
            .is_some_and(|t| t > 0 && report.duration_ms >= t as f64);
    if !timed_out {
        return None;
    }
    let (function, _) = crate::functions::invoked(call)?;
    let timeout_s = report.timeout_ms? / 1000;
    // Cut off at its timeout, how long it needs is not known: the next step
    // of a few common timeouts at least three times as long.
    let needed = ((report.duration_ms / 1000.0).ceil() as u64 + 1).max(timeout_s * 3);
    let seconds = [3, 10, 30, 60, 120, 300, 900]
        .into_iter()
        .find(|s| *s >= needed)
        .unwrap_or(900);
    Some(Cause::TimedOut {
        fix: Fix::Timeout {
            function: function.clone(),
            seconds,
        },
        function,
        timeout_s,
    })
}

/// A function that ran out of memory: its configured limit, and a larger one.
fn out_of_memory(call: &Call) -> Option<Cause> {
    let report = call.function.as_ref()?;
    let failure = call.failure.as_ref()?;
    let msg = failure.message.as_deref().unwrap_or_default();
    let lower = msg.to_ascii_lowercase();
    let explicit_oom = failure.code.contains("OutOfMemory")
        || failure.code == "MemoryError"
        || lower.contains("out of memory");
    let killed_near_limit = report.near_memory()
        && (failure.code == "Runtime.ExitError"
            || lower.contains("signal: killed")
            || lower.contains("exit status 137"));
    if !explicit_oom && !killed_near_limit {
        return None;
    }
    let (function, _) = crate::functions::invoked(call)?;
    let current = report.memory_mb.max(128);
    let needed = current.saturating_mul(2);
    let memory_mb = [256, 512, 1024, 2048, 3008, 4096, 8192, 10240]
        .into_iter()
        .find(|m| *m >= needed)
        .unwrap_or(10240);
    Some(Cause::OutOfMemory {
        fix: Fix::Memory {
            function: function.clone(),
            memory_mb,
        },
        function,
        memory_mb: current,
    })
}

/// The queue an event source mapping was refused for, and the visibility
/// timeout AWS asks of it: six times the function's timeout.
fn visibility(call: &Call, message: &str, calls: &[Arc<Call>], resources: &[Group]) -> Option<Fix> {
    let function_timeout: u64 = message
        .split("Function timeout:")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let request: serde_json::Value = serde_json::from_str(&call.request.body).ok()?;
    let arn: Vec<&str> = request["EventSourceArn"].as_str()?.split(':').collect();
    let queue = arn.last()?.to_string();
    let id = ResourceId::new("sqs", arn.get(3).copied(), queue.clone());
    // The queue's URL as the inventory has it; before it has looked again (a
    // queue made a moment ago), as the call that made or named it was told.
    let url = resources
        .iter()
        .filter(|g| g.service == "sqs")
        .flat_map(|g| g.items.iter())
        .find(|q| q.key("sqs") == id)
        .map(|q| q.id.clone())
        .or_else(|| {
            calls.iter().rev().find_map(|c| {
                if c.service != "sqs" || ResourceId::of_call(c, &queue) != id {
                    return None;
                }
                let answer: serde_json::Value = serde_json::from_str(&c.response.body).ok()?;
                let url = answer["QueueUrl"].as_str()?;
                url.ends_with(&format!("/{queue}")).then(|| url.to_string())
            })
        })?;
    Some(Fix::Visibility {
        queue,
        url,
        region: id.region,
        seconds: function_timeout.saturating_mul(6).min(43_200),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Failure, Resource};

    fn call(seq: usize, id: u64, parent: Option<u64>, service: &str, operation: &str) -> Call {
        Call {
            seq,
            id,
            parent,
            internal: parent.is_some(),
            run: Some(1),
            service: service.into(),
            operation: operation.into(),
            status: 200,
            ..Default::default()
        }
    }

    fn failed(mut c: Call, code: &str, message: &str) -> Call {
        c.status = 400;
        c.failure = Some(Failure {
            code: code.into(),
            message: Some(message.into()),
            hint: None,
        });
        c
    }

    #[test]
    fn follows_a_failure_down_to_its_cause() {
        let put = call(0, 10, None, "s3", "PutObject");
        let mut invoke = call(1, 11, Some(10), "lambda", "Invoke");
        invoke.target = Some("fn/resize".into());
        let invoke = failed(invoke, "ValueError", "boom");
        let mut write = call(2, 12, Some(11), "dynamodb", "PutItem");
        write.target = Some("table/images".into());
        write.access = vec![Access::new(
            "dynamodb:PutItem",
            "arn:aws:dynamodb:us-east-1:000000000000:table/images",
        )];
        let write = failed(
            write,
            "AccessDeniedException",
            "User: arn:aws:sts::000000000000:assumed-role/resize-role/resize is not authorized to perform: dynamodb:PutItem because no identity-based policy allows the dynamodb:PutItem action",
        );
        let ok = call(3, 13, None, "s3", "ListBuckets");
        let calls: Vec<Arc<Call>> = [ok, put, invoke, write].into_iter().map(Arc::new).collect();
        let d = diagnose(&calls, None, &[], &[]).unwrap();
        assert_eq!(d.chain, vec![0, 1, 2]);
        assert_eq!(d.root, 2);
        match d.cause {
            Cause::NotAllowed { role, accesses } => {
                assert_eq!(role.as_deref(), Some("resize-role"));
                assert_eq!(accesses.len(), 1);
            }
            other => panic!("{other:?}"),
        }
        // Nothing failed: nothing to say.
        let fine: Vec<Arc<Call>> = vec![Arc::new(call(0, 1, None, "s3", "ListBuckets"))];
        assert!(diagnose(&fine, None, &[], &[]).is_none());
    }

    #[test]
    fn a_server_that_goes_on_fails_for_each_of_its_reasons() {
        let of = |c: Call, target: &str| {
            Arc::new(Call {
                run: Some(1),
                target: Some(target.into()),
                ..c
            })
        };
        let refused = |seq: usize, operation: &str, code: &str| {
            let c = call(seq, seq as u64 + 1, None, "x", operation);
            failed(c, code, "is not there at all")
        };
        let mut calls = vec![
            of(refused(0, "PutItem", "NoTable"), "table/a"),
            of(refused(1, "GetParameter", "NoParameter"), "param/b"),
            of(refused(2, "GetParameter", "NoParameter"), "param/b"),
            // It was handled: the server said nothing of it.
            of(refused(3, "SendMessage", "NoQueue"), "queue/c"),
        ];
        let run = Run {
            id: 1,
            printed: "NoTable: is not there at all\n at save\nNoParameter: is not there at all\n"
                .into(),
            ..Run::default()
        };
        let roots = |calls: &[Arc<Call>], run: &Run| {
            let e = explain(calls, Some(run), std::slice::from_ref(run), &[]);
            let all = e.why.iter().chain(&e.others);
            all.map(|d| d.root).collect::<Vec<_>>()
        };
        assert_eq!(roots(&calls, &run), [2, 0]);
        let stopped = Run {
            exit: Some(130),
            ..run.clone()
        };
        assert_eq!(roots(&calls, &stopped), [2, 0]);
        // It went through since: the code was fixed.
        calls.push(of(call(4, 5, None, "x", "PutItem"), "table/a"));
        assert_eq!(roots(&calls, &run), [2]);
    }

    #[test]
    fn what_aws_looked_for_and_went_on_without_is_no_reason() {
        let inside = |c: Call| Call {
            internal: true,
            ..failed(c, "NoSuchEntity", "The role cannot be found.")
        };
        let of = |c: Call| Arc::new(Call { run: Some(1), ..c });
        let run = Run {
            id: 1,
            exit: Some(1),
            ..Run::default()
        };
        let root = |calls: &[Arc<Call>]| {
            let runs = std::slice::from_ref(&run);
            diagnose(calls, Some(&run), runs, &[]).map(|d| d.root)
        };
        let mut calls = vec![
            of(call(0, 1, None, "lambda", "CreateFunction")),
            of(inside(call(1, 2, Some(1), "iam", "GetRole"))),
        ];
        assert_eq!(root(&calls), None);
        let invoke = failed(call(2, 3, None, "lambda", "Invoke"), "KeyError", "'price'");
        calls.push(of(invoke));
        assert_eq!(root(&calls), Some(2));
        // A workflow's step that looks for it is the workflow's.
        let calls = [
            of(call(0, 1, None, "states", "StartExecution")),
            of(inside(call(1, 2, Some(1), "iam", "GetRole"))),
        ];
        assert_eq!(root(&calls), Some(1));
    }

    #[test]
    fn says_why_what_a_call_named_is_not_there() {
        let mut create = call(0, 1, None, "dynamodb", "CreateTable");
        create.target = Some("table/orders".into());
        let mut delete = call(1, 2, None, "dynamodb", "DeleteTable");
        delete.target = Some("table/orders".into());
        let mut get = call(2, 3, None, "dynamodb", "GetItem");
        get.target = Some("table/orders · id=\"1\"".into());
        let get = failed(
            get,
            "ResourceNotFoundException",
            "Requested resource not found",
        );
        let calls: Vec<Arc<Call>> = [create, delete, get].into_iter().map(Arc::new).collect();
        let runs = vec![Run {
            id: 1,
            command: "make clean".into(),
            ..Default::default()
        }];
        let resources = vec![Group {
            service: "dynamodb",
            items: vec![Resource {
                name: "order".into(),
                ..Default::default()
            }],
        }];
        let d = diagnose(&calls, None, &runs, &resources).unwrap();
        match d.cause {
            Cause::Missing(m) => {
                assert_eq!(m.name, "orders");
                assert_eq!(m.deleted_by, Some((1, Some("make clean".into()))));
                assert_eq!(m.like, vec![ResourceId::new("dynamodb", None, "order")]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_missing_object_is_not_a_missing_bucket() {
        let object = |seq, operation: &str, key: &str| {
            let mut c = call(seq, seq as u64 + 1, None, "s3", operation);
            c.target = Some(format!("s3://shop/{key}"));
            c
        };
        let calls: Vec<Arc<Call>> = [
            object(0, "PutObject", "in/1001.json"),
            object(1, "PutObject", "in/1002.json"),
            object(2, "DeleteObject", "in/1002.json"),
            failed(object(3, "GetObject", "in/1002.json"), "NoSuchKey", ""),
        ]
        .into_iter()
        .map(Arc::new)
        .collect();
        match diagnose(&calls, None, &[], &[]).unwrap().cause {
            Cause::Missing(m) => {
                assert_eq!(m.name, "in/1002.json");
                assert_eq!(m.bucket.as_deref(), Some("shop"));
                assert_eq!(m.deleted_by.map(|(seq, _)| seq), Some(2));
                assert_eq!(m.like, vec![ResourceId::new("s3", None, "in/1001.json")]);
            }
            other => panic!("{other:?}"),
        }
        // Deleting something in the bucket did not delete the bucket.
        let gone = failed(object(4, "PutObject", "a"), "NoSuchBucket", "");
        match cause(&gone, &calls, &[], &[]) {
            Cause::Missing(m) => {
                assert_eq!((m.name.as_str(), m.bucket), ("shop", None));
                assert_eq!(m.deleted_by, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn names_a_resource_whole_and_only_when_there_is_one() {
        for (target, name) in [
            ("table/orders · id=\"1\"", Some("orders")),
            ("table/orders/index/by-day", Some("orders")),
            ("fn/resize:live", Some("resize")),
            ("s3://assets/a b/c.txt", Some("assets")),
            ("param/shop/db/url", Some("/shop/db/url")),
            ("param/flag", Some("flag")),
            ("secret/shop/db", Some("shop/db")),
            (
                "/aws/lambda/resize · 2026/01/01",
                Some("/aws/lambda/resize"),
            ),
            ("role/service/worker", Some("service/worker")),
            ("tables: carts, orders", None),
            ("tables: carts, orders · tx 2 items", None),
            ("tx 3 items", None),
            ("params: /a, /b (2 total)", None),
        ] {
            let mut c = call(0, 1, None, "x", "Y");
            c.target = Some(target.into());
            assert_eq!(name_of(&c).as_deref(), name, "{target}");
        }
    }

    #[test]
    fn the_same_name_in_another_region_is_what_was_meant() {
        let mut get = call(0, 1, None, "dynamodb", "GetItem");
        get.target = Some("table/orders".into());
        get.region = Some("eu-west-1".into());
        let get = failed(get, "ResourceNotFoundException", "");
        let resources = vec![Group {
            service: "dynamodb",
            items: vec![Resource {
                name: "orders".into(),
                ..Default::default()
            }],
        }];
        match cause(&get, &[], &[], &resources) {
            Cause::Missing(m) => {
                assert_eq!(m.like, vec![ResourceId::new("dynamodb", None, "orders")]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_error_of_your_own_api_is_yours() {
        let mut get = call(0, 1, None, "execute-api", "Invoke");
        get.target = Some("api/abc · GET /prod/orders/9".into());
        let mut get = failed(get, "NotFoundException", "no such order");
        get.status = 404;
        assert_eq!(cause(&get, &[], &[], &[]), Cause::YourApi { status: 404 });
        get.status = 403;
        get.response.headers = vec![(
            "x-amzn-ErrorType".into(),
            "MissingAuthenticationTokenException".into(),
        )];
        assert_eq!(
            cause(&get, &[], &[], &[]),
            Cause::ApiGateway { status: 403 }
        );
    }

    #[test]
    fn a_functions_own_error_is_neither_its_timeout_nor_its_memory() {
        let invoke = |report: crate::functions::Report, code: &str, message: &str| {
            let mut c = call(0, 1, None, "lambda", "Invoke");
            c.target = Some("fn/resize".into());
            c.request_id = Some("r".into());
            c.function = Some(report);
            cause(&failed(c, code, message), &[], &[], &[])
        };
        let late = crate::functions::Report {
            duration_ms: 2700.0,
            timeout_ms: Some(3000),
            memory_mb: 128,
            max_memory_mb: 60,
            ..Default::default()
        };
        for (code, message) in [
            ("ValueError", "bad order"),
            ("ConnectTimeoutError", "Connect timed out: db.internal"),
            ("KeyError", "'bathroom'"),
            ("ValueError", "over the memory limit of the plan"),
        ] {
            assert_eq!(
                invoke(late.clone(), code, message),
                Cause::Other(String::new()),
                "{code}"
            );
        }
        // Out of memory, and cut off while it struggled: memory is the cause.
        let full = crate::functions::Report {
            duration_ms: 3000.0,
            timeout_ms: Some(3000),
            memory_mb: 128,
            max_memory_mb: 128,
            ..Default::default()
        };
        assert!(matches!(
            invoke(full, "Runtime.ExitError", "signal: killed"),
            Cause::OutOfMemory { .. }
        ));
    }

    #[test]
    fn offers_the_fix_a_failure_asks_for() {
        let mut invoke = call(0, 1, None, "lambda", "Invoke");
        invoke.target = Some("fn/slow".into());
        invoke.request_id = Some("r".into());
        invoke.function = Some(crate::functions::Report {
            duration_ms: 3000.0,
            timeout_ms: Some(3000),
            ..Default::default()
        });
        let invoke = failed(
            invoke,
            "Sandbox.Timedout",
            "Task timed out after 3.00 seconds",
        );
        match cause(&invoke, &[], &[], &[]) {
            Cause::TimedOut { fix, timeout_s, .. } => {
                assert_eq!(timeout_s, 3);
                assert_eq!(
                    fix,
                    Fix::Timeout {
                        function: "slow".into(),
                        seconds: 10
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        let mut write = call(0, 1, None, "dynamodb", "PutItem");
        write.target = Some("table/slow · id=\"k1\"".into());
        let write = failed(write, "ProvisionedThroughputExceededException", "");
        assert!(matches!(
            cause(&write, &[], &[], &[]),
            Cause::Throttled {
                fix: Fix::OnDemand { .. },
                ..
            }
        ));
        let mut mapping = call(0, 1, None, "lambda", "CreateEventSourceMapping");
        mapping.request.body = r#"{"EventSourceArn":"arn:aws:sqs:us-east-1:000000000000:orders","FunctionName":"crasher"}"#.into();
        let mapping = failed(
            mapping,
            "InvalidParameterValueException",
            "Queue visibility timeout: 1 seconds is less than Function timeout: 3 seconds",
        );
        let resources = vec![Group {
            service: "sqs",
            items: vec![Resource {
                name: "orders".into(),
                id: "https://localhost/000000000000/orders".into(),
                ..Default::default()
            }],
        }];
        match cause(&mapping, &[], &[], &resources) {
            Cause::Visibility {
                fix: Some(Fix::Visibility { seconds, queue, .. }),
            } => {
                assert_eq!((seconds, queue.as_str()), (18, "orders"));
            }
            other => panic!("{other:?}"),
        }
        let mut oom = call(0, 1, None, "lambda", "Invoke");
        oom.target = Some("fn/heavy".into());
        oom.request_id = Some("r2".into());
        oom.function = Some(crate::functions::Report {
            duration_ms: 420.0,
            memory_mb: 128,
            max_memory_mb: 128,
            ..Default::default()
        });
        let oom = failed(
            oom,
            "Runtime.ExitError",
            "RequestId: r2 Error: Runtime exited with error: signal: killed",
        );
        match cause(&oom, &[], &[], &[]) {
            Cause::OutOfMemory {
                function,
                memory_mb,
                fix,
            } => {
                assert_eq!(function, "heavy");
                assert_eq!(memory_mb, 128);
                assert_eq!(
                    fix,
                    Fix::Memory {
                        function: "heavy".into(),
                        memory_mb: 256,
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(alike("orders", "order") && alike("Orders", "orders") && !alike("orders", "users"));
    }
}
