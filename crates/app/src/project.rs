//! The commands that run a project's tests, from the files that say how:
//! what the welcome page offers to run first.

use std::path::{Path, PathBuf};

/// The test commands the project in `dir` declares, most likely first, at
/// most three.
pub fn test_commands(dir: &Path) -> Vec<String> {
    let has = |name: &str| dir.join(name).exists();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let mut commands = Vec::new();
    // Python, with pytest.
    if has("pytest.ini")
        || has("conftest.py")
        || read("pyproject.toml").contains("pytest")
        || read("setup.cfg").contains("[tool:pytest]")
        || read("tox.ini").contains("pytest")
    {
        commands.push("pytest".to_string());
    }
    // JavaScript: a test script that is not npm's placeholder.
    if let Ok(package) = serde_json::from_str::<serde_json::Value>(&read("package.json"))
        && let Some(test) = package["scripts"]["test"].as_str()
        && !test.contains("no test specified")
    {
        let runner = if has("pnpm-lock.yaml") {
            "pnpm"
        } else if has("yarn.lock") {
            "yarn"
        } else if has("bun.lockb") || has("bun.lock") {
            "bun"
        } else {
            "npm"
        };
        commands.push(format!("{runner} test"));
    }
    if read("Makefile")
        .lines()
        .any(|l| l.starts_with("test:") || l.starts_with("test :"))
    {
        commands.push("make test".to_string());
    }
    if has("go.mod") {
        commands.push("go test ./...".to_string());
    }
    if has("Cargo.toml") {
        commands.push("cargo test".to_string());
    }
    if has("pom.xml") {
        commands.push("mvn test".to_string());
    }
    if has("build.gradle") || has("build.gradle.kts") {
        commands.push(
            if has("gradlew") {
                "./gradlew test"
            } else {
                "gradle test"
            }
            .to_string(),
        );
    }
    commands.truncate(3);
    commands
}

/// The folder `command` works in, started in `dir`: where it goes first
/// (`cd api; pytest`, `(cd "my api" && npm test)`), if it says so plainly.
pub fn folder(dir: PathBuf, command: &str) -> PathBuf {
    let mut at = dir;
    let mut rest = command.trim_start().trim_start_matches('(').trim_start();
    while let Some(said) = rest.strip_prefix("cd ") {
        let said = said.trim_start();
        let (to, after) = match said.chars().next() {
            Some(quote @ ('"' | '\'')) => match said[1..].split_once(quote) {
                Some(parts) => parts,
                None => break,
            },
            _ => said.split_at(
                said.find(|c: char| c.is_whitespace() || ";&|)".contains(c))
                    .unwrap_or(said.len()),
            ),
        };
        let after = after.trim_start();
        let Some(next) = after
            .strip_prefix("&&")
            .or_else(|| after.strip_prefix([';', '\n']))
        else {
            break;
        };
        // (What the shell would work out is not known here.)
        if to.is_empty() || to.starts_with(['-', '~']) || to.contains(['$', '`', '*', '\\']) {
            break;
        }
        let to = at.join(to);
        if !to.is_dir() {
            break;
        }
        at = to;
        rest = next.trim_start();
    }
    at
}

/// The file of the project in `dir` that a function was made from, which
/// calls it `name` (`src/app.py`): the only one of that name whose line
/// `line` is `code`, where that is known. Not looked for past a few thousand
/// files.
pub fn source(dir: &Path, name: &str, line: u32, code: Option<&str>) -> Option<PathBuf> {
    const FILES: usize = 5000;
    const DEEP: usize = 8;
    const OTHERS: &[&str] = &[
        "node_modules",
        "target",
        "venv",
        "env",
        "site-packages",
        "__pycache__",
    ];
    let holds = |path: &Path| match code {
        None => true,
        Some(code) => {
            std::fs::metadata(path).is_ok_and(|m| m.len() < 4 << 20)
                && std::fs::read_to_string(path).is_ok_and(|text| {
                    text.lines()
                        .nth(line.saturating_sub(1) as usize)
                        .is_some_and(|l| l.trim() == code.trim())
                })
        }
    };
    let mut left = vec![(dir.to_path_buf(), 0)];
    let (mut seen, mut found) = (0, None);
    while let Some((folder, depth)) = left.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > FILES {
                return None;
            }
            let (path, called) = (entry.path(), entry.file_name());
            let called = called.to_string_lossy();
            // (A link is not followed: it may lead back.)
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < DEEP && !called.starts_with('.') && !OTHERS.contains(&&*called) {
                    left.push((path, depth + 1));
                }
            } else if kind.is_file() && path.ends_with(name) && holds(&path) {
                if found.is_some() {
                    return None;
                }
                found = Some(path);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_command_into_its_folder() {
        let dir = std::env::temp_dir().join(format!("lenslet-folder-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("api/my tests")).unwrap();
        for (command, to) in [
            ("pytest", ""),
            ("cd api; pytest", "api"),
            ("cd api && pytest", "api"),
            ("(cd api && cd 'my tests'; pytest)", "api/my tests"),
            ("cd \"api/my tests\" ;pytest", "api/my tests"),
            // Not followed: it is not there, or only the shell knows.
            ("cd nowhere; pytest", ""),
            ("cd $API; pytest", ""),
            ("cd api", ""),
            ("cd api || pytest", ""),
            ("cdk deploy; ls", ""),
        ] {
            assert_eq!(folder(dir.clone(), command), dir.join(to), "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_the_file_a_function_was_made_from() {
        let dir = std::env::temp_dir().join(format!("lenslet-source-{}", std::process::id()));
        for (file, text) in [
            ("orders/app.py", "import json\n    return order['price']\n"),
            ("users/app.py", "import json\n    return user['name']\n"),
            ("node_modules/x/only.js", "x\n"),
        ] {
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let of = |name, line, code| source(&dir, name, line, code);
        assert_eq!(
            of("app.py", 2, Some("return order['price']")),
            Some(dir.join("orders/app.py"))
        );
        // Which of the two is not known, or the code is another by now.
        assert_eq!(of("app.py", 2, None), None);
        assert_eq!(of("app.py", 1, Some("return order['price']")), None);
        assert_eq!(of("users/app.py", 2, None), Some(dir.join("users/app.py")));
        assert_eq!(of("only.js", 1, None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_how_a_project_runs_its_tests() {
        let dir = std::env::temp_dir().join(format!("lenslet-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(test_commands(&dir).is_empty());
        std::fs::write(dir.join("pyproject.toml"), "[tool.pytest.ini_options]\n").unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("Makefile"), "build:\n\tcc\ntest:\n\tpytest\n").unwrap();
        assert_eq!(test_commands(&dir), vec!["pytest", "make test"]);
        std::fs::write(dir.join("package.json"), r#"{"scripts":{"test":"vitest"}}"#).unwrap();
        std::fs::write(dir.join("yarn.lock"), "").unwrap();
        assert_eq!(
            test_commands(&dir),
            vec!["pytest", "yarn test", "make test"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
