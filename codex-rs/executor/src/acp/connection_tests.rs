use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use pretty_assertions::assert_eq;
use tokio::sync::mpsc;

use super::*;

const WAIT: Duration = Duration::from_secs(10);

/// An agent that runs `script` with Python, its log file as its one argument.
fn python(script: &str, log: &Path) -> AgentLaunch {
    AgentLaunch {
        program: PathBuf::from("python3"),
        args: vec![
            "-I".into(),
            "-c".into(),
            script.into(),
            log.display().to_string(),
        ],
        env: BTreeMap::new(),
    }
}

fn lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Starts `script` and waits until it has written its first line, `started <pid>`; its pid.
async fn started(script: &str, log: &Path) -> (Connection, i32) {
    let (incoming, _incoming) = mpsc::unbounded_channel();
    let connection = Connection::spawn(python(script, log), incoming).expect("spawn");
    let pid = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(pid) = lines(log)
                .first()
                .and_then(|line| line.strip_prefix("started "))
                .and_then(|pid| pid.parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the agent started");
    (connection, pid)
}

/// Whether process `pid` is gone, reaped and all.
fn gone(pid: i32) -> bool {
    rustix::process::Pid::from_raw(pid)
        .is_none_or(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
}

async fn until_gone(pid: i32) {
    tokio::time::timeout(WAIT, async {
        while !gone(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the agent ended");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_is_ended_by_its_input_closing_then_sigterm() {
    let log = tempfile::NamedTempFile::new().expect("log");
    // It notes the end of its input and stays; SIGTERM ends it, after it notes that too.
    let script = "import os, signal, sys, time\n\
        def note(line):\n    open(sys.argv[1], 'a').write(line + '\\n')\n\
        def terminated(*_):\n    note('terminated')\n    os._exit(0)\n\
        signal.signal(signal.SIGTERM, terminated)\n\
        note('started %d' % os.getpid())\n\
        sys.stdin.read()\n\
        note('input ended')\n\
        time.sleep(30)\n";
    let (connection, pid) = started(script, log.path()).await;

    drop(connection);
    until_gone(pid).await;

    assert_eq!(
        lines(log.path())[1..].to_vec(),
        vec!["input ended".to_string(), "terminated".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_ignores_sigterm_is_killed_after_a_grace() {
    let log = tempfile::NamedTempFile::new().expect("log");
    let script = "import os, signal, sys, time\n\
        signal.signal(signal.SIGTERM, signal.SIG_IGN)\n\
        open(sys.argv[1], 'a').write('started %d\\n' % os.getpid())\n\
        sys.stdin.read()\n\
        time.sleep(30)\n";
    let (connection, pid) = started(script, log.path()).await;

    let dropped = tokio::time::Instant::now();
    drop(connection);
    until_gone(pid).await;

    // It had the input's close and SIGTERM's grace first.
    assert!(
        dropped.elapsed() >= STDIN_CLOSE_GRACE + TERM_GRACE,
        "{:?}",
        dropped.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_ends_on_its_own_takes_the_rest_of_its_group_with_it() {
    let log = tempfile::NamedTempFile::new().expect("log");
    // The agent leaves a child in its group that holds its output; SIGTERM ends the child,
    // after it notes that.
    let script = "import os, signal, sys, time\n\
        def note(line):\n    open(sys.argv[1], 'a').write(line + '\\n')\n\
        def terminated(*_):\n    note('child terminated')\n    os._exit(0)\n\
        child = os.fork()\n\
        if child == 0:\n    signal.signal(signal.SIGTERM, terminated)\n    time.sleep(30)\n\
        else:\n    note('started %d' % child)\n    time.sleep(0.2)\n    os._exit(0)\n";
    let (incoming, mut incoming_rx) = mpsc::unbounded_channel();
    let connection = Connection::spawn(python(script, log.path()), incoming).expect("spawn");
    let closed = tokio::time::timeout(WAIT, async {
        while let Some(message) = incoming_rx.recv().await {
            if matches!(message, Incoming::Closed { .. }) {
                return true;
            }
        }
        false
    })
    .await
    .expect("the transport closes");
    let child: i32 = lines(log.path())[0]
        .strip_prefix("started ")
        .and_then(|pid| pid.parse().ok())
        .expect("the child's pid");
    until_gone(child).await;
    drop(connection);

    assert_eq!(
        (closed, lines(log.path())[1..].to_vec()),
        (true, vec!["child terminated".to_string()])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exited_agents_child_is_killed_even_after_closing_stdout() {
    for close_stderr in [false, true] {
        let log = tempfile::NamedTempFile::new().expect("log");
        // The launcher exits on EOF. Its child ignores SIGTERM and holds no stdout, with
        // stderr either retained or closed: neither pipe determines whether it is alive.
        let script = format!(
            "import os, signal, sys, time\n\
             child = os.fork()\n\
             if child == 0:\n    signal.signal(signal.SIGTERM, signal.SIG_IGN)\n    \
             os.close(0)\n    os.close(1)\n    {}\n    \
             open(sys.argv[1], 'a').write('started %d\\n' % os.getpid())\n    time.sleep(30)\n\
             else:\n    sys.stdin.read()\n    os._exit(0)\n",
            if close_stderr { "os.close(2)" } else { "pass" },
        );
        let (connection, pid) = started(&script, log.path()).await;
        drop(connection);
        let ended = tokio::time::timeout(WAIT, async {
            while !gone(pid) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        // Clean up even when this regression fails.
        if ended.is_err() {
            let _ = rustix::process::kill_process(
                rustix::process::Pid::from_raw(pid).expect("child pid"),
                rustix::process::Signal::KILL,
            );
            until_gone(pid).await;
        }
        assert!(
            ended.is_ok(),
            "the child survived; close_stderr={close_stderr}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_stdout_cancels_a_blocked_input_write_before_sigterm() {
    let log = tempfile::NamedTempFile::new().expect("log");
    // Read one byte so the large message is already being written, then close stdout.
    // At SIGTERM, read only what is buffered. EOF must already follow those bytes.
    let script = "import os, signal, sys, time\n\
        def note(line):\n    open(sys.argv[1], 'a').write(line + '\\n')\n\
        def terminated(*_):\n    os.set_blocking(0, False)\n    \
        try:\n        while os.read(0, 65536):\n            pass\n        note('input ended')\n    \
        except BlockingIOError:\n        note('input still open')\n    os._exit(0)\n\
        signal.signal(signal.SIGTERM, terminated)\n\
        note('started %d' % os.getpid())\n\
        os.read(0, 1)\n\
        os.close(1)\n\
        time.sleep(30)\n";
    let (connection, pid) = started(script, log.path()).await;
    connection
        .notify("large", "x".repeat(8 * 1024 * 1024))
        .expect("queue input");
    until_gone(pid).await;
    drop(connection);

    assert_eq!(lines(log.path())[1..], ["input ended"]);
}

/// A group JT already reaped the agent of may by now be another group with the same id: it
/// is never signalled.
#[test]
fn a_reaped_agents_group_is_never_signalled() {
    let mut other = std::process::Command::new("sleep");
    other.arg("30");
    std::os::unix::process::CommandExt::process_group(&mut other, 0);
    let mut other = other.spawn().expect("another process group");
    let group = ProcessGroup::new(Some(other.id()));

    group.reaped();
    group.signal(rustix::process::Signal::KILL);
    std::thread::sleep(Duration::from_millis(200));
    let alive = other.try_wait().expect("try_wait").is_none();
    other.kill().expect("kill");
    other.wait().expect("wait");

    assert!(alive);
}
