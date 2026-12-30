//! The child process every Lean comparison test talks to: a line goes in, answer lines
//! come out. A model that answers with one line and then its state is read with
//! `answer_and_state`; any other test keeps its own `ask`, which knows how many lines an
//! answer has.

use proptest::test_runner::{Config, FileFailurePersistence};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct LeanProcess {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl LeanProcess {
    pub fn start(binary: &str) -> Result<LeanProcess, String> {
        let mut child = std::process::Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start {binary}: {error}"))?;
        let input = child.stdin.take().ok_or("model has no stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("model has no stdout")?);
        Ok(LeanProcess {
            child,
            input,
            output,
        })
    }

    pub fn send_line(&mut self, line: &str) -> Result<(), String> {
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("cannot write to the model: {error}"))
    }

    pub fn read_line(&mut self) -> Result<String, String> {
        let mut reply = String::new();
        let read = self
            .output
            .read_line(&mut reply)
            .map_err(|error| format!("cannot read from the model: {error}"))?;
        if read == 0 {
            return Err("the model ended without answering".to_string());
        }
        Ok(reply.trim_end().to_string())
    }

    /// Sends `line` and reads the answer and the state line after it. An answer that starts
    /// with `error` is the model saying it could not read the line.
    pub fn answer_and_state(&mut self, line: &str) -> Result<(String, String), String> {
        self.send_line(line)?;
        let reply = self.read_line()?;
        if reply.starts_with("error") {
            return Err(format!("the model did not read {line:?}"));
        }
        let state = self.read_line()?;
        Ok((reply, state))
    }
}

impl Drop for LeanProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The path of the built Lean executable named by `variable`; `what` says which model.
pub fn model_binary(variable: &str, what: &str) -> String {
    let path = std::env::var(variable).unwrap_or_else(|_| {
        panic!(
            "{variable} is not set; run `make lean`, or set it to the built Lean {what} executable"
        )
    });
    assert!(
        std::path::Path::new(&path).is_file(),
        "{variable} is {path}, which is not a file; run `make lean` to build the model"
    );
    path
}

/// The runner settings that keep a failing case in `regressions_file`.
pub fn lean_config(regressions_file: &'static str) -> Config {
    Config {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(regressions_file))),
        ..Config::default()
    }
}

/// How often each class of case was generated, so a test can assert it reached them all.
pub struct ClassCounts<const N: usize>([AtomicUsize; N]);

impl<const N: usize> ClassCounts<N> {
    pub const fn new() -> Self {
        ClassCounts([const { AtomicUsize::new(0) }; N])
    }

    pub fn count(&self, class: usize) {
        self.0[class].fetch_add(1, Ordering::Relaxed);
    }

    pub fn counted(&self, class: usize) -> usize {
        self.0[class].load(Ordering::Relaxed)
    }
}
