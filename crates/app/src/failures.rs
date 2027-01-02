//! What the tests a command ran died of, as Jest, Vitest, Mocha, Node's own
//! runner and `go test` print it: each failed test's name, its error, and
//! the line of your code it came from. Mocha, Node and `go test -v` also
//! say how each test went as it ends, so the calls before are its; the
//! others tell it all at the end.
//!
//! Lines come as [`crate::session::plain`] leaves them: without colors, and
//! without what they start with of blanks.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::suite::{Test, keep};

/// A line of your code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// As it was printed: often from the folder the command ran in.
    pub file: String,
    /// From 1.
    pub line: u32,
}

impl Place {
    /// `test_shop.py:12`, from the folder the command ran in.
    pub fn label(&self, dir: Option<&Path>) -> String {
        let file = Path::new(&self.file);
        let file = dir
            .and_then(|dir| file.strip_prefix(dir).ok())
            .unwrap_or(file);
        format!("{}:{}", file.display(), self.line)
    }

    /// The file, where it is there to be read inside the project folder.
    pub fn path(&self, dir: Option<&Path>) -> Option<PathBuf> {
        let dir = dir?;
        let base = std::fs::canonicalize(dir).ok()?;
        let file = Path::new(&self.file);
        let within_base = |candidate: PathBuf| {
            let canon = std::fs::canonicalize(candidate).ok()?;
            (canon.is_file() && canon.starts_with(&base)).then_some(canon)
        };
        within_base(dir.join(file)).or_else(|| {
            // (A JVM names the package's folder, not where the sources are.)
            SOURCES
                .iter()
                .find_map(|from| within_base(dir.join(from).join(file)))
        })
    }
}

/// The files whose lines are read as places.
const CODE: &[&str] = &[
    ".py", ".js", ".cjs", ".mjs", ".jsx", ".ts", ".cts", ".mts", ".tsx", ".go", ".java", ".kt",
    ".rb", ".php",
];

/// Where code that is not yours lives.
const OTHERS: &[&str] = &[
    "node_modules/",
    "site-packages/",
    "dist-packages/",
    "/lib/python3",
    "/pkg/mod/",
    "/go/src/",
    "/usr/lib/",
    "/libexec/",
    "node:",
    "node:internal/",
    "_testmain.go",
    "/gems/",
    "/lib/ruby/",
    "vendor/",
];

/// And the packages of it, as a JVM's stack names them.
const PACKAGES: &[&str] = &[
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "kotlin.",
    "kotlinx.",
    "software.amazon.",
    "com.amazonaws.",
    "io.netty.",
    "org.apache.",
    "org.gradle.",
    "org.junit.",
    "org.springframework.",
    "reactor.",
];

/// Where a JVM project keeps its packages.
const SOURCES: &[&str] = &[
    "src/main/java",
    "src/test/java",
    "src/main/kotlin",
    "src/test/kotlin",
    "src",
];

/// The file of a JVM's `at shop.Orders.save(Orders.java:9)`, by its package:
/// `shop/Orders.java`. `None` when it is not yours.
fn of_package(line: &str, file: &str) -> Option<String> {
    let (method, _) = line.strip_prefix("at ")?.split_once('(')?;
    // (`java.base/java.util...`, `app//shop.Orders...`.)
    let method = method.rsplit('/').next()?;
    if PACKAGES.iter().any(|p| method.starts_with(p)) {
        return None;
    }
    let class = method.rsplit_once('.')?.0;
    let package = class.rsplit_once('.').map_or("", |(package, _)| package);
    Some(match package {
        "" => file.into(),
        package => format!("{}/{file}", package.replace('.', "/")),
    })
}

/// The place a line of a traceback names, if it is in your code.
pub fn place(line: &str) -> Option<Place> {
    let (file, number) = named_in(line)?;
    if number == 0 {
        return None;
    }
    if file.ends_with(".java") || file.ends_with(".kt") {
        return Some(Place {
            file: of_package(line, file)?,
            line: number,
        });
    }
    // (Windows'.)
    let slashed = file.replace('\\', "/");
    // (A logger's name is before its file: `shop:shop.py:3`.)
    let yours = !OTHERS.iter().any(|other| slashed.contains(other))
        && !file.contains('<')
        && !file.get(2..).is_some_and(|rest| rest.contains(':'));
    yours.then(|| Place {
        file: file.into(),
        line: number,
    })
}

/// `File "shop.py", line 3`, `at save (/shop/orders.js:3:9)`,
/// `orders_test.go:3: ...`.
fn named_in(line: &str) -> Option<(&str, u32)> {
    let number = |text: &str| {
        let end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        text[..end].parse::<u32>().ok()
    };
    let after_last_ws = |text: &str| {
        text.char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8())
    };
    if let Some((file, rest)) = line
        .strip_prefix("File \"")
        .and_then(|l| l.split_once("\", line "))
    {
        if !CODE.iter().any(|end| file.ends_with(end)) {
            return None;
        }
        return Some((file, number(rest)?));
    }
    // PHP's: `#3 /shop/orders.php(9): save()`.
    if let Some((before, rest)) = line.split_once(".php(") {
        let from = after_last_ws(before);
        return Some((&line[from..before.len() + 4], number(rest)?));
    }
    line.match_indices(':').find_map(|(at, _)| {
        let before = &line[..at];
        if !CODE.iter().any(|end| before.ends_with(end)) {
            return None;
        }
        let line = number(&line[at + 1..])?;
        let from = before
            .rfind('(')
            .map(|i| i + 1)
            .unwrap_or_else(|| after_last_ws(before));
        let file = before[from..].trim_start_matches(['"', '\'', '[']);
        Some((file.strip_prefix("file://").unwrap_or(file), line))
    })
}

/// Take in the place `line` names. Python tells its calls from the outside
/// in, the others from the inside out: the innermost of yours is kept.
pub fn placed(known: &mut Option<Place>, line: &str) {
    if let Some(found) = place(line)
        && (known.is_none() || found.file.ends_with(".py"))
    {
        *known = Some(found);
    }
}

/// Where in your code the error a command ended with came from.
pub fn last_place(printed: &str) -> Option<Place> {
    let mut known = None;
    if let Some(at) = printed.rfind("Traceback (most recent call last)") {
        for line in printed[at..].lines().map(str::trim) {
            if line.starts_with("File \"") {
                placed(&mut known, line);
            }
        }
        return known;
    }
    // A stack is a run of `at …` lines; Go's follows `goroutine 1`. Java's
    // goes on with what it was caused by, which is nearer to the mistake.
    let (mut stack, mut go, mut php) = (false, false, false);
    let mut around = None;
    for line in printed.lines().map(str::trim) {
        if line.starts_with("at ") {
            if !std::mem::replace(&mut stack, true) {
                known = None;
                around = None;
            }
            placed(&mut known, line);
            continue;
        }
        if stack && line.starts_with("Caused by: ") {
            around = known.take().or(around);
            continue;
        }
        if stack && (line.starts_with("Suppressed: ") || line.starts_with("... ")) {
            continue;
        }
        stack = false;
        // Ruby's: `a.rb:3:in 'save': message (Code)`, then `from a.rb:9:in …`.
        if line.contains(".rb:") && line.contains(":in ") {
            if !line.starts_with("from ") {
                (known, around) = (None, None);
            }
            placed(&mut known, line);
            continue;
        }
        // PHP's: `Uncaught Code: message in a.php:3`, then `#0 a.php(9): …`.
        if line.contains("Uncaught ") && line.contains("PHP Fatal error")
            || line.starts_with("Fatal error: ")
        {
            php = true;
            (known, around) = (None, None);
        }
        if php && (line.starts_with('#') || line.contains(" in ")) {
            placed(&mut known, line);
            continue;
        }
        if line.starts_with("goroutine ") && !go {
            go = true;
            known = None;
        } else if go {
            placed(&mut known, line);
        }
    }
    known.or(around)
}

#[derive(Clone, Debug, Default)]
struct Failure {
    name: String,
    said: String,
    place: Option<Place>,
    /// Mocha's number for it.
    number: Option<usize>,
}

/// Whose words are being read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Part {
    #[default]
    Running,
    /// Node's list of what failed.
    Node,
    /// Mocha's.
    Mocha,
    /// Anyone's, one failure after another.
    Any,
}

/// A test that ended, as it was told.
#[derive(Clone, Debug)]
struct Mark {
    name: String,
    failed: bool,
    number: Option<usize>,
    to: u64,
}

/// As much as is kept of the tests.
const TESTS: usize = 20_000;

/// Reads the lines of a command's output as they come.
#[derive(Debug, Default)]
pub struct Failures {
    part: Part,
    all: Vec<Failure>,
    /// Those the lines read now are of: several of Vitest's share an error.
    open: std::ops::Range<usize>,
    /// Mocha's name of one goes on over lines, up to a colon.
    naming: bool,
    /// The file Jest is telling of.
    file: String,
    marks: Vec<Mark>,
    /// When the last mark was heard.
    heard: Option<Instant>,
    /// The marks do not say when each test ran.
    untimed: bool,
    /// Open `node:test` `describe()` suites (`▶ name`), whose closing line
    /// carries the cumulative duration of all child tests.
    suites: Vec<String>,
    /// The Go test running now, and what each printed.
    go: Option<String>,
    go_said: HashMap<String, Failure>,
}

impl Failures {
    /// How many tests were heard to end.
    pub fn ended(&self) -> usize {
        self.marks.len()
    }

    fn mark(&mut self, name: &str, failed: bool, number: Option<usize>, to: u64) {
        if self.marks.len() >= TESTS {
            self.untimed = true;
            return;
        }
        self.marks.push(Mark {
            name: name.into(),
            failed,
            number,
            to,
        });
    }

    /// A test that took `took` ended now: heard sooner after the one before
    /// it than that, they ran side by side, or were told of later.
    fn ran(&mut self, took: Option<Duration>, now: Instant) {
        const LATE: Duration = Duration::from_millis(15);
        if let (Some(took), Some(before)) = (took, self.heard)
            && now.duration_since(before) + LATE < took
        {
            self.untimed = true;
        }
        self.heard = Some(now);
    }

    fn begin(&mut self, name: String) -> Option<&mut Failure> {
        if self.all.len() >= TESTS {
            self.close();
            return None;
        }
        let at = self.all.len();
        if self.open.is_empty() || !self.all[self.open.start].said.is_empty() {
            self.open = at..at;
        }
        self.open.end = at + 1;
        self.all.push(Failure {
            name,
            ..Failure::default()
        });
        Some(&mut self.all[at])
    }

    fn close(&mut self) {
        self.open = 0..0;
    }

    /// A line was printed, the output's first `to` bytes.
    pub fn line(&mut self, line: &str, to: u64, now: Instant) {
        if self.heard.is_none() {
            self.heard = Some(now);
        }
        if self.naming {
            if let Some(failure) = self.all.get_mut(self.open.start) {
                let name = &mut failure.name;
                name.push(' ');
                name.push_str(line.trim_end_matches(':'));
                self.naming = !line.ends_with(':') && name.len() < 1000;
            } else {
                self.naming = false;
            }
            return;
        }
        if self.go(line, to, now) || self.heading(line, to, now) {
            return;
        }
        for failure in &mut self.all[self.open.clone()] {
            keep(&mut failure.said, line);
            placed(&mut failure.place, line);
        }
    }

    /// Whether the line parts one test's words from another's.
    fn heading(&mut self, line: &str, to: u64, now: Instant) -> bool {
        // Jest: `● shop › saves an order`.
        if let Some(name) = line.strip_prefix("● ") {
            self.close();
            self.part = Part::Any;
            let name = match name {
                "Console" => return true,
                "Test suite failed to run" => self.file.clone(),
                name => name.to_string(),
            };
            // (Told again at the end of a long run.)
            if !self.all.iter().any(|f| f.name == name) {
                self.begin(name);
            }
            return true;
        }
        if let Some(rest) = line.strip_prefix("FAIL ") {
            let rest = rest.trim();
            // Vitest: `FAIL shop.test.ts > shop > saves an order`.
            if let Some((_, name)) = rest.split_once(" > ") {
                self.part = Part::Any;
                self.begin(name.into());
            } else if let Some((file, _)) = rest.split_once(" [ ") {
                self.part = Part::Any;
                self.begin(file.into());
            } else {
                self.close();
                self.file = rest.split(" (").next().unwrap_or(rest).into();
            }
            return true;
        }
        if line.starts_with("⎯⎯")
            || line.starts_with("PASS ")
            || line.starts_with("Test Suites: ")
            || line == "Summary of all failing tests"
        {
            self.close();
            return true;
        }
        match self.part {
            Part::Running => {}
            Part::Node => {
                if let Some((false, name, _)) = checked(line) {
                    self.close();
                    self.begin(name.into());
                    return true;
                }
                if line.starts_with("test at ") {
                    self.close();
                    return true;
                }
                return false;
            }
            Part::Mocha => {
                let Some((number, name)) = numbered(line) else {
                    return false;
                };
                self.close();
                if let Some(failure) = self.begin(name.trim_end_matches(':').into()) {
                    failure.number = Some(number);
                    self.naming = !name.ends_with(':');
                }
                return true;
            }
            Part::Any => return false,
        }
        // Node: `▶ suite`, `✖ failing tests:`, then each. Mocha: `2 failing`.
        if let Some(suite) = line.strip_prefix("▶ ") {
            if self.suites.len() < 128 {
                self.suites.push(suite.trim().into());
            }
            return true;
        }
        if line == "✖ failing tests:" {
            self.part = Part::Node;
            return true;
        }
        if line
            .strip_suffix(" failing")
            .is_some_and(|n| n.parse::<usize>().is_ok())
        {
            self.part = Part::Mocha;
            return true;
        }
        // As they go: `✔ reads the key (3ms)`, `1) saves an order`.
        if let Some((passed, name, took)) = checked(line) {
            if self.suites.last().is_some_and(|s| s == name) {
                // Closing a `describe()` suite prints the cumulative duration of
                // its children, not a separate test's runtime.
                self.suites.pop();
            } else {
                self.ran(took, now);
                self.mark(name, !passed, None, to);
            }
        } else if let Some((number, name)) = numbered(line) {
            self.ran(None, now);
            self.mark(name, true, Some(number), to);
        }
        false
    }

    /// What `go test` says of its tests: whether the line is of it.
    fn go(&mut self, line: &str, to: u64, now: Instant) -> bool {
        if let Some(rest) = line.strip_prefix("=== ") {
            let Some((what, name)) = rest.split_once(' ') else {
                return false;
            };
            match what {
                // The one that started it waits: what it did until now is its.
                "RUN" => {
                    if let Some(before) = self.go.take() {
                        self.mark(&before, false, None, to);
                    }
                    self.heard = Some(now);
                }
                "NAME" => {}
                // They run side by side.
                "PAUSE" | "CONT" => self.untimed = true,
                _ => return false,
            }
            self.close();
            self.go = Some(name.trim().into());
            return true;
        }
        for (what, failed) in [("--- PASS: ", 0), ("--- SKIP: ", 0), ("--- FAIL: ", 1)] {
            let Some((name, took)) = line
                .strip_prefix(what)
                .and_then(|rest| rest.rsplit_once(" ("))
            else {
                continue;
            };
            self.close();
            if self.go.as_deref() == Some(name) {
                self.go = None;
                self.ran(seconds(took), now);
                self.mark(name, failed == 1, None, to);
            }
            let said = self.go_said.remove(name).unwrap_or_default();
            if failed == 1
                && let Some(slot) = self.begin(name.into())
            {
                *slot = Failure {
                    name: name.into(),
                    ..said
                };
            }
            return true;
        }
        if line == "FAIL"
            || line.starts_with("FAIL\t")
            || (line.starts_with("FAIL ") && (self.go.is_some() || !self.go_said.is_empty()))
            || line.starts_with("ok ")
        {
            self.close();
            self.go = None;
            self.go_said.clear();
            return line == "FAIL";
        }
        if let Some(name) = &self.go
            && (self.go_said.contains_key(name) || self.go_said.len() < TESTS)
        {
            let failure = self.go_said.entry(name.clone()).or_default();
            keep(&mut failure.said, line);
            placed(&mut failure.place, line);
        }
        false
    }

    /// The tests that failed; and, where each is known to have run after the
    /// one before it, those that did not, in the order they ran.
    pub fn tests(&self) -> Vec<Test> {
        let failures: Vec<&Failure> = self
            .all
            .iter()
            // A Go test of tests that failed has nothing to say itself.
            .filter(|f| {
                let within = format!("{}/", f.name);
                !(f.said.trim().is_empty() && self.all.iter().any(|o| o.name.starts_with(&within)))
            })
            .collect();
        let of = |f: &Failure, to| Test {
            mark: 'F',
            name: f.name.clone(),
            said: f.said.clone(),
            place: f.place.clone(),
            to,
        };
        self.timed(&failures, of)
            .unwrap_or_else(|| failures.iter().map(|f| of(f, None)).collect())
    }

    fn timed(
        &self,
        failures: &[&Failure],
        of: impl Fn(&Failure, Option<u64>) -> Test,
    ) -> Option<Vec<Test>> {
        if self.untimed || failures.is_empty() {
            return None;
        }
        let mut left: Vec<&&Failure> = failures.iter().collect();
        let mut tests = Vec::new();
        let mut before = 0;
        for mark in &self.marks {
            // (A group of tests is marked as one that failed, too.)
            let at = left.iter().position(|f| match mark.number {
                Some(_) => f.number == mark.number,
                None => f.name == mark.name,
            });
            let failure = at.filter(|_| mark.failed).map(|at| left.remove(at));
            // Heard at once with the one before: which calls are whose?
            if failure.is_some() && mark.to == before {
                return None;
            }
            before = mark.to;
            tests.push(match failure {
                Some(failure) => of(failure, Some(mark.to)),
                None => Test {
                    mark: '.',
                    name: mark.name.clone(),
                    to: Some(mark.to),
                    ..Test::default()
                },
            });
        }
        left.is_empty().then_some(tests)
    }
}

/// `✔ reads the key (3.2ms)`, `✖ saves an order (12ms)`, `✓ reads the key`:
/// whether it passed, and how long it took.
fn checked(line: &str) -> Option<(bool, &str, Option<Duration>)> {
    let (sign, rest) = line.split_once(' ')?;
    let passed = match sign {
        "✔" | "✓" => true,
        "✖" => false,
        _ => return None,
    };
    let took = rest.rsplit_once(" (").and_then(|(name, took)| {
        let ms: f64 = took.strip_suffix("ms)")?.parse().ok()?;
        Some((name, Duration::try_from_secs_f64(ms / 1000.0).ok()?))
    });
    Some(match took {
        Some((name, took)) => (passed, name, Some(took)),
        None => (passed, rest, None),
    })
}

/// `2) sends a notice`.
fn numbered(line: &str) -> Option<(usize, &str)> {
    let (number, name) = line.split_once(") ")?;
    Some((number.parse().ok()?, name))
}

/// `0.02s)`.
fn seconds(took: &str) -> Option<Duration> {
    let s: f64 = took.strip_suffix("s)")?.parse().ok()?;
    Duration::try_from_secs_f64(s).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{session::plain, suite::Suite};

    fn at(printed: &str) -> Option<String> {
        last_place(printed).map(|p| format!("{}:{}", p.file, p.line))
    }

    #[test]
    fn your_line_in_the_stack_of_each_language() {
        let java = "Exception in thread \"main\" shop.SaveFailed: no\n\
            \tat shop.Orders.save(Orders.java:21)\n\
            \tat shop.Main.main(Main.java:5)\n\
            Caused by: software.amazon.awssdk.services.dynamodb.model.DynamoDbException: no\n\
            \tat software.amazon.awssdk.core.internal.Handler.run(Handler.java:74)\n\
            \tat java.base/java.util.Optional.map(Optional.java:260)\n\
            \tat app//shop.Store.put(Store.java:9)\n\
            \t... 2 more\n";
        assert_eq!(at(java).as_deref(), Some("shop/Store.java:9"));
        let java = java.replace("shop.Store.put(Store", "java.util.Map.of(Map");
        assert_eq!(at(&java).as_deref(), Some("shop/Orders.java:21"));
        assert_eq!(
            at("\tat BadKey.main(BadKey.java:3)\n").as_deref(),
            Some("BadKey.java:3")
        );
        let ruby = "/var/lib/gems/3.2/gems/aws-sdk-core-3/lib/raise_errors.rb:17:in `call': no (Aws::Errors::X)\n\
            \tfrom /usr/lib/ruby/3.2/net/http.rb:9:in `start'\n\
            \tfrom orders.rb:4:in `save'\n\
            \tfrom main.rb:12:in `<main>'\n";
        assert_eq!(at(ruby).as_deref(), Some("orders.rb:4"));
        let php = "PHP Fatal error:  Uncaught Aws\\X: no in /shop/vendor/aws/src/Handler.php:196\n\
            Stack trace:\n\
            #0 /shop/vendor/aws/src/Client.php(86): execute()\n\
            #1 /shop/orders.php(7): Aws\\AwsClient->__call()\n\
            #2 /shop/main.php(3): save()\n\
            #3 {main}\n  thrown in /shop/vendor/aws/src/Handler.php on line 196\n";
        assert_eq!(at(php).as_deref(), Some("/shop/orders.php:7"));
    }

    /// What a runner printed, in full, of the same tests: one saves to a
    /// table that is not there, one waits for a message that was filtered
    /// out, one reads a parameter that is not there; and one that passed.
    fn whole(said: &str) -> Vec<Test> {
        let mut suite = Suite::default();
        suite.read(said.as_bytes());
        suite.tests()
    }

    /// The same, each line `apart` after the last.
    fn heard(said: &str, apart: Duration) -> Vec<Test> {
        let mut failures = Failures::default();
        let (mut to, mut now) = (0, Instant::now());
        for line in said.split_inclusive('\n') {
            to += line.len() as u64;
            now += apart;
            failures.line(plain(line.as_bytes()).trim(), to, now);
        }
        failures.tests()
    }

    fn check(tests: &[Test], names: [&str; 3], file: &str, lines: [u32; 3]) {
        let failed: Vec<_> = tests.iter().filter(|t| t.failed()).collect();
        assert_eq!(failed.len(), 3, "{tests:#?}");
        let said = ["ResourceNotFoundException", "", "ParameterNotFound"];
        for i in 0..3 {
            assert_eq!(failed[i].name, names[i]);
            let place = failed[i].place.as_ref().expect("a place");
            assert!(place.file.ends_with(file), "{place:?}");
            assert_eq!(place.line, lines[i]);
            assert!(failed[i].said.contains(said[i]), "{}", failed[i].said);
            // Nothing of another's.
            assert_eq!(failed[i].said.contains("ParameterNotFound"), i == 2);
        }
    }

    const NAMES: [&str; 3] = ["saves an order", "sends a notice", "reads the key"];

    #[test]
    fn reads_what_each_runner_says_at_the_end() {
        let jest = NAMES.map(|n| format!("shop › {n}"));
        let of = |file| std::fs::read_to_string(format!("tests/said/{file}.txt")).unwrap();
        let tests = whole(&of("jest"));
        check(
            &tests,
            jest.each_ref().map(|n| &**n),
            "shop.jest.test.js",
            [4, 5, 6],
        );
        assert!(tests.iter().all(|t| t.to.is_none()));
        let vitest = NAMES.map(|n| format!("shop > {n}"));
        let tests = whole(&of("vitest"));
        check(
            &tests,
            vitest.each_ref().map(|n| &**n),
            "shop.vitest.test.mjs",
            [4, 5, 6],
        );
        // Told apart by when they ran only where that was heard.
        let mocha = NAMES.map(|n| format!("shop {n}"));
        let mocha = mocha.each_ref().map(|n| &**n);
        check(&whole(&of("mocha")), mocha, "shop.mocha.cjs", [4, 5, 6]);
        check(&whole(&of("node")), NAMES, "shop.node.mjs", [4, 5, 6]);
        assert!(whole(&of("node")).iter().all(|t| t.to.is_none()));
        for runner in ["pytest-n", "pytest-sugar", "pytest-cov"] {
            let mut tests = whole(&of(runner));
            tests.sort_by_key(|t| t.place.as_ref().map(|p| p.line));
            let names = [
                "test_saves_an_order",
                "test_sends_a_notice",
                "test_reads_the_key",
            ];
            check(&tests, names, "test_shop.py", [6, 10, 11]);
        }
    }

    #[test]
    fn tells_when_each_test_ran_where_it_was_heard() {
        let of = |file| std::fs::read_to_string(format!("tests/said/{file}.txt")).unwrap();
        let slow = Duration::from_secs(2);
        for (runner, file) in [("mocha", "shop.mocha.cjs"), ("node", "shop.node.mjs")] {
            let tests = heard(&of(runner), slow);
            let names: Vec<_> = tests
                .iter()
                .filter(|t| t.failed())
                .map(|t| &*t.name)
                .collect();
            check(&tests, [names[0], names[1], names[2]], file, [4, 5, 6]);
            assert_eq!(
                (tests[0].mark, &*tests[0].name),
                ('.', "refuses unknown queue")
            );
            assert!(tests.windows(2).all(|t| t[0].to < t[1].to), "{tests:#?}");
        }
        // Sooner than they took: files run side by side, told in turn.
        let tests = heard(&of("node"), Duration::from_millis(1));
        assert!(tests.iter().all(|t| t.to.is_none()));
        // Go's: one test passed, two did not.
        let tests = heard(&of("go-v"), slow);
        let marks: String = tests.iter().map(|t| t.mark).collect();
        assert_eq!(marks, ".FF", "{tests:#?}");
        assert!(tests.iter().all(|t| t.to.is_some()));
        assert_eq!(
            tests[2].said.trim(),
            "shop_test.go:7: got 0 messages, want 1"
        );
        assert_eq!(
            tests[2].place.as_ref().unwrap().label(None),
            "shop_test.go:7"
        );
        let tests = heard(&of("go"), slow);
        assert_eq!(tests.len(), 2, "{tests:#?}");
        assert!(tests[0].to.is_none() && tests[0].said.contains("operation error DynamoDB"));
    }

    #[test]
    fn tells_gos_tests_within_tests_apart() {
        let said = "=== RUN   TestShop\n=== RUN   TestShop/saves\n    shop_test.go:9: gone\n=== RUN   TestShop/reads\n--- FAIL: TestShop (0.10s)\n    --- FAIL: TestShop/saves (0.05s)\n    --- PASS: TestShop/reads (0.05s)\nFAIL\n";
        let tests = heard(said, Duration::from_secs(1));
        assert_eq!(tests.len(), 1, "{tests:#?}");
        assert_eq!(tests[0].name, "TestShop/saves");
        assert_eq!(tests[0].said.trim(), "shop_test.go:9: gone");
    }

    #[test]
    fn several_tests_share_what_vitest_says_once() {
        let said = " FAIL  a.test.ts > one\n FAIL  a.test.ts > two\nError: gone\n ❯ a.test.ts:3:1\n⎯⎯⎯⎯\n FAIL  b.test.ts [ b.test.ts ]\nError: no such module\n";
        let tests = whole(said);
        let all: Vec<_> = tests
            .iter()
            .map(|t| (&*t.name, t.said.lines().next().unwrap()))
            .collect();
        assert_eq!(
            all,
            [
                ("one", "Error: gone"),
                ("two", "Error: gone"),
                ("b.test.ts", "Error: no such module")
            ]
        );
    }

    #[test]
    fn says_nothing_of_a_command_that_ran_no_tests() {
        for said in [
            "\x1b[32m✔\x1b[0m built in 3ms\n1) install\n2) run\nFAIL to connect\nok done\n",
            "=== deploy ===\nerror: no\n",
        ] {
            assert_eq!(whole(said), []);
        }
    }

    #[test]
    fn finds_the_line_of_your_code() {
        let of = |line| place(line).map(|p| p.label(None));
        assert_eq!(
            of("File \"/home/me/a b/shop.py\", line 12, in save").as_deref(),
            Some("/home/me/a b/shop.py:12")
        );
        assert_eq!(
            of("at save (file:///home/me/shop.mjs:3:9)").as_deref(),
            Some("/home/me/shop.mjs:3")
        );
        assert_eq!(of("❯ src/shop.ts:3:9").as_deref(), Some("src/shop.ts:3"));
        assert_eq!(
            of("at async C:\\me\\shop.js:3:9").as_deref(),
            Some("C:\\me\\shop.js:3")
        );
        for other in [
            "at next (/home/me/node_modules/x/a.js:3:9)",
            "at node:internal/process/task_queues.js:103:5",
            "File \"/usr/lib/python3.13/json/__init__.py\", line 3, in loads",
            "File \"<string>\", line 3, in <module>",
            "http://127.0.0.1:4510",
            "shop.py is 3:4",
            "DEBUG shop.orders:orders.py:12 saved",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
        let python = "Traceback (most recent call last):\nFile \"run.py\", line 9, in <module>\nFile \"shop.py\", line 3, in save\nFile \"/x/site-packages/botocore/client.py\", line 1, in _api_call\nbotocore.errorfactory.X: gone\n";
        assert_eq!(last_place(python).unwrap().label(None), "shop.py:3");
        let node = "at old (/me/old.js:1:1)\nretrying\nX: gone\nat h (/me/node_modules/a.js:1:1)\nat save (/me/shop.js:3:9)\nat main (/me/run.js:9:1)\n";
        assert_eq!(
            last_place(node).unwrap().label(Some(Path::new("/me"))),
            "shop.js:3"
        );
        let go = "panic: gone\n\ngoroutine 1 [running]:\nmain.save(...)\n/me/shop.go:3\nmain.main()\n/me/run.go:9 +0x1d\n";
        assert_eq!(last_place(go).unwrap().label(None), "/me/shop.go:3");
        assert_eq!(last_place("all is well\n"), None);
    }

    #[test]
    fn hardening_rejects_traversal_line_zero_and_handles_unicode_ws() {
        // Multi-byte whitespace before file path must never panic on UTF-8 slicing.
        assert_eq!(
            place("at\u{00A0}shop.js:12:3")
                .map(|p| p.label(None))
                .as_deref(),
            Some("shop.js:12")
        );
        assert_eq!(
            place("#0\u{3000}/shop/orders.php(9): save()")
                .map(|p| p.label(None))
                .as_deref(),
            Some("/shop/orders.php:9")
        );
        // JVM line 0 is ignored rather than underflowing.
        assert_eq!(place("at shop.Orders.save(Orders.java:0)"), None);
        // Python non-code file paths are ignored.
        assert_eq!(place("File \"/etc/passwd\", line 1, in <module>"), None);
        // Go `internal/` packages belong to the user's repo, not Node internals.
        assert_eq!(
            place("internal/orders/store.go:42: failed")
                .map(|p| p.label(None))
                .as_deref(),
            Some("internal/orders/store.go:42")
        );
        // Place::path rejects escapes outside project dir and None dir.
        let dir = std::env::temp_dir().join(format!("lenslet-place-{}", std::process::id()));
        let outside =
            std::env::temp_dir().join(format!("lenslet-place-out-{}.py", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("shop.py"), "x = 1\n").unwrap();
        std::fs::write(&outside, "secret = 1\n").unwrap();
        let inside = Place {
            file: "shop.py".into(),
            line: 1,
        };
        assert!(inside.path(Some(&dir)).is_some());
        assert!(inside.path(None).is_none());
        let abs_escape = Place {
            file: outside.to_string_lossy().into_owned(),
            line: 1,
        };
        assert!(abs_escape.path(Some(&dir)).is_none());
        let rel_escape = Place {
            file: format!("../{}", outside.file_name().unwrap().to_string_lossy()),
            line: 1,
        };
        assert!(rel_escape.path(Some(&dir)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);

        // Realistic `node --test` describe() suite timing: suite closing line
        // arrives immediately after the last test with cumulative duration.
        let mut f = Failures::default();
        let mut now = Instant::now();
        let mut to = 0u64;
        let mut feed = |line: &str, dt_ms: u64| {
            now += Duration::from_millis(dt_ms);
            to += line.len() as u64 + 1;
            f.line(line, to, now);
        };
        feed("▶ shop", 0);
        feed("✔ a (50ms)", 55);
        feed("✖ b (60ms)", 65);
        feed("✖ shop (120ms)", 1);
        feed("✖ failing tests:", 1);
        feed("✖ b (60ms)", 1);
        feed("Error: boom", 1);
        let tests = f.tests();
        assert_eq!(tests.len(), 2, "{tests:#?}");
        assert!(tests.iter().all(|t| t.to.is_some()), "{tests:#?}");
    }
}
