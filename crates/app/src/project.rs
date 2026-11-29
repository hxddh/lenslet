//! The commands that run a project's tests, from the files that say how:
//! what the welcome page offers to run first.

use std::path::Path;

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

#[cfg(test)]
mod tests {
    use super::*;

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
