//! Which port each open window listens on. A window whose port is taken
//! takes a free one, so each writes down where it is, and the command line
//! asks the one for its project instead of whoever has the default port.

use std::path::{Path, PathBuf};

/// An open window: its port, and the project it was started in.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub port: u16,
    pub project: Option<PathBuf>,
}

/// Where the windows write themselves down, under Lenslet's own folder.
fn dir(base: &Path) -> PathBuf {
    base.join("windows")
}

/// Whether something listens on `port` here.
fn listening(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(300),
    )
    .is_ok()
}

/// Write `window` down under `base`, and forget the ones that closed: a
/// window does not say when it does.
pub fn announce(base: &Path, window: &Window) -> std::io::Result<()> {
    for gone in announced(base).iter().filter(|w| !listening(w.port)) {
        remove(base, gone.port);
    }
    let project = window
        .project
        .as_ref()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    crate::account::private_dir(&dir(base))?;
    crate::account::write_private(&dir(base).join(window.port.to_string()), project.as_bytes())
}

/// Write the owner-only Bearer token for `port` under `base`.
pub fn write_token(base: &Path, port: u16, token: &str) -> std::io::Result<()> {
    crate::account::private_dir(&dir(base))?;
    crate::account::write_private(&dir(base).join(format!("{port}.token")), token.as_bytes())
}

/// Read the Bearer token for `port` under `base`, if present.
pub fn read_token(base: &Path, port: u16) -> Option<String> {
    let raw = std::fs::read_to_string(dir(base).join(format!("{port}.token"))).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Remove the port announcement and token file for `port` under `base`.
pub fn remove(base: &Path, port: u16) {
    let _ = std::fs::remove_file(dir(base).join(port.to_string()));
    let _ = std::fs::remove_file(dir(base).join(format!("{port}.token")));
}

/// The windows written down under `base`, closed ones among them.
pub fn announced(base: &Path) -> Vec<Window> {
    let mut windows: Vec<Window> = std::fs::read_dir(dir(base))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let port = entry.file_name().to_str()?.parse().ok()?;
            let project = std::fs::read_to_string(entry.path()).ok()?;
            Some(Window {
                port,
                project: (!project.is_empty()).then(|| project.into()),
            })
        })
        .collect();
    windows.sort_by_key(|w| w.port);
    windows
}

/// The ports to ask from the folder `at`, best first: the window of the
/// project `at` is in (the innermost), then the default port, then the rest.
pub fn ports(windows: &[Window], at: &Path) -> Vec<u16> {
    let depth = |w: &Window| {
        w.project
            .as_ref()
            .filter(|p| at.starts_with(p))
            .map_or(0, |p| p.components().count())
    };
    let mut near: Vec<&Window> = windows.iter().collect();
    near.sort_by_key(|w| std::cmp::Reverse(depth(w)));
    let (here, others): (Vec<&Window>, Vec<&Window>) = near.into_iter().partition(|w| depth(w) > 0);
    let mut ports: Vec<u16> = here.iter().map(|w| w.port).collect();
    for port in std::iter::once(crate::engine::DEFAULT_PORT).chain(others.iter().map(|w| w.port)) {
        if !ports.contains(&port) {
            ports.push(port);
        }
    }
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_projects_own_window_is_asked_first() {
        let window = |port, project: Option<&str>| Window {
            port,
            project: project.map(PathBuf::from),
        };
        let windows = [
            window(4510, Some("/work/shop")),
            window(40001, Some("/work/blog")),
            window(40002, None),
        ];
        // 4510 is another project's: this one's took a free port.
        assert_eq!(
            ports(&windows, Path::new("/work/blog/src")),
            [40001, 4510, 40002]
        );
        assert_eq!(ports(&windows, Path::new("/work/shop"))[0], 4510);
        assert_eq!(ports(&windows, Path::new("/tmp"))[0], 4510);
        assert_eq!(ports(&[], Path::new("/tmp")), [4510]);
    }

    #[test]
    fn a_window_writes_itself_down_and_forgets_closed_ones() {
        let base = std::env::temp_dir().join(format!("lenslet-windows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let open = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let window = |port| Window {
            port,
            project: None,
        };
        announce(&base, &window(closed)).unwrap();
        let open_port = open.local_addr().unwrap().port();
        announce(&base, &window(open_port)).unwrap();
        assert_eq!(announced(&base), [window(open_port)]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
