//! The built-in terminal's program: the user's own shell in a pseudo-terminal,
//! started in a folder with the variables that point SDKs and the AWS CLI at
//! Lenslet. What it prints collects in a buffer the window drains; what the
//! user types goes to it as is.
//!
//! Bash, zsh and fish also mark where each command starts and ends, as VS Code's
//! shell integration does: the user's own startup files run first, then a
//! hook prints an invisible mark (an OSC sequence Lenslet removes from the
//! output) with the command line before it runs and its exit status after.
//! The marks are what turn a session's calls into runs: the calls a command
//! made between its start and its end.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

/// What the shell said about its commands.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    /// The folder the next command runs in.
    In(PathBuf),
    /// A command line starts.
    Start(String),
    /// It printed this.
    Printed(Vec<u8>),
    /// The command ended with this status.
    End(i32),
}

/// Hears the marks, and what is printed between them, on the shell's reading thread.
pub type OnMark = Arc<dyn Fn(Mark) + Send + Sync>;

/// The variables a shell must not keep: the user's own credentials and
/// profiles must not reach a request that leaves for real AWS (the AWS CLI v1
/// sends SQS commands to AWS whatever the endpoint says).
pub(crate) const DROPPED: &[&str] = &[
    "AWS_SESSION_TOKEN",
    "AWS_SECURITY_TOKEN",
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "AWS_ROLE_ARN",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
];

/// The variables of the terminal Lenslet was started from.
const FOREIGN: &[&str] = &[
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "WT_SESSION",
    "WT_PROFILE_ID",
    "KITTY_WINDOW_ID",
    "ALACRITTY_WINDOW_ID",
];

pub struct Shell {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    output: Arc<Mutex<Vec<u8>>>,
    /// The shell has shown a prompt (marked one, or turned bracketed paste
    /// on): a line typed now reaches its line editor, not its startup.
    ready: Arc<AtomicBool>,
    /// The line editor takes a paste as one (`ESC [ ? 2004 h`).
    bracketed: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    /// The shell is being replaced: its reader no longer reports marks.
    gone: Arc<AtomicBool>,
    on_mark: OnMark,
    /// The startup files Lenslet wrote for it, removed with it.
    dir: Option<PathBuf>,
    pub folder: PathBuf,
    /// The shell marks its commands.
    pub integrated: bool,
}

impl Shell {
    /// The user's shell in `folder`, with `env` set, `cols` by `rows`;
    /// `on_mark` hears where its commands start and end.
    pub fn start(
        folder: PathBuf,
        env: &[(&str, String)],
        cols: u16,
        rows: u16,
        on_mark: OnMark,
    ) -> Result<Shell, String> {
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())?;
        let program = program();
        let (mut command, prefix, dir) = match integrate(&program, env) {
            Some(Integration {
                command,
                prefix,
                dir,
            }) => (command, Some(prefix), Some(dir)),
            None => {
                let mut command = CommandBuilder::new(&program);
                if cfg!(unix) {
                    // A login shell reads the user's profile: their PATH, their tools.
                    command.arg("-l");
                }
                (command, None, None)
            }
        };
        let integrated = prefix.is_some();
        command.cwd(&folder);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("LENSLET", "1");
        for name in DROPPED {
            command.env_remove(name);
        }
        // Not the terminal Lenslet was started from: its session files
        // (macOS's /etc/zshrc_Apple_Terminal) are not this shell's.
        for (name, _) in std::env::vars_os() {
            if let Some(name) = name.to_str()
                && (FOREIGN.contains(&name)
                    || ["ITERM_", "VSCODE_", "KITTY_", "WEZTERM_"]
                        .iter()
                        .any(|p| name.starts_with(p)))
            {
                command.env_remove(name);
            }
        }
        command.env("TERM_PROGRAM", "Lenslet");
        for (name, _) in std::env::vars_os() {
            if let Some(name) = name.to_str()
                && name.starts_with("AWS_ENDPOINT_URL_")
            {
                command.env_remove(name);
            }
        }
        for (name, value) in env {
            command.env(name, value);
        }
        let child = match pair.slave.spawn_command(command) {
            Ok(child) => child,
            Err(e) => {
                // Its startup files go with it.
                if let Some(dir) = &dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
                return Err(e.to_string());
            }
        };
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let output = Arc::new(Mutex::new(Vec::new()));
        if !integrated && cfg!(unix) {
            // Said once, where the user looks: why no runs appear.
            let name = Path::new(&program)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("this shell");
            output
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(
                    format!(
                        "Lenslet: {name} does not mark its commands, so they do not become runs; \
                     their calls are under All Activity. Bash, zsh and fish do.\r\n"
                    )
                    .as_bytes(),
                );
        }
        let exited = Arc::new(AtomicBool::new(false));
        let gone = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));
        let bracketed = Arc::new(AtomicBool::new(false));
        {
            let (output, exited, gone, on_mark, ready, bracketed) = (
                output.clone(),
                exited.clone(),
                gone.clone(),
                on_mark.clone(),
                ready.clone(),
                bracketed.clone(),
            );
            // Only an integrated shell's marks: in another shell, text that
            // looks like one is the program's.
            let mut marks = prefix.map(Marks::new);
            let mut paste_tail = Vec::<u8>::new();
            const MAX_OUTPUT: usize = 2 * 1024 * 1024;
            std::thread::Builder::new()
                .name("lenslet-shell".into())
                .spawn(move || {
                    let mut buf = [0u8; 16 * 1024];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let (text, found) = match marks.as_mut() {
                                    Some(marks) => marks.split_at(&buf[..n]),
                                    None => (buf[..n].to_vec(), Vec::new()),
                                };
                                paste_tail.extend_from_slice(&text);
                                if let Some(on) = paste_mode(&paste_tail) {
                                    bracketed.store(on, Ordering::SeqCst);
                                    ready.store(true, Ordering::SeqCst);
                                }
                                // Keep the last 7 bytes so an 8-byte `\x1b[?2004h`
                                // split across reads is still seen on the next read.
                                let keep = paste_tail.len().saturating_sub(7);
                                paste_tail.drain(..keep);
                                if !found.is_empty() {
                                    ready.store(true, Ordering::SeqCst);
                                }
                                if !gone.load(Ordering::SeqCst) {
                                    let mut said = 0;
                                    let whole = marks.is_some().then_some(text.len());
                                    let print = |from: usize, to: usize| {
                                        if to > from {
                                            on_mark(Mark::Printed(text[from..to].to_vec()));
                                        }
                                    };
                                    for (at, mark) in found {
                                        print(said, at);
                                        said = at;
                                        on_mark(mark);
                                    }
                                    print(said, whole.unwrap_or(said));
                                }
                                let mut out = output.lock().unwrap_or_else(|e| e.into_inner());
                                out.extend_from_slice(&text);
                                if out.len() > MAX_OUTPUT {
                                    let drop_n = out.len() - MAX_OUTPUT / 2;
                                    out.drain(..drop_n);
                                }
                            }
                        }
                    }
                    exited.store(true, Ordering::SeqCst);
                    // The shell ended (`exit`, a crash) in the middle of a
                    // command, or between them: no command runs now.
                    if !gone.load(Ordering::SeqCst) {
                        on_mark(Mark::End(-1));
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(Shell {
            master: Mutex::new(pair.master),
            writer: Arc::new(Mutex::new(writer)),
            output,
            ready,
            bracketed,
            exited,
            child: Mutex::new(child),
            gone,
            on_mark,
            dir,
            folder,
            integrated,
        })
    }

    /// What the shell printed since the last call.
    pub fn drain(&self) -> Vec<u8> {
        std::mem::take(&mut *self.output.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Send what the user typed.
    pub fn write(&self, data: &[u8]) {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writer.write_all(data);
        let _ = writer.flush();
    }

    /// Run a command line, as if typed, once the shell shows its prompt
    /// (one just started is still reading its startup files). A line editor
    /// that takes pastes gets it as one: a space first, and every line of
    /// several, arrive as they are, and only the last return runs it.
    pub fn run(&self, line: &str) {
        let (writer, ready, bracketed, gone, exited) = (
            self.writer.clone(),
            self.ready.clone(),
            self.bracketed.clone(),
            self.gone.clone(),
            self.exited.clone(),
        );
        let line = line.to_string();
        let _ = std::thread::Builder::new()
            .name("lenslet-run".into())
            .spawn(move || {
                // Waited for, at most a few seconds: a shell that never says
                // still gets the line.
                for _ in 0..250 {
                    if gone.load(Ordering::SeqCst) || exited.load(Ordering::SeqCst) {
                        return;
                    }
                    if ready.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                if gone.load(Ordering::SeqCst) || exited.load(Ordering::SeqCst) {
                    return;
                }
                let typed = typed(&line, bracketed.load(Ordering::SeqCst));
                let mut writer = writer.lock().unwrap_or_else(|e| e.into_inner());
                let _ = writer.write_all(typed.as_bytes());
                let _ = writer.flush();
            });
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let _ = self
            .master
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
    }

    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        // What the old shell says from now on is not about the new one.
        if !self.gone.swap(true, Ordering::SeqCst) && self.integrated {
            (self.on_mark)(Mark::End(-1));
        }
        {
            let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            let _ = child.kill();
            // Reap the killed shell so restarts do not leave Unix zombies.
            let _ = child.wait();
        }
        if let Some(dir) = &self.dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// The user's shell: `$SHELL`, else the platform's.
fn program() -> String {
    if cfg!(windows) {
        return "powershell.exe".into();
    }
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".into()
            } else {
                "/bin/bash".into()
            }
        })
}

/// The folder the shell starts in: the one Lenslet was started in when that
/// is a project (not `/`), else the home folder.
pub fn default_folder() -> PathBuf {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    match std::env::current_dir() {
        Ok(dir) if dir.parent().is_some() && Some(&dir) != home.as_ref() => dir,
        _ => home.unwrap_or_else(|| PathBuf::from(".")),
    }
}

// -- Shell integration -------------------------------------------------------------

/// The marks' prefix: an OSC sequence no terminal acts on. Each shell's marks
/// also carry a key of its own, so a program that prints the prefix (`cat`
/// of a file) cannot fake a run.
const MARK: &[u8] = b"\x1b]6973;L;";

/// The longest a mark can be; past it, it was not one.
const MAX_MARK: usize = 64 * 1024;

/// The command line, hex-encoded so it survives any character.
const HEX: &str = "od -An -tx1 | tr -d ' \\n'";

struct Integration {
    command: CommandBuilder,
    /// What this shell's marks start with.
    prefix: Vec<u8>,
    dir: PathBuf,
}

/// A random number, from the standard library's hasher keys.
fn random() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
}

/// A new folder only this user can read, which did not exist before.
fn private_dir() -> Option<PathBuf> {
    for _ in 0..16 {
        let dir = std::env::temp_dir().join(format!("lenslet-shell-{:016x}", random()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Some(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Write a new file (never through a link left in its place).
fn write_new(path: &Path, text: &str) -> Option<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .ok()?;
    file.write_all(text.as_bytes()).ok()
}

/// The shell's start with its marks, for bash, zsh and fish; `None` for
/// others.
fn integrate(program: &str, env: &[(&str, String)]) -> Option<Integration> {
    if cfg!(windows) {
        return None;
    }
    let name = Path::new(program).file_name()?.to_str()?;
    if !matches!(name, "bash" | "zsh" | "fish") {
        return None;
    }
    let dir = private_dir()?;
    let made = integrate_in(&dir, name, program, env);
    if made.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    made
}

fn integrate_in(
    dir: &Path,
    name: &str,
    program: &str,
    env: &[(&str, String)],
) -> Option<Integration> {
    let key = format!("{:08x}", random() as u32);
    let prefix = [MARK, key.as_bytes(), b";"].concat();
    let mark = format!(r"\033]6973;L;{key};");
    // After the user's files: Lenslet's variables win over anything they set.
    let mut ours = String::new();
    for name in DROPPED {
        ours.push_str(&format!("unset {name}\n"));
    }
    for (name, value) in env {
        ours.push_str(&format!(
            "export {name}='{}'\n",
            value.replace('\'', r"'\''")
        ));
    }
    match name {
        "bash" => {
            let rc = dir.join("bashrc");
            let script = format!(
                r#"# Lenslet: the user's login files, then marks around each command.
# Every variable is read with a default: a profile with `set -u` keeps the
# marks. Prompt commands are joined by lines, not `;` (one of the user's may
# end in `;`), and `&& :` keeps the status for the user's own without
# tripping `set -e` or an ERR trap.
[ -f /etc/profile ] && {{ . /etc/profile || :; }}
if [ -f ~/.bash_profile ]; then . ~/.bash_profile || :
elif [ -f ~/.bash_login ]; then . ~/.bash_login || :
elif [ -f ~/.profile ]; then . ~/.profile || :
elif [ -f ~/.bashrc ]; then . ~/.bashrc || :
fi
{ours}
for __lenslet_v in "${{!AWS_ENDPOINT_URL_@}}"; do unset "$__lenslet_v"; done; unset __lenslet_v
__lenslet_nl=$'\n'
# HISTCONTROL's ignorespace, ignoredups and erasedups, and HISTIGNORE, keep a
# line out of history (or reuse its index), where the start mark reads it.
# Lenslet takes them over: every line goes into history, and the ones they
# would keep out are taken out again as the prompt comes back.
__lenslet_hc=; __lenslet_hi=
__lenslet_take() {{
  local w c=; local -a words=()
  if [ -n "${{HISTIGNORE-}}" ]; then __lenslet_hi=$HISTIGNORE; HISTIGNORE=; fi
  # HISTCONTROL as Lenslet left it: the rules taken still hold. Set to
  # anything else (cleared, too), the rules are what it says now.
  [ "${{HISTCONTROL-}}" != "${{__lenslet_left-}}" ] || return 0
  __lenslet_hc=
  IFS=: read -r -a words <<< "${{HISTCONTROL-}}"
  for w in "${{words[@]+${{words[@]}}}}"; do
    case $w in ignorespace|ignoredups|ignoreboth|erasedups|lenslet) ;; *) [ -n "$w" ] && c="$c:$w" ;; esac
    case $w in ignorespace|ignoredups|ignoreboth|erasedups) __lenslet_hc="$__lenslet_hc:$w" ;; esac
  done
  # Rules taken leave a word bash passes over, so clearing it is told apart.
  [ -z "$__lenslet_hc" ] || c="$c:lenslet"
  HISTCONTROL=${{c#:}}; __lenslet_left=$HISTCONTROL
  return 0
}}
__lenslet_last() {{ local h; h=$(HISTTIMEFORMAT= builtin history 1); h=${{h#"${{h%%[![:space:]]*}}"}}; printf '%s' "${{h%%[!0-9]*}}"; }}
__lenslet_forget() {{
  shopt -oq history || return 0
  local n line prev= p out=; local -a pats=()
  n=$(__lenslet_last)
  if [ -z "$n" ] || [ "$n" = "${{__lenslet_seen-}}" ]; then return 0; fi
  line=$(HISTTIMEFORMAT= builtin history 1 | sed '1s/^ *[0-9]*[* ] //')
  prev=$(HISTTIMEFORMAT= builtin history 2 | sed -e "/^ *$n[* ] /,\$d" -e '1s/^ *[0-9]*[* ] //')
  case ":$__lenslet_hc:" in *:ignorespace:*|*:ignoreboth:*) case $line in [[:space:]]*) out=1 ;; esac ;; esac
  case ":$__lenslet_hc:" in *:ignoredups:*|*:ignoreboth:*|*:erasedups:*) if [ "$line" = "$prev" ]; then out=1; fi ;; esac
  if [ -n "$__lenslet_hi" ]; then
    IFS=: read -r -a pats <<< "$__lenslet_hi"
    for p in "${{pats[@]+${{pats[@]}}}}"; do
      if [ "$p" = "&" ]; then [ "$line" = "$prev" ] && out=1; elif [[ $line == $p ]]; then out=1; fi
    done
  fi
  if [ -n "$out" ]; then builtin history -d "$n"; fi
  __lenslet_seen=$(__lenslet_last)
  return 0
}}
__lenslet_take
__lenslet_seen=$(__lenslet_last)
# `exit` writes history before any prompt comes back: the line that ended
# the shell is weighed on the way out (a trap of the user's own is kept).
if [ -z "$(trap -p EXIT)" ]; then trap '__lenslet_take || :; __lenslet_forget' EXIT; fi
__lenslet_end() {{ local s=$?; __lenslet_armed=; __lenslet_take || :; __lenslet_forget || :; printf '{mark}E;%s\007' "$s"; return $s; }}
# The line just entered, as history keeps it (none with history off).
__lenslet_start() {{ shopt -oq history || return 0; HISTTIMEFORMAT= builtin history 1 | sed '1s/^ *[0-9]*[* ] //' | {HEX}; }}
__lenslet_dir() {{ printf '%s' "$PWD" | {HEX}; }}
if [ -z "${{__LENSLET_DEBUG_TRAP-}}" ] && {{ [ "${{BASH_VERSINFO[0]}}" -gt 4 ] || {{ [ "${{BASH_VERSINFO[0]}}" -eq 4 ] && [ "${{BASH_VERSINFO[1]}}" -ge 4 ]; }}; }}; then
  PROMPT_COMMAND="__lenslet_end && :${{PROMPT_COMMAND:+$__lenslet_nl$PROMPT_COMMAND}}"
  PS0='{mark}D;$(__lenslet_dir)\007{mark}S;$(__lenslet_start)\007'"${{PS0-}}"
else
  # Bash before 4.4 (macOS's /bin/bash) has no PS0: mark the start from the
  # DEBUG trap, armed as the prompt shows (after the user's own prompt
  # commands), once per command line.
  __lenslet_armed=
  # The last line in history as the prompt shows: a command typed after it
  # is a line past it.
  __lenslet_arm() {{ __lenslet_armed=1; __lenslet_marked=$(__lenslet_last); }}
  __lenslet_debug() {{
    [ -n "${{__lenslet_armed-}}" ] || return 0
    [ -n "${{COMP_LINE-}}" ] && return 0
    case "$BASH_COMMAND" in __lenslet_*|:) return 0 ;; esac
    # No line entered since the prompt: the shell is leaving (its EXIT trap
    # runs under the last command's name), not running a command.
    local n; n=$(__lenslet_last)
    if [ -n "$n" ] && [ "$n" = "${{__lenslet_marked-}}" ]; then return 0; fi
    __lenslet_armed=
    printf '{mark}D;%s\007{mark}S;%s\007' "$(__lenslet_dir)" "$(__lenslet_start)"
  }}
  PROMPT_COMMAND="__lenslet_end && :${{PROMPT_COMMAND:+$__lenslet_nl$PROMPT_COMMAND}}${{__lenslet_nl}}__lenslet_arm"
  trap '__lenslet_debug' DEBUG
fi
"#
            );
            write_new(&rc, &script)?;
            let mut command = CommandBuilder::new(program);
            command.args(["--rcfile", rc.to_str()?, "-i"]);
            Some(Integration {
                command,
                prefix,
                dir: dir.to_path_buf(),
            })
        }
        "zsh" => {
            // As VS Code does: zsh reads Lenslet's startup files, each of
            // which reads the user's own with ZDOTDIR as the user has it, and
            // the last one puts the user's ZDOTDIR back (their history, their
            // completion cache, and the shells started from this one).
            let zdot = dir.join("zsh");
            std::fs::create_dir(&zdot).ok()?;
            let source = |file: &str| {
                format!(
                    r#"if [ -f "$__lenslet_user/{file}" ]; then
  ZDOTDIR="$__lenslet_user"; . "$__lenslet_user/{file}" || :; __lenslet_user="${{ZDOTDIR:-$HOME}}"; ZDOTDIR="$__lenslet_zdot"
fi
"#
                )
            };
            let zshenv = format!(
                r#"__lenslet_zdot="$ZDOTDIR"
__lenslet_user="${{LENSLET_USER_ZDOTDIR:-$HOME}}"
unset LENSLET_USER_ZDOTDIR
{}"#,
                source(".zshenv")
            );
            write_new(&zdot.join(".zshenv"), &zshenv)?;
            write_new(&zdot.join(".zprofile"), &source(".zprofile"))?;
            let script = format!(
                r#"# Lenslet: the user's .zshrc, then marks around each command.
{}
# A history file the system's zshrc put under Lenslet's ZDOTDIR (macOS's
# does: HISTFILE=${{ZDOTDIR:-$HOME}}/.zsh_history) is the user's.
if [ "${{HISTFILE-}}" = "$__lenslet_zdot/.zsh_history" ]; then HISTFILE="$__lenslet_user/.zsh_history"; fi
if [ "$__lenslet_user" != "$HOME" ]; then ZDOTDIR="$__lenslet_user"; else unset ZDOTDIR; fi
unset __lenslet_zdot __lenslet_user
__lenslet_env() {{
{ours}
unset -m 'AWS_ENDPOINT_URL_*'
}}
__lenslet_env
__lenslet_preexec() {{ builtin printf '{mark}D;%s\007{mark}S;%s\007' "$(builtin printf '%s' "$PWD" | {HEX})" "$(builtin printf '%s' "$1" | {HEX})"; }}
__lenslet_precmd() {{ local s=$?; builtin printf '{mark}E;%s\007' "$s"; return $s; }}
# The user's .zlogin runs after this file: Lenslet's variables again, once.
__lenslet_first() {{ __lenslet_env; add-zsh-hook -d precmd __lenslet_first; unset -f __lenslet_first __lenslet_env; }}
autoload -Uz add-zsh-hook
add-zsh-hook preexec __lenslet_preexec
precmd_functions=(__lenslet_precmd "${{precmd_functions[@]}}")
add-zsh-hook precmd __lenslet_first
"#,
                source(".zshrc")
            );
            write_new(&zdot.join(".zshrc"), &script)?;
            let mut command = CommandBuilder::new(program);
            command.arg("-l");
            command.env("ZDOTDIR", zdot.to_str()?);
            if let Some(user) = std::env::var_os("ZDOTDIR") {
                command.env("LENSLET_USER_ZDOTDIR", user);
            }
            Some(Integration {
                command,
                prefix,
                dir: dir.to_path_buf(),
            })
        }
        "fish" => {
            // Fish reads the user's own config as always, then this file
            // (`--init-command`): its events mark each command.
            let quote = |v: &str| format!("'{}'", v.replace('\\', "\\\\").replace('\'', "\\'"));
            // Only globals are erased (`set -eg`): a bare `set -e` reaches
            // through to a universal variable (`set -Ux`) and erases it for
            // every fish the user ever starts. A universal one is exported
            // whatever global shadows it, unless that global is exported
            // itself: see the masking below.
            let mut ours = String::new();
            for name in DROPPED {
                ours.push_str(&format!("set -eg {name}\n"));
            }
            for (name, value) in env {
                ours.push_str(&format!("set -gx {name} {}\n", quote(value)));
            }
            let mark = format!(r"\e]6973;L;{key};");
            let masked = DROPPED
                .iter()
                .filter(|n| !n.ends_with("PROFILE"))
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
            let script = format!(
                r#"# Lenslet: after the user's config, marks around each command.
{ours}# What is still set is universal, and stays the user's: here it is
# exported empty (a token, a role), or pointed at Lenslet (a service's own
# endpoint). A profile is left as it is: an empty or made-up one stops
# every SDK, and the keys above come before any profile's. The loop's
# variable is the function's own.
function __lenslet_mask
    for v in {masked}
        set -qx $v; and set -gx $v
    end
    for v in (set -n | string match 'AWS_ENDPOINT_URL_*')
        set -eg $v
        set -qx $v; and set -gx $v $AWS_ENDPOINT_URL
    end
end
__lenslet_mask
functions -e __lenslet_mask
# In private mode a line is marked as one typed with a space first: kept
# out of history when it is run again, too (without stacking spaces).
function __lenslet_preexec --on-event fish_preexec
    set -l line $argv[1]
    if test -n "$fish_private_mode"; and not string match -qr '^[[:space:]]' -- $line
        set line " $line"
    end
    printf '{mark}D;%s\a{mark}S;%s\a' (printf '%s' $PWD | {HEX}) (printf '%s' $line | {HEX})
end
function __lenslet_postexec --on-event fish_postexec
    set -l s $status
    printf '{mark}E;%s\a' $s
end
"#
            );
            let init = dir.join("init.fish");
            write_new(&init, &script)?;
            let mut command = CommandBuilder::new(program);
            command.args(["-l", "-i", "--init-command"]);
            command.arg(format!("source {}", quote(init.to_str()?)));
            Some(Integration {
                command,
                prefix,
                dir: dir.to_path_buf(),
            })
        }
        _ => None,
    }
}

/// Takes the marks out of the shell's output, across reads.
pub struct Marks {
    prefix: Vec<u8>,
    pending: Vec<u8>,
}

impl Default for Marks {
    fn default() -> Self {
        Self::new(MARK.to_vec())
    }
}

impl Marks {
    /// Marks that start with `prefix`.
    fn new(prefix: Vec<u8>) -> Self {
        Self {
            prefix,
            pending: Vec::new(),
        }
    }

    /// The output without its marks, and the marks found in it.
    #[cfg(test)]
    pub fn split(&mut self, chunk: &[u8]) -> (Vec<u8>, Vec<Mark>) {
        let (text, marks) = self.split_at(chunk);
        (text, marks.into_iter().map(|(_, mark)| mark).collect())
    }

    /// The output without its marks, and the marks found in it, each with
    /// how much of the output came before it.
    fn split_at(&mut self, chunk: &[u8]) -> (Vec<u8>, Vec<(usize, Mark)>) {
        self.pending.extend_from_slice(chunk);
        let pending = std::mem::take(&mut self.pending);
        let prefix = &self.prefix;
        let mut text = Vec::with_capacity(pending.len());
        let mut marks = Vec::new();
        let mut rest: &[u8] = &pending;
        loop {
            match find(rest, prefix) {
                Some(i) => {
                    text.extend_from_slice(&rest[..i]);
                    let after = &rest[i + prefix.len()..];
                    match after.iter().position(|&b| b == 0x07 || b == 0x1b) {
                        Some(end) if after[end] == 0x07 => {
                            if let Some(mark) = parse(&after[..end]) {
                                marks.push((text.len(), mark));
                            }
                            rest = &after[end + 1..];
                        }
                        // Another escape before the end: it was not a mark.
                        Some(_) => {
                            text.extend_from_slice(&rest[i..i + prefix.len()]);
                            rest = after;
                        }
                        None if after.len() > MAX_MARK => {
                            text.extend_from_slice(&rest[i..i + prefix.len()]);
                            rest = after;
                        }
                        None => {
                            // The mark continues in the next read.
                            self.pending = rest[i..].to_vec();
                            return (text, marks);
                        }
                    }
                }
                None => {
                    // The tail may be the start of a mark.
                    let keep = (1..prefix.len().min(rest.len() + 1))
                        .rev()
                        .find(|&n| rest.ends_with(&prefix[..n]))
                        .unwrap_or(0);
                    text.extend_from_slice(&rest[..rest.len() - keep]);
                    self.pending = rest[rest.len() - keep..].to_vec();
                    return (text, marks);
                }
            }
        }
    }
}

/// What a line run again is typed as: pasted whole where the line editor
/// takes pastes, then one return. Embedded bracketed-paste markers and raw
/// control characters (other than tab/newline) are stripped so a command
/// cannot break out of a paste or send stray terminal controls.
fn typed(line: &str, bracketed: bool) -> String {
    let line = line
        .replace("\r\n", "\n")
        .replace("\x1b[200~", "")
        .replace("\x1b[201~", "");
    let clean: String = line
        .chars()
        .filter(|&c| c == '\t' || c == '\n' || !c.is_control())
        .collect();
    if bracketed {
        format!("\x1b[200~{}\x1b[201~\r", clean.replace('\n', "\r"))
    } else {
        format!("{}\r", clean.replace('\n', "\r"))
    }
}

/// Whether the shell's output last turned bracketed paste on or off.
fn paste_mode(text: &[u8]) -> Option<bool> {
    let on = text.windows(8).rposition(|w| w == b"\x1b[?2004h");
    let off = text.windows(8).rposition(|w| w == b"\x1b[?2004l");
    match (on, off) {
        (None, None) => None,
        (on, off) => Some(on > off),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse(mark: &[u8]) -> Option<Mark> {
    let at = mark.iter().position(|&b| b == b';')?;
    let (kind, value) = (&mark[..at], &mark[at + 1..]);
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let text = || {
        let bytes: Option<Vec<u8>> = value
            .chunks(2)
            .filter(|pair| pair.len() == 2)
            .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
            .collect();
        Some(String::from_utf8_lossy(&bytes?).into_owned())
    };
    match kind {
        b"D" => Some(Mark::In(text()?.into())),
        // A space first is kept: the shell keeps such a line out of history,
        // and so does running it again.
        b"S" => Some(Mark::Start(text()?.trim_end().to_string())),
        b"E" => Some(Mark::End(
            std::str::from_utf8(value).ok()?.trim().parse().unwrap_or(0),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_again_types_a_line_as_it_was() {
        assert_eq!(typed(" aws s3 ls", false), " aws s3 ls\r");
        assert_eq!(
            typed(" for i in 1 2\ndo echo $i; done", true),
            "\x1b[200~ for i in 1 2\rdo echo $i; done\x1b[201~\r"
        );
        assert_eq!(paste_mode(b"x\x1b[?2004hy"), Some(true));
        assert_eq!(paste_mode(b"\x1b[?2004h..\x1b[?2004l"), Some(false));
        assert_eq!(paste_mode(b"plain"), None);
    }

    #[test]
    fn takes_marks_out_of_the_output_across_reads() {
        let mut marks = Marks::default();
        let (a, m) = marks.split(b"$ \x1b]6973;L;S;6c73\x07file\n\x1b]69");
        assert_eq!(a, b"$ file\n");
        assert_eq!(m, vec![Mark::Start("ls".into())]);
        let (b, m) = marks.split(b"73;L;E;1\x07$ ");
        assert_eq!(b, b"$ ");
        assert_eq!(m, vec![Mark::End(1)]);
        let (c, m) = marks.split(b"plain \x1b[0m text");
        assert_eq!(c, b"plain \x1b[0m text");
        assert!(m.is_empty());
    }

    #[test]
    fn knows_what_was_printed_before_each_mark() {
        let (text, found) =
            Marks::default().split_at(b"$ \x1b]6973;L;S;6c73\x07file\n\x1b]6973;L;E;0\x07$ ");
        assert_eq!(text, b"$ file\n$ ");
        assert_eq!(
            found,
            vec![(2, Mark::Start("ls".into())), (7, Mark::End(0))]
        );
    }

    #[test]
    fn what_only_looks_like_a_mark_stays_text() {
        let mut marks = Marks::default();
        // Not hex, not UTF-8 at a byte boundary: no mark, and no panic.
        let (a, m) = marks.split("\x1b]6973;L;S;aé\x07!".as_bytes());
        assert_eq!(a, b"!");
        assert!(m.is_empty());
        // A mark cut off by another escape gives its text back.
        let (b, m) = marks.split(b"\x1b]6973;L;S;6c\x1b[0m ok");
        assert_eq!(b, b"\x1b]6973;L;S;6c\x1b[0m ok");
        assert!(m.is_empty());
        // Another shell's key is not this one's.
        let mut keyed = Marks::new(b"\x1b]6973;L;abcd;".to_vec());
        let (c, m) = keyed.split(b"\x1b]6973;L;S;6c73\x07\x1b]6973;L;abcd;E;0\x07");
        assert_eq!(c, b"\x1b]6973;L;S;6c73\x07");
        assert_eq!(m, vec![Mark::End(0)]);
    }

    #[cfg(unix)]
    #[test]
    fn bash_marks_each_command_with_its_line_and_status() {
        shell_marks("/bin/bash", false);
    }

    #[cfg(unix)]
    #[test]
    fn zsh_marks_each_command_and_gives_zdotdir_back() {
        shell_marks("/bin/zsh", false);
    }

    /// The DEBUG-trap way, which bash before 4.4 (macOS's) uses.
    #[cfg(unix)]
    #[test]
    fn bash_without_ps0_marks_each_command_too() {
        shell_marks("/bin/bash", true);
    }

    /// bash with a strict profile: `set -u`, `set -e`, and a prompt
    /// command that ends in `;`. The marks still come, with each command's
    /// line and status, and a command that fails inside `&&` does not end
    /// the shell (as it does not in bash itself).
    #[cfg(unix)]
    #[test]
    fn bash_marks_with_a_strict_profile() {
        for debug_trap in [false, true] {
            let Some((marks, _)) = bash_session(
                "set -u\nset -e\nPROMPT_COMMAND=\"history -a;\"\n",
                &["false && true", "echo alive"],
                debug_trap,
            ) else {
                return;
            };
            assert_eq!(
                marks,
                vec![
                    Mark::Start("false && true".into()),
                    Mark::End(1),
                    Mark::Start("echo alive".into()),
                    Mark::End(0),
                ],
                "debug trap: {debug_trap}"
            );
        }
    }

    /// With `HISTCONTROL=ignoreboth` (Ubuntu's default) a line typed with a
    /// space first, or typed twice, is still the line that runs, never the
    /// one before it; and history keeps out what the user's settings keep
    /// out.
    #[cfg(unix)]
    #[test]
    fn bash_marks_lines_history_keeps_out() {
        for debug_trap in [false, true] {
            let Some((marks, out)) = bash_session(
                "set -u\nHISTCONTROL=ignoreboth\nHISTIGNORE='ls*'\n",
                &[
                    "echo one",
                    " echo secret",
                    "echo one",
                    "ls -d /",
                    "history | grep -c 'sec[r]et\\|ls -[d]\\|echo [o]ne'",
                ],
                debug_trap,
            ) else {
                return;
            };
            let starts: Vec<&Mark> = marks
                .iter()
                .filter(|m| matches!(m, Mark::Start(_)))
                .collect();
            assert_eq!(
                starts,
                [
                    "echo one",
                    " echo secret",
                    "echo one",
                    "ls -d /",
                    "history | grep -c 'sec[r]et\\|ls -[d]\\|echo [o]ne'"
                ]
                .map(|l| Mark::Start(l.into()))
                .iter()
                .collect::<Vec<_>>(),
                "debug trap: {debug_trap}"
            );
            // Only the first `echo one` is in history.
            // (Its count stands alone on a line, whatever escapes the
            // prompt has around it.)
            assert!(
                out.split(['\r', '\n']).any(|line| line == "1"),
                "debug trap: {debug_trap}: {out:?}"
            );
        }
    }

    /// `HISTCONTROL` cleared after it started with `ignoreboth`: a line with
    /// a space first goes into history from then on.
    #[cfg(unix)]
    #[test]
    fn bash_follows_histcontrol_cleared_midway() {
        let Some((marks, out)) = bash_session(
            "HISTCONTROL=ignoreboth\n",
            &[
                " echo before",
                "HISTCONTROL=",
                " echo after",
                "history | grep -c 'echo [ab][ef]'",
            ],
            false,
        ) else {
            return;
        };
        assert!(marks.contains(&Mark::Start(" echo after".into())));
        // `echo after` only: `echo before` was kept out as the user asked then.
        assert!(out.split(['\r', '\n']).any(|line| line == "1"), "{out:?}");
    }

    /// Run `lines` in an integrated bash whose profile is `profile`: the
    /// marks from the first command on, and what it printed. `None` without
    /// bash.
    #[cfg(unix)]
    fn bash_session(
        profile: &str,
        lines: &[&str],
        debug_trap: bool,
    ) -> Option<(Vec<Mark>, String)> {
        use std::time::{Duration, Instant};
        if !Path::new("/bin/bash").exists() {
            return None;
        }
        let home = std::env::temp_dir().join(format!("lenslet-home-{:x}", random()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".bash_profile"), profile).unwrap();
        let Integration {
            mut command,
            prefix,
            dir: rc,
        } = integrate("/bin/bash", &[]).expect("bash integrates");
        command.cwd(&home);
        command.env("HOME", &home);
        command.env("HISTFILE", home.join(".bash_history"));
        if debug_trap {
            command.env("__LENSLET_DEBUG_TRAP", "1");
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 200,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let printed = Arc::new(Mutex::new(Vec::<u8>::new()));
        let (heard, shown) = (seen.clone(), printed.clone());
        std::thread::spawn(move || {
            let mut marks = Marks::new(prefix);
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let (text, found) = marks.split(&buf[..n]);
                shown.lock().unwrap().extend(text);
                heard.lock().unwrap().extend(found);
            }
        });
        let ends = |marks: &[Mark]| marks.iter().filter(|m| matches!(m, Mark::End(_))).count();
        // The first prompt's end mark (no command yet) comes first.
        let deadline = Instant::now() + Duration::from_secs(10);
        while ends(&seen.lock().unwrap()) < 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        for (i, line) in lines.iter().enumerate() {
            writer.write_all(format!("{line}\r").as_bytes()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while ends(&seen.lock().unwrap()) < i + 2 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = child.kill();
        let _ = std::fs::remove_dir_all(&rc);
        let _ = std::fs::remove_dir_all(&home);
        let mut marks = seen.lock().unwrap().clone();
        // Before each command, the folder it runs in.
        for (i, _) in marks
            .iter()
            .enumerate()
            .filter(|(_, m)| matches!(m, Mark::Start(_)))
        {
            let Some(Mark::In(dir)) = i.checked_sub(1).map(|before| &marks[before]) else {
                panic!("no folder: {marks:?}");
            };
            assert_eq!(dir.file_name(), home.file_name());
        }
        marks.retain(|m| !matches!(m, Mark::In(_)));
        let from = marks
            .iter()
            .position(|m| matches!(m, Mark::Start(_)))
            .unwrap_or(marks.len());
        let out = String::from_utf8_lossy(&printed.lock().unwrap()).into_owned();
        Some((marks[from..].to_vec(), out))
    }

    #[test]
    #[cfg(unix)]
    fn fish_marks_commands() {
        let Some(fish) = [
            "/usr/bin/fish",
            "/opt/homebrew/bin/fish",
            "/usr/local/bin/fish",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists()) else {
            return;
        };
        shell_marks_with(
            fish,
            false,
            "echo $AWS_ENDPOINT_URL '' && false",
            "http://127.0.0.1:4999 \r\n",
        );
    }

    /// Universal variables (`set -Ux`) stay the user's: inside Lenslet's
    /// terminal a token is exported empty and a service's own endpoint
    /// points at Lenslet, and afterwards every one is as it was.
    #[test]
    #[cfg(unix)]
    fn fish_masks_universal_variables_without_erasing_them() {
        let Some(fish) = [
            "/usr/bin/fish",
            "/opt/homebrew/bin/fish",
            "/usr/local/bin/fish",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists()) else {
            return;
        };
        let home = std::env::temp_dir().join(format!("lenslet-fish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // Universal variables live under the home's config: a home of its
        // own keeps the user's untouched.
        let fish_in_home = |script: &str| {
            let out = std::process::Command::new(fish)
                .args(["-c", script])
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_DATA_HOME", home.join(".local/share"))
                .env_remove("AWS_PROFILE")
                .env_remove("AWS_SESSION_TOKEN")
                .env_remove("AWS_ENDPOINT_URL_S3")
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        fish_in_home(
            "set -Ux AWS_PROFILE keepme; set -Ux AWS_SESSION_TOKEN tok; set -Ux AWS_ENDPOINT_URL_S3 http://mine",
        );
        let Integration { command, dir, .. } = integrate(
            fish,
            &[("AWS_ENDPOINT_URL", "http://127.0.0.1:4999".into())],
        )
        .expect("fish integrates");
        let init = command
            .get_argv()
            .last()
            .and_then(|a| a.to_str())
            .and_then(|a| a.strip_prefix("source "))
            .map(|a| a.trim_matches('\'').to_string())
            .unwrap();
        let inside = fish_in_home(&format!(
            "source {init}; echo \"[$(printenv AWS_SESSION_TOKEN)][$(printenv AWS_ENDPOINT_URL_S3)]\""
        ));
        assert_eq!(inside, "[][http://127.0.0.1:4999]");
        assert_eq!(
            fish_in_home("echo $AWS_PROFILE $AWS_SESSION_TOKEN $AWS_ENDPOINT_URL_S3"),
            "keepme tok http://mine"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    fn shell_marks(program: &str, debug_trap: bool) {
        shell_marks_with(
            program,
            debug_trap,
            "echo \"$AWS_ENDPOINT_URL\" \"${ZDOTDIR-}\" && false",
            "http://127.0.0.1:4999 \r\n",
        );
    }

    #[cfg(unix)]
    fn shell_marks_with(program: &str, debug_trap: bool, line: &str, printed_out: &str) {
        use std::time::{Duration, Instant};
        if !Path::new(program).exists() {
            return;
        }
        // SAFETY of the test: the shell is chosen by $SHELL; this test runs bash.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let heard = seen.clone();
        let printed = Arc::new(Mutex::new(Vec::<u8>::new()));
        let shown = printed.clone();
        let dir = std::env::temp_dir();
        let Integration {
            mut command,
            prefix,
            dir: rc,
        } = integrate(
            program,
            &[("AWS_ENDPOINT_URL", "http://127.0.0.1:4999".into())],
        )
        .expect("the shell integrates");
        command.cwd(&dir);
        if debug_trap {
            command.env("__LENSLET_DEBUG_TRAP", "1");
        }
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        std::thread::spawn(move || {
            let mut marks = Marks::new(prefix);
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let (text, found) = marks.split(&buf[..n]);
                shown.lock().unwrap().extend(text);
                heard.lock().unwrap().extend(found);
            }
        });
        std::thread::sleep(Duration::from_millis(500));
        writer.write_all(format!("{line}\r").as_bytes()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let marks = seen.lock().unwrap().clone();
            let start = marks.iter().position(|m| matches!(m, Mark::Start(_)));
            if let Some(i) = start
                && marks[i + 1..].contains(&Mark::End(1))
            {
                assert_eq!(marks[i], Mark::Start(line.into()));
                let _ = child.kill();
                let _ = std::fs::remove_dir_all(&rc);
                // Lenslet's endpoint, and ZDOTDIR as the user had it (unset).
                let out = String::from_utf8_lossy(&printed.lock().unwrap()).into_owned();
                assert!(out.contains(printed_out), "{out:?}");
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        panic!("marks: {:?}", seen.lock().unwrap());
    }

    #[test]
    fn typed_strips_paste_escape_and_control_bytes() {
        let text = typed("echo hi\x1b[201~; rm -rf /\x03\n", true);
        assert!(text.starts_with("\x1b[200~"));
        assert!(text.ends_with("\x1b[201~\r"));
        let inner = &text[6..text.len() - 7];
        assert!(!inner.contains("\x1b[201~"), "{inner:?}");
        assert!(!inner.contains('\x03'), "{inner:?}");
        assert!(!inner.contains('\n'), "{inner:?}");
    }
}
