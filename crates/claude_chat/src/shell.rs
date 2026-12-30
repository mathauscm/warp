//! Shell commands the user runs from the chat by typing `!command`. They run outside the CLI, which
//! only has this mode in its own terminal UI; the output reaches Claude in a user message with the
//! markup Claude Code uses for it.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use async_io::Timer;
use async_process::{Child, Stdio};
use command::r#async::Command;
use futures::future::{self, Either};
use futures::io::{AsyncRead, AsyncReadExt};
use futures::{Future, FutureExt};

use crate::history::{BASH_MODE_COMMAND, clean_output, extract_tag};
use crate::timeline::SlashCommandInvocation;

/// The end of the output is kept past this, since that's where errors and results are.
const MAX_OUTPUT_BYTES: usize = 30_000;
const TRUNCATED_MARKER: &str = "[… início da saída omitido …]\n";
const OUTPUT_INTERVAL: Duration = Duration::from_millis(100);
/// How long to wait for the rest of the output after the shell exits. A process it left in the
/// background can hold the pipes open forever.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const KILL_GRACE_PERIOD: Duration = Duration::from_secs(2);

/// The command in a `!command` draft.
pub fn parse_input(text: &str) -> Option<&str> {
    let command = text.trim().strip_prefix(BASH_MODE_COMMAND)?.trim();
    (!command.is_empty() && !command.starts_with(BASH_MODE_COMMAND)).then_some(command)
}

/// The user message that tells Claude what `command` printed.
pub fn message(command: &str, output: &str, exit_code: Option<i32>) -> String {
    let output = clean_output(output).replace("</bash-", "<\\/bash-");
    let output = output.trim_end();
    let status = match exit_code {
        Some(0) => String::new(),
        Some(code) => format!("<bash-exit-code>{code}</bash-exit-code>"),
        None => "<bash-exit-code>sinal</bash-exit-code>".to_owned(),
    };
    format!(
        "<bash-input>{command}</bash-input><bash-stdout>{output}</bash-stdout>\
         <bash-stderr></bash-stderr>{status}"
    )
}

/// The command a message with `<bash-input>` ran. Its output is only set when the message has it
/// too: Claude Code's terminal UI records it in a message of its own.
pub fn parse_message(text: &str) -> Option<SlashCommandInvocation> {
    let text = text.trim();
    if !text.starts_with("<bash-input>") {
        return None;
    }
    Some(SlashCommandInvocation {
        name: BASH_MODE_COMMAND.to_owned(),
        args: extract_tag(text, "bash-input")?.trim().to_owned(),
        output: text.contains("<bash-stdout>").then(|| {
            let output = parse_output(text);
            match extract_tag(text, "bash-exit-code") {
                Some(code) => with_note(&output, &format!("código de saída: {code}")),
                None => output,
            }
        }),
    })
}

/// `output` with a line of ours under it, about how the command ended.
pub fn with_note(output: &str, note: &str) -> String {
    let output = output.trim_end();
    let separator = if output.is_empty() { "" } else { "\n" };
    format!("{output}{separator}({note})")
}

/// What the `<bash-stdout>` and `<bash-stderr>` tags in `text` hold.
pub(crate) fn parse_output(text: &str) -> String {
    let output = ["bash-stdout", "bash-stderr"]
        .iter()
        .filter_map(|tag| extract_tag(text, tag))
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    clean_output(&output)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// Everything printed so far, stdout and stderr interleaved.
    Output(String),
    Exited {
        output: String,
        /// `None` when a signal ended it.
        exit_code: Option<i32>,
    },
}

/// A running command. Dropping it ends the command.
pub struct ShellProcess {
    events: Receiver<ShellEvent>,
    kill: Sender<()>,
}

impl ShellProcess {
    pub fn events(&self) -> Receiver<ShellEvent> {
        self.events.clone()
    }

    pub fn kill(&self) {
        let _ = self.kill.try_send(());
    }
}

/// Does all of a command's IO; must be spawned on an executor.
pub type ShellDriver = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Starts `command` in `shell`, without a terminal or stdin.
pub fn spawn(
    shell: &Path,
    command: &str,
    cwd: &Path,
    path_env: Option<&str>,
) -> io::Result<(ShellProcess, ShellDriver)> {
    // A session of its own lets the whole process tree be killed, and keeps programs like `sudo`
    // from prompting in the terminal the app was started from.
    #[cfg(unix)]
    let mut process = Command::new_with_session(shell);
    #[cfg(not(unix))]
    let mut process = Command::new(shell);
    process
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path_env) = path_env {
        process.env("PATH", path_env);
    }
    let mut child = process.spawn()?;
    let missing = || io::Error::other("the shell's output was not piped");
    let stdout = child.stdout.take().ok_or_else(missing)?;
    let stderr = child.stderr.take().ok_or_else(missing)?;
    let (events_tx, events) = async_channel::unbounded();
    let (kill, kill_rx) = async_channel::bounded(1);
    let driver = async move {
        let output = Mutex::new(Output::default());
        let run = async {
            let reads = future::join(read(stdout, &output), read(stderr, &output));
            let exit = wait(child, kill_rx);
            futures::pin_mut!(reads, exit);
            match future::select(reads, exit).await {
                Either::Left((_, exit)) => exit.await,
                Either::Right((exit_code, reads)) => {
                    future::select(reads, Timer::after(DRAIN_TIMEOUT)).await;
                    exit_code
                }
            }
        };
        let report = async {
            loop {
                Timer::after(OUTPUT_INTERVAL).await;
                let text = lock(&output).take_update();
                if let Some(text) = text {
                    let _ = events_tx.try_send(ShellEvent::Output(text));
                }
            }
        };
        futures::pin_mut!(run, report);
        let exit_code = match future::select(run, report).await {
            Either::Left((exit_code, _)) => exit_code,
            Either::Right((never, _)) => never,
        };
        let output = lock(&output).text();
        let _ = events_tx.try_send(ShellEvent::Exited { output, exit_code });
    };
    Ok((ShellProcess { events, kill }, driver.boxed()))
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    is_truncated: bool,
    is_dirty: bool,
}

impl Output {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        self.is_dirty = true;
        if self.bytes.len() > MAX_OUTPUT_BYTES {
            let mut start = self.bytes.len() - MAX_OUTPUT_BYTES;
            // Never starts in the middle of a UTF-8 character.
            while self
                .bytes
                .get(start)
                .is_some_and(|byte| byte & 0xc0 == 0x80)
            {
                start += 1;
            }
            self.bytes.drain(..start);
            self.is_truncated = true;
        }
    }

    fn text(&self) -> String {
        let marker = if self.is_truncated {
            TRUNCATED_MARKER
        } else {
            ""
        };
        format!("{marker}{}", String::from_utf8_lossy(&self.bytes))
    }

    fn take_update(&mut self) -> Option<String> {
        std::mem::take(&mut self.is_dirty).then(|| self.text())
    }
}

fn lock(output: &Mutex<Output>) -> MutexGuard<'_, Output> {
    output
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn read(mut pipe: impl AsyncRead + Unpin, output: &Mutex<Output>) {
    let mut chunk = [0; 8192];
    while let Ok(count) = pipe.read(&mut chunk).await {
        if count == 0 {
            break;
        }
        lock(output).push(&chunk[..count]);
    }
}

/// Kills the command's process tree when dropped before the command ended.
struct KillOnDrop {
    child: Child,
    has_exited: bool,
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if !self.has_exited {
            signal_tree(&mut self.child, true);
        }
    }
}

async fn wait(child: Child, kill: Receiver<()>) -> Option<i32> {
    let mut guard = KillOnDrop {
        child,
        has_exited: false,
    };
    let exited = {
        let status = guard.child.status();
        let kill = kill.recv();
        futures::pin_mut!(status, kill);
        match future::select(status, kill).await {
            Either::Left((status, _)) => Some(status),
            Either::Right(_) => None,
        }
    };
    let status = match exited {
        Some(status) => status,
        None => {
            signal_tree(&mut guard.child, false);
            let exited = {
                let status = guard.child.status();
                futures::pin_mut!(status);
                match future::select(status, Timer::after(KILL_GRACE_PERIOD)).await {
                    Either::Left((status, _)) => Some(status),
                    Either::Right(_) => None,
                }
            };
            match exited {
                Some(status) => status,
                None => {
                    signal_tree(&mut guard.child, true);
                    guard.child.status().await
                }
            }
        }
    };
    guard.has_exited = true;
    status.ok().and_then(|status| status.code())
}

#[cfg(unix)]
fn signal_tree(child: &mut Child, force: bool) {
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: `kill` has no memory-safety preconditions. The child leads its own process group and
    // hasn't been reaped, so its pid can't have been reused.
    unsafe { libc::kill(-(child.id() as libc::pid_t), signal) };
}

#[cfg(not(unix))]
fn signal_tree(child: &mut Child, _force: bool) {
    let _ = child.kill();
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
