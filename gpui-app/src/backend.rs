use crate::{app::Event, entry::Entry, settings::Settings};
use anyhow::{bail, Context, Result};
use futures::channel::mpsc::UnboundedSender;
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Message {
    Entries {
        data: Vec<Entry>,
        undoable: usize,
    },
    SelectSuccess,
    Error {
        source: ErrorSource,
        message: String,
    },
    ErrorResolved {
        source: ErrorSource,
    },
    #[serde(skip)]
    Disconnected,
    #[serde(other)]
    Other,
}

/// Ordered by how much the user needs to know: the first one is shown.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum ErrorSource {
    Startup,
    Persistence,
    Recovery,
    Restore,
    Command,
    Capture,
}

pub struct Backend {
    child: Child,
    // Taken on shutdown: closing the pipe also tells the backend to exit.
    stdin: Option<ChildStdin>,
}

impl Backend {
    pub fn start(
        settings: &Settings,
        paused: bool,
        generation: u64,
        events: UnboundedSender<Event>,
    ) -> Result<Self> {
        let mut command = Command::new(binary_path()?);
        command
            .args(["--json-api", "--low-power"])
            .arg(format!("--max-entries={}", settings.max_entries))
            .arg(format!("--expire-days={}", settings.expire_days))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if paused {
            command.arg("--paused");
        }
        let mut child = command.spawn().context("could not start the clipboard service")?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().context("clipboard service has no output")?;
        thread::spawn(move || {
            read_messages(stdout, |message| {
                let _ = events.unbounded_send(Event::Backend { generation, message });
            })
        });
        Ok(Self { child, stdin })
    }

    pub fn send(&mut self, command: &str) -> Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .context("clipboard service is shutting down")?;
        stdin.write_all(format!("{command}\n").as_bytes())?;
        Ok(())
    }
}

impl Drop for Backend {
    /// Waits for the final save, so drop this off the UI thread.
    fn drop(&mut self) {
        self.stdin.take();
        wait_or_kill(&mut self.child, SHUTDOWN_TIMEOUT);
    }
}

fn wait_or_kill(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn read_messages(stdout: impl Read, mut emit: impl FnMut(Message)) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        emit(
            serde_json::from_str(&line).unwrap_or_else(|error| Message::Error {
                source: ErrorSource::Command,
                message: format!("Unexpected reply from the clipboard service: {error}"),
            }),
        );
    }
    emit(Message::Disconnected);
}

fn binary_path() -> Result<PathBuf> {
    let packaged = std::env::current_exe()?
        .parent()
        .and_then(|folder| folder.parent())
        .map(|contents| contents.join("Resources/bin/clipz"));
    let development = std::env::current_dir()?.join("zig-out/bin/clipz");
    match packaged
        .into_iter()
        .chain([development])
        .find(|path| path.exists())
    {
        Some(path) => Ok(path),
        None => bail!("the clipboard service is missing; reinstall Clipz"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_is_reported_and_so_is_the_end_of_the_stream() {
        let frames = concat!(
            r#"{"type":"ready"}"#,
            "\n",
            r#"{"type":"entries","undoable":2,"data":[{"id":1,"content":"a\u0000\b","timestamp":1000,"type":"text","isCurrent":true,"pinned":false,"rich":true,"app":null}]}"#,
            "\n",
            r#"{"type":"error","source":"persistence","message":"disk full"}"#,
            "\n",
            r#"{"type":"error-resolved","source":"capture"}"#,
            "\n",
            "not json\n",
        );
        let mut messages = Vec::new();
        read_messages(frames.as_bytes(), |message| messages.push(message));
        assert!(matches!(
            messages.as_slice(),
            [
                Message::Other,
                Message::Entries { data, undoable: 2 },
                Message::Error { source: ErrorSource::Persistence, .. },
                Message::ErrorResolved { source: ErrorSource::Capture },
                Message::Error { source: ErrorSource::Command, .. },
                Message::Disconnected,
            ] if data[0].content == "a\0\u{8}" && data[0].is_current
        ));
    }

    fn shell(script: &str) -> Child {
        Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    fn dropping_the_backend_closes_its_input_and_waits_for_the_save() {
        let mut child = shell("cat >/dev/null; sleep 0.2; printf saved");
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        let start = Instant::now();
        drop(Backend { child, stdin });
        assert!(start.elapsed() >= Duration::from_millis(200));
        let mut output = String::new();
        stdout.read_to_string(&mut output).unwrap();
        assert_eq!(output, "saved");
    }

    #[test]
    fn an_unresponsive_backend_is_killed() {
        let mut child = shell("exec sleep 30");
        wait_or_kill(&mut child, Duration::from_millis(50));
        assert!(!child.wait().unwrap().success());
    }
}
