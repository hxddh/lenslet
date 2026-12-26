//! The tests a command ran, read from what pytest and unittest print as they
//! go (the others are read in [`crate::failures`]): a mark as each test ends,
//! then what each failed test died of, then how many passed and failed. A
//! call belongs to the test whose mark came next after it. Where the marks do
//! not add up to the count at the end, or tests ran side by side, only what
//! each failed test died of is known.

use std::time::Instant;

use crate::{
    failures::{Failures, Place, placed},
    session::plain,
};

/// One test that ran, or the setup or teardown of one that failed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Test {
    /// As pytest and unittest mark it: `.` passed, `F` failed, `E` an error,
    /// `s` skipped, `x` failed as expected.
    pub mark: char,
    pub name: String,
    /// The error it died of, or the end of its traceback.
    pub said: String,
    /// The line of your code it came from.
    pub place: Option<Place>,
    /// How much the command had printed when its mark was heard: the calls
    /// that arrived before, and after the test before it, are its. `None`
    /// where the tests cannot be told apart by when they ran.
    pub to: Option<u64>,
}

impl Test {
    pub fn failed(&self) -> bool {
        matches!(self.mark, 'F' | 'E')
    }
}

/// As much as is kept of a line, of what one test said, and of the tests.
const LINE: usize = 16 * 1024;
const SAID: usize = 16 * 1024;
const TESTS: usize = 20_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Part {
    /// Tests run, and leave their marks.
    #[default]
    Running,
    /// What pytest's failed tests died of.
    Pytest,
    /// What unittest's did.
    Unittest,
}

/// What a failed test was said to have died of.
#[derive(Debug, Default)]
struct Section {
    mark: char,
    name: String,
    said: String,
    place: Option<Place>,
}

/// Reads a command's output as it comes.
#[derive(Debug, Default)]
pub struct Suite {
    /// How much was printed so far, in bytes.
    pub total: u64,
    /// The marks heard so far.
    ended: usize,
    line: Vec<u8>,
    /// The marks already read in this line.
    counted: usize,
    /// unittest's `-v` named a test, and has not yet said how it went.
    pending: bool,
    part: Part,
    tests: Vec<Test>,
    sections: Vec<Section>,
    /// pytest's list of failures at the end, where it shows no sections.
    listed: Vec<Section>,
    /// The kind of the sections being read.
    mark: char,
    /// unittest's `Ran 3 tests`.
    ran: Option<usize>,
    /// The tests of the suites that ended and added up.
    sure: Vec<Test>,
    /// They cannot be told apart.
    unclear: bool,
    /// What failed in those that did not add up.
    untimed: Vec<Test>,
    /// What the other runners say.
    others: Failures,
}

impl Suite {
    /// The command printed `text`: whether a test ended in it.
    pub fn read(&mut self, text: &[u8]) -> bool {
        let now = Instant::now();
        let before = self.ended + self.others.ended();
        self.total += text.len() as u64;
        let mut lines = text.split(|b| *b == b'\n').peekable();
        while let Some(part) = lines.next() {
            let room = LINE.saturating_sub(self.line.len());
            self.line.extend_from_slice(&part[..part.len().min(room)]);
            let whole = lines.peek().is_some();
            if whole || (!part.is_empty() && self.part == Part::Running) {
                let line = plain(&self.line);
                self.heard(line.trim(), whole);
                if whole {
                    self.others.line(line.trim(), self.total, now);
                }
            }
            if whole {
                self.line.clear();
                self.counted = 0;
            }
        }
        self.ended + self.others.ended() > before
    }

    /// The tests, in the order they ran; or, where they cannot be told
    /// apart, those that failed.
    pub fn tests(&self) -> Vec<Test> {
        // (Marks no count came after: cut short.)
        let short = self.tests.iter().any(Test::failed);
        if !self.unclear && !short && !self.sure.is_empty() {
            return self.sure.clone();
        }
        let sure = self.sure.iter().filter(|t| t.failed()).cloned();
        let failed: Vec<Test> = sure
            .map(|t| Test { to: None, ..t })
            .chain(self.untimed.iter().cloned())
            .collect();
        if failed.is_empty() {
            return self.others.tests();
        }
        failed
    }

    fn heard(&mut self, line: &str, whole: bool) {
        if self.part == Part::Running {
            if parallel(line) {
                self.unclear = true;
            }
            let found = self.marks(line, whole);
            for mark in found.chars().skip(self.counted) {
                if self.tests.len() + self.sure.len() >= TESTS {
                    self.unclear = true;
                    break;
                }
                self.ended += 1;
                self.tests.push(Test {
                    mark,
                    to: Some(self.total),
                    ..Test::default()
                });
            }
            self.counted = self.counted.max(found.chars().count());
        }
        if !whole {
            return;
        }
        if let Some(title) = ruled(line, '=') {
            match title {
                "FAILURES" | "ERRORS" => {
                    self.part = Part::Pytest;
                    self.mark = if title == "ERRORS" { 'E' } else { 'F' };
                    return;
                }
                "short test summary info" => {
                    self.part = Part::Pytest;
                    self.mark = ' ';
                    return;
                }
                "" if !self.tests.is_empty() => {
                    self.part = Part::Unittest;
                    self.mark = ' ';
                    return;
                }
                // What else is told there (the coverage, the slowest tests)
                // has rules of its own.
                title if !title.is_empty() && self.part == Part::Pytest => self.mark = '-',
                _ => {}
            }
        }
        // pytest-sugar tells each failure as it comes, under a rule.
        if ruled(line, '―').is_some_and(|title| !title.is_empty()) {
            self.part = Part::Pytest;
            self.mark = 'F';
            self.unclear = true;
        } else if self.unclear && self.part == Part::Pytest && line.starts_with("Results (") {
            return self.over(Counts::default());
        }
        if let Some(counts) = counts(ruled(line, '=').unwrap_or(line)) {
            return self.over(counts);
        }
        if let Some(n) = line
            .strip_prefix("Ran ")
            .and_then(|l| l.split_once(" test"))
            .and_then(|(n, _)| n.parse().ok())
        {
            self.ran = Some(n);
            return;
        }
        if let Some(ran) = self.ran
            && let Some(bad) = verdict(line)
        {
            let passed = ran.checked_sub(bad.iter().map(|(_, n)| n).sum());
            let of = |what: &str| bad.iter().find(|(w, _)| w == what).map_or(0, |(_, n)| *n);
            let whole = passed.is_some() && ran == self.tests.len();
            return self.over(Counts {
                passed: if whole {
                    passed.unwrap_or(0)
                } else {
                    usize::MAX
                },
                failed: of("failures"),
                errors: of("errors"),
            });
        }
        match self.part {
            Part::Running => {}
            Part::Pytest => self.pytest(line),
            Part::Unittest => self.unittest(line),
        }
    }

    /// The marks in a line of progress, one character each.
    fn marks(&mut self, line: &str, whole: bool) -> String {
        // pytest -v: `test_shop.py::test_a FAILED [ 33%]`
        if let Some((_, rest)) = line.split_once("::") {
            const WORDS: [(&str, char); 6] = [
                ("PASSED", '.'),
                ("FAILED", 'F'),
                ("ERROR", 'E'),
                ("SKIPPED", 's'),
                ("XFAIL", 'x'),
                ("XPASS", 'X'),
            ];
            return rest
                .split(' ')
                .skip(1)
                .find_map(|word| WORDS.iter().find(|(w, _)| *w == word))
                .map(|(_, mark)| mark.to_string())
                .unwrap_or_default();
        }
        // unittest -v: `test_a (test_shop.T.test_a) ... FAIL`
        let result = |said: &str| match said {
            "ok" => Some('.'),
            "FAIL" => Some('F'),
            "ERROR" => Some('E'),
            "expected failure" => Some('x'),
            "unexpected success" => Some('X'),
            _ => said.starts_with("skipped ").then_some('s'),
        };
        if let Some((_, said)) = line.rsplit_once(" ...") {
            let mark = result(said.trim());
            self.pending = mark.is_none();
            return mark.map(String::from).unwrap_or_default();
        }
        if self.pending
            && whole
            && let Some(mark) = result(line)
        {
            self.pending = false;
            return mark.to_string();
        }
        // `.F`, `test_shop.py .F [100%]`
        let line = match line.rsplit_once('[') {
            Some((marks, percent)) if percent.ends_with("%]") => marks.trim_end(),
            _ => line,
        };
        let marks = match line.split_once(' ') {
            Some((file, marks)) if file.ends_with(".py") => marks,
            _ => line,
        };
        if marks.chars().all(|c| ".FEsxXuR".contains(c)) {
            marks.replace('u', "X")
        } else {
            String::new()
        }
    }

    /// A line of what pytest's failed tests died of.
    fn pytest(&mut self, line: &str) {
        if self.mark == '-' {
            return;
        }
        if self.mark == ' ' {
            // `FAILED test_shop.py::T::test_a - KeyError: 'id'`
            let Some((what, rest)) = line.split_once(' ') else {
                return;
            };
            let mark = match what {
                "FAILED" => 'F',
                "ERROR" => 'E',
                _ => return,
            };
            let (name, said) = rest.split_once(" - ").unwrap_or((rest, ""));
            let name = name.split_once("::").map_or(name, |(_, n)| n);
            self.listed.push(Section {
                mark,
                name: name.replace("::", "."),
                said: died_of(said),
                place: None,
            });
        } else if let Some(name) = ruled(line, '_')
            .or_else(|| ruled(line, '―'))
            .filter(|n| !n.is_empty())
        {
            let name = name
                .strip_prefix("ERROR at setup of ")
                .or_else(|| name.strip_prefix("ERROR at teardown of "))
                .unwrap_or(name);
            self.sections.push(Section {
                mark: self.mark,
                name: name.into(),
                ..Section::default()
            });
        } else if let Some(section) = self.sections.last_mut() {
            match line.strip_prefix("E ") {
                Some(said) => keep(&mut section.said, &died_of(said)),
                None => placed(&mut section.place, line),
            }
        }
    }

    /// A line of what unittest's failed tests died of.
    fn unittest(&mut self, line: &str) {
        for (what, mark) in [("ERROR: ", 'E'), ("FAIL: ", 'F')] {
            // (After a rule, which left the kind blank.)
            if self.mark == ' '
                && let Some(name) = line.strip_prefix(what)
            {
                self.mark = mark;
                self.sections.push(Section {
                    mark,
                    name: name.split(' ').next().unwrap_or(name).into(),
                    ..Section::default()
                });
                return;
            }
        }
        if ruled(line, '-').is_none()
            && let Some(section) = self.sections.last_mut()
        {
            keep(&mut section.said, line);
            placed(&mut section.place, line);
        }
    }

    /// A suite ended, and said how many of its tests did what.
    fn over(&mut self, counts: Counts) {
        let mut tests = std::mem::take(&mut self.tests);
        let sections = std::mem::take(&mut self.sections);
        let listed = std::mem::take(&mut self.listed);
        self.part = Part::Running;
        self.ran = None;
        self.pending = false;
        if tests.is_empty()
            && sections.is_empty()
            && listed.is_empty()
            && counts == Counts::default()
        {
            return;
        }
        let of = |mark| tests.iter().filter(|t| t.mark == mark).count();
        let add_up =
            of('F') == counts.failed && of('E') == counts.errors && of('.') == counts.passed;
        // Heard all at once: what came before each is not known.
        let at_once = tests.len() > 1 && tests.iter().all(|t| t.to == tests[0].to);
        if !add_up || at_once || self.unclear {
            self.unclear = true;
            let told = if sections.is_empty() {
                listed
            } else {
                sections
            };
            self.untimed.extend(told.into_iter().map(|s| Test {
                mark: s.mark,
                name: s.name,
                said: s.said,
                place: s.place,
                to: None,
            }));
            return;
        }
        for mark in ['F', 'E'] {
            // In the order they ran, both of them.
            let told = [&sections, &listed]
                .into_iter()
                .map(|all| all.iter().filter(|s| s.mark == mark).collect::<Vec<_>>())
                .find(|all| all.len() == of_mark(&tests, mark));
            let mut told = told.unwrap_or_default().into_iter();
            for (i, test) in tests.iter_mut().enumerate().filter(|(_, t)| t.mark == mark) {
                match told.next() {
                    Some(section) => {
                        test.name = section.name.clone();
                        test.said = section.said.clone();
                        test.place = section.place.clone();
                    }
                    None => test.name = format!("#{}", i + 1),
                }
            }
        }
        self.sure.append(&mut tests);
    }
}

fn of_mark(tests: &[Test], mark: char) -> usize {
    tests.iter().filter(|t| t.mark == mark).count()
}

/// An `assert` pytest shows without the error's name, with it.
fn died_of(said: &str) -> String {
    let said = said.trim();
    if said.starts_with("assert ") {
        format!("AssertionError: {said}")
    } else {
        said.to_string()
    }
}

/// Add a line to what a test said, and keep the end of it.
pub(crate) fn keep(said: &mut String, line: &str) {
    said.push_str(line);
    said.push('\n');
    if said.len() > 2 * SAID {
        let mut from = said.len() - SAID;
        while !said.is_char_boundary(from) {
            from += 1;
        }
        said.drain(..from);
    }
}

/// Whether pytest runs tests side by side (`-n 4`).
fn parallel(line: &str) -> bool {
    line.starts_with("bringing up nodes")
        || line.starts_with("[gw")
        || line.contains(" workers [")
        || line.contains(" worker [")
}

/// The title in a rule of `with`: `==== FAILURES ====`. A bare rule's is
/// empty. (`_ _ _ _` parts a traceback, and is none.)
fn ruled(line: &str, with: char) -> Option<&str> {
    if !line.chars().take(2).eq([with, with]) {
        return None;
    }
    let title = line.trim_matches(with);
    let ruled = if title.is_empty() {
        line.len() >= 60
    } else {
        title.starts_with(' ') && title.ends_with(' ')
    };
    ruled.then(|| title.trim())
}

#[derive(Debug, Default, PartialEq)]
struct Counts {
    passed: usize,
    failed: usize,
    errors: usize,
}

/// pytest's last line: `1 failed, 2 passed in 0.12s`.
fn counts(line: &str) -> Option<Counts> {
    let (said, took) = line.rsplit_once(" in ")?;
    let number = took.split(' ').next()?.strip_suffix('s')?;
    number.parse::<f64>().ok()?;
    let mut counts = Counts::default();
    if said == "no tests ran" {
        return Some(counts);
    }
    for part in said.split(", ") {
        let (n, what) = part.split_once(' ')?;
        let n: usize = n.parse().ok()?;
        match what {
            "passed" => counts.passed = n,
            "failed" => counts.failed = n,
            "error" | "errors" => counts.errors = n,
            _ => {}
        }
    }
    Some(counts)
}

/// unittest's last line: `OK (skipped=1)`, `FAILED (failures=1, errors=2)`.
fn verdict(line: &str) -> Option<Vec<(String, usize)>> {
    let rest = line
        .strip_prefix("OK")
        .or_else(|| line.strip_prefix("FAILED"))?
        .trim();
    if rest.is_empty() {
        return Some(Vec::new());
    }
    rest.strip_prefix('(')?
        .strip_suffix(')')?
        .split(", ")
        .map(|part| {
            let (what, n) = part.split_once('=')?;
            Some((what.to_string(), n.parse().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(parts: &[&str]) -> Vec<(char, String, String, Option<u64>)> {
        let mut suite = Suite::default();
        for part in parts {
            suite.read(part.as_bytes());
        }
        suite
            .tests()
            .into_iter()
            .map(|t| (t.mark, t.name, t.said.trim().into(), t.to))
            .collect()
    }

    const FAILURES: &str = "\n==== FAILURES ====\n____ test_a ____\n\n> typo()\n_ _ _ _ _ _ _\nE   ClientError: gone\n\nx.py:3: ClientError\n____ T.test_c ____\nE   assert 1 == 2\n";

    #[test]
    fn tells_pytests_tests_apart() {
        let right = |tests: Vec<(char, String, String, Option<u64>)>| {
            assert_eq!(tests.len(), 3, "{tests:?}");
            assert_eq!(tests[0].0, 'F');
            assert_eq!(
                (&*tests[0].1, &*tests[0].2),
                ("test_a", "ClientError: gone")
            );
            assert_eq!(tests[1].0, '.');
            assert_eq!(
                (&*tests[2].1, &*tests[2].2),
                ("T.test_c", "AssertionError: assert 1 == 2")
            );
            assert!(tests[0].3 < tests[1].3 && tests[1].3 < tests[2].3);
        };
        let end = "\n==== short test summary info ====\nFAILED x.py::test_a - Cl...\nFAILED x.py::T::test_c\n==== 2 failed, 1 passed in 0.10s ====\n";
        right(read(&[
            "F",
            ".",
            "\x1b[31mF\x1b[0m",
            "  [100%]",
            FAILURES,
            end,
        ]));
        right(read(&[
            "test_x.py ",
            "F",
            ".",
            "F  [100%]\n",
            FAILURES,
            end,
        ]));
        right(read(&[
            "x.py::test_a ",
            "FAILED  [ 33%]",
            "\nx.py::test_b ",
            "PASSED [ 66%]",
            "\nx.py::T::test_c FAILED [100%]\n",
            FAILURES,
            end,
        ]));
    }

    #[test]
    fn tells_unittests_tests_apart() {
        let end = "\n======================================================================\nERROR: test_b (x.T.test_b)\n----------------------------------------------------------------------\nTraceback (most recent call last):\nKeyError: 'x'\n\n======================================================================\nFAIL: test_a (x.T.test_a)\n----------------------------------------------------------------------\nAssertionError: 1 != 2\n\n----------------------------------------------------------------------\nRan 3 tests in 0.1s\n\nFAILED (failures=1, errors=1)\n";
        for parts in [
            vec!["F", "E", "hello\n", ".", "\n", end],
            vec![
                "test_a (x.T.test_a) ... ",
                "FAIL\n",
                "test_b (x.T.test_b) ... hello\n",
                "ERROR\ntest_c (x.T.test_c) ... ",
                "ok\n",
                end,
            ],
        ] {
            let tests = read(&parts);
            let marks: String = tests.iter().map(|t| t.0).collect();
            assert_eq!(marks, "FE.", "{tests:?}");
            assert_eq!(&tests[0].1, "test_a");
            assert!(tests[0].2.ends_with("1 != 2"), "{tests:?}");
            assert_eq!(&tests[1].1, "test_b");
            assert!(tests[1].2.contains("KeyError: 'x'"));
        }
    }

    #[test]
    fn says_nothing_of_tests_it_cannot_tell_apart() {
        let end = "\n1 failed, 1 passed in 0.10s\n";
        assert_eq!(read(&["F", ".", end]).len(), 2);
        // One mark too many, side by side, all at once, cut short, no tests.
        assert!(read(&["F", ".", ".", end]).is_empty());
        assert!(read(&["bringing up nodes...\n", "F", ".", end]).is_empty());
        assert!(read(&["F.", end]).is_empty());
        assert!(read(&["F", "."]).is_empty());
        assert!(read(&["saved 3 orders in 2s\n"]).is_empty());
        // Two suites: both have to add up.
        assert_eq!(read(&["F", ".", end, "F", ".", end]).len(), 4);
        let failed = read(&["F", ".", end, "F", "F", end]);
        assert_eq!((failed.len(), failed[0].3), (1, None));
        // Without sections, the list at the end names them.
        let listed = "\n==== short test summary info ====\nFAILED x.py::test_a - KeyError: 'x'\n";
        let tests = read(&["F", ".", listed, "1 failed, 1 passed in 0.10s\n"]);
        assert_eq!((&*tests[0].1, &*tests[0].2), ("test_a", "KeyError: 'x'"));
    }
}
