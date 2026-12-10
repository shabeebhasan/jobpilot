//! Runs a child process with optional stdin and a time limit, reading both streams fully.

use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Exit code when a call runs past its time limit (as `timeout(1)` reports it).
pub const TIMEOUT_RC: i32 = 124;

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub rc: i32,
    pub out: String,
    pub err: String,
}

impl Run {
    pub fn timed_out(&self) -> bool {
        self.rc == TIMEOUT_RC
    }
}

pub fn run(mut cmd: Command, stdin: Option<&str>, timeout: Duration) -> Run {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Run {
                rc: 127,
                out: String::new(),
                err: e.to_string(),
            };
        }
    };
    // stdin on its own thread: a large prompt must not block while the child fills stdout
    let input = child.stdin.take();
    let text = stdin.map(str::to_owned);
    let writer = std::thread::spawn(move || {
        if let (Some(mut pipe), Some(t)) = (input, text) {
            let _ = pipe.write_all(t.as_bytes());
        }
    });
    let (mut so, mut se) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let out_reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let err_reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let rc = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break TIMEOUT_RC;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break 1,
        }
    };
    let _ = writer.join();
    let out = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).to_string();
    let err = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).to_string();
    Run { rc, out, err }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdin_output_and_timeout() {
        let mut cat = Command::new("/bin/cat");
        cat.arg("-");
        let big = "x".repeat(300_000);
        let r = run(cat, Some(&big), Duration::from_secs(10));
        assert_eq!((r.rc, r.out.len()), (0, 300_000));
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("5");
        assert!(run(sleep, None, Duration::from_millis(300)).timed_out());
    }
}
