//! The rounds of a runner that stays and runs the tests again as files
//! change (`vitest`, `jest --watch`): each is a run of its own, so what is
//! said of the last one is of the code as it is now. Only what these two
//! print themselves tells where one starts and ends; of any other command,
//! nothing is said.

use crate::session::plain;

/// Where one round ends or the next starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    /// The tests are over; whether all went well.
    Over(bool),
    /// They run again.
    Again,
}

/// Reads a command's output as it comes.
#[derive(Debug, Default)]
pub struct Rounds {
    line: Vec<u8>,
    /// Jest's line for the start was met in this line.
    started: bool,
    /// How the tests Jest counted since the round began went.
    counted: Option<bool>,
    /// Jest's round is over, and it waits.
    waits: bool,
}

/// As much of a line as is looked at.
const LINE: usize = 4 * 1024;
/// Jest goes on in the line either is in, whatever comes next: it may not
/// end before the next round does.
const DETERMINING: &str = "Determining test suites to run...";
const USAGE: &str = "Watch Usage";

impl Rounds {
    /// The turns in `text`, each with how much of it comes before.
    pub fn read(&mut self, text: &[u8]) -> Vec<(usize, Turn)> {
        let mut turns = Vec::new();
        let mut at = 0;
        for part in text.split_inclusive(|b| *b == b'\n') {
            let room = LINE.saturating_sub(self.line.len());
            self.line.extend_from_slice(&part[..part.len().min(room)]);
            let says = |what: &str| {
                let mut at = self.line.windows(what.len());
                at.any(|w| w == what.as_bytes())
            };
            let (usage, started) = (says(USAGE), says(DETERMINING));
            if usage && let Some(well) = self.counted.take() {
                self.waits = true;
                turns.push((at, Turn::Over(well)));
            }
            if started && !self.started {
                self.started = true;
                self.counted = None;
                if std::mem::take(&mut self.waits) {
                    turns.push((at, Turn::Again));
                }
            }
            at += part.len();
            if part.ends_with(b"\n") {
                if let Some(turn) = self.whole() {
                    turns.push((at, turn));
                }
                self.line.clear();
                self.started = false;
            }
        }
        turns
    }

    fn whole(&mut self) -> Option<Turn> {
        let line = plain(&self.line);
        let line = line.rsplit(DETERMINING).next().unwrap_or(&line).trim();
        // Vitest: `RERUN shop.test.ts x1`, `PASS Waiting for file changes...`,
        // `FAIL Tests failed. Watching for file changes...`.
        if line.starts_with("RERUN ") {
            return Some(Turn::Again);
        }
        if line.ends_with(" for file changes...") {
            return match line.split(' ').next()? {
                "PASS" => Some(Turn::Over(true)),
                "FAIL" => Some(Turn::Over(false)),
                _ => None,
            };
        }
        // Jest: `Test Suites: 1 failed, 1 total`.
        if line.starts_with("Test Suites: ") || line.starts_with("Tests: ") {
            let well = !line.contains(" failed");
            self.counted = Some(self.counted.unwrap_or(true) && well);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The turns of what was printed, however it comes in pieces.
    fn turns(said: &str) -> Vec<Turn> {
        let whole: Vec<Turn> = Rounds::default()
            .read(said.as_bytes())
            .into_iter()
            .map(|(_, turn)| turn)
            .collect();
        for size in [1, 7, 64] {
            let mut rounds = Rounds::default();
            let pieces: Vec<Turn> = said
                .as_bytes()
                .chunks(size)
                .flat_map(|piece| rounds.read(piece))
                .map(|(_, turn)| turn)
                .collect();
            assert_eq!(pieces, whole, "in pieces of {size}");
        }
        whole
    }

    #[test]
    fn tells_vitests_rounds_apart() {
        let said = "\n RUN  v5.1.2 /shop\n\n ❯ shop.test.ts (2 tests | 1 failed)\n Test Files  1 failed (1)\n      Tests  1 failed | 1 passed (2)\n\n\x1b[41m FAIL \x1b[49m Tests failed. Watching for file changes...\n       press h to show help, press q to quit\n\x1b[2J\x1b[H\n \x1b[44m RERUN \x1b[49m shop.test.ts x1\n\n ✓ shop.test.ts (2 tests)\n\n\x1b[42m PASS \x1b[49m Waiting for file changes...\n";
        assert_eq!(
            turns(said),
            [Turn::Over(false), Turn::Again, Turn::Over(true)]
        );
    }

    #[test]
    fn tells_jests_rounds_apart() {
        let round = |failed: &str| {
            format!(
                "\x1b[2J\x1b[H\x1b[1mDetermining test suites to run...\x1b[22m\x1b[999D\x1b[K\x1b[7m DONE \x1b[27m shop.test.js\n\n\x1b[1mTest Suites: \x1b[22m{failed}1 total\nTests:       {failed}4 total\nRan all test suites.\n\nWatch Usage\n › Press f to run only failed tests.\n"
            )
        };
        // From the second on, what comes next is in the same line.
        let short = |round: String| {
            let (all, _) = round.split_once("Watch Usage\n").expect("the usage");
            format!("{all}Watch Usage: Press w to show more.")
                .replace(" DONE \x1b[27m shop.test.js\n\n", "")
        };
        let (red, green) = (round("1 failed, "), round(""));
        assert_eq!(
            turns(&format!(
                "{red}{}{}",
                short(red.clone()),
                short(green.clone())
            )),
            [
                Turn::Over(false),
                Turn::Again,
                Turn::Over(false),
                Turn::Again,
                Turn::Over(true)
            ]
        );
        let said = format!("{red}Watch Usage\n{green}");
        assert_eq!(
            turns(&said),
            [Turn::Over(false), Turn::Again, Turn::Over(true)]
        );
    }

    #[test]
    fn a_command_that_runs_once_has_no_rounds() {
        let once = "Determining test suites to run...\nTest Suites: 1 failed, 1 total\nTests: 1 failed, 1 total\nRan all test suites.\n";
        assert_eq!(turns(&format!("{once}{once}")), []);
        assert_eq!(
            turns("RUN  v5.1.2 /shop\nTests  2 passed (2)\nwaiting for file changes...\n"),
            []
        );
    }

    #[test]
    fn says_where_in_the_text_each_turn_is() {
        let before = "FAIL Tests failed. Watching for file changes...\n";
        let found = Rounds::default().read(format!("{before}RERUN a.ts x1\nmore").as_bytes());
        assert_eq!(
            found,
            [
                (before.len(), Turn::Over(false)),
                (before.len() + 14, Turn::Again)
            ]
        );
    }
}
