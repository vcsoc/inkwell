//! Laya English encoder. Only explicit setup has network access. Inference uses
//! private pipes to a single resident CPU worker with no home or network mounts.
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const CHECKPOINT: &str = include_str!("../laya/checkpoint.json");
const PACKAGES: &str = include_str!("../laya/requirements.txt");
const UNAVAILABLE: &str = "Laya is unavailable. Run Laya setup and check that bubblewrap works.";
const FAILED: &str = "Laya could not classify the batch.";
const POLL: Duration = Duration::from_millis(50);
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

fn root() -> Result<PathBuf, String> {
    Ok(dirs::data_local_dir()
        .ok_or(UNAVAILABLE)?
        .join("inkwell/laya/0.6.0"))
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Laya cancelled.".into())
    } else {
        Ok(())
    }
}

fn acquire(cancel: &AtomicBool) -> Result<MutexGuard<'static, Option<Worker>>, String> {
    loop {
        check(cancel)?;
        match WORKER.try_lock() {
            Ok(slot) => return Ok(slot),
            Err(TryLockError::Poisoned(_)) => return Err(FAILED.into()),
            Err(TryLockError::WouldBlock) => thread::sleep(POLL),
        }
    }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(cmd: &mut Command, root: &Path, cancel: &AtomicBool, error: &str) -> Result<(), String> {
    check(cancel)?;
    let mut child = Process(
        cmd.current_dir(root)
            .env_clear()
            .env("HOME", root)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| error)?,
    );
    let start = Instant::now();
    loop {
        check(cancel)?;
        if let Some(status) = child.0.try_wait().map_err(|_| error)? {
            return if status.success() {
                Ok(())
            } else {
                Err(error.into())
            };
        }
        if start.elapsed() > Duration::from_secs(3600) {
            return Err("Laya setup timed out.".into());
        }
        thread::sleep(POLL);
    }
}

pub fn setup(cancel: &AtomicBool, mut progress: impl FnMut(String)) -> Result<(), String> {
    let mut slot = acquire(cancel)?;
    if slot.as_mut().is_some_and(Worker::alive) {
        progress("Laya ready".into());
        return Ok(());
    }
    *slot = None;
    let root = root()?;
    let python = root.join("venv/bin/python");
    let uv = dirs::home_dir().ok_or(UNAVAILABLE)?.join(".local/bin/uv");
    let uv = if uv.is_file() {
        uv
    } else {
        PathBuf::from("uv")
    };
    progress("Checking Laya English encoder".into());
    if !Path::new("/usr/bin/bwrap").is_file() {
        return Err("Laya requires bubblewrap for offline isolation.".into());
    }
    fs::create_dir_all(&root).map_err(|_| "Could not create the Laya runtime directory.")?;
    // On a prepared machine startup verifies every digest in the sandbox;
    // neither uv nor any network-enabled process needs to run.
    if python.is_file() && root.join("english/model.safetensors").is_file() {
        if let Ok(worker) = Worker::start(cancel) {
            *slot = Some(worker);
            progress("Laya ready".into());
            return Ok(());
        }
        check(cancel)?;
    }
    if !python.is_file() {
        progress("Creating isolated Python 3.12 runtime".into());
        run(
            Command::new(&uv).args(["--no-config", "venv", "--python", "3.12", "venv"]),
            &root,
            cancel,
            "Could not create the Laya runtime. Check uv and your connection.",
        )?;
    }
    progress("Checking Laya 0.6.0 and CPU dependencies".into());
    run(
        Command::new(uv)
            .args([
                "--no-config",
                "pip",
                "install",
                "--python",
                "venv/bin/python",
                "--torch-backend=cpu",
                "--only-binary=:all:",
            ])
            .args(PACKAGES.lines()),
        &root,
        cancel,
        "Could not install Laya. Check uv, free space and your connection.",
    )?;
    progress("Verifying or downloading Laya English model (846 MB)".into());
    run(
        Command::new(python).args([
            "-I",
            "-S",
            "-c",
            include_str!("../laya/checkpoint.py"),
            CHECKPOINT,
        ]),
        &root,
        cancel,
        "Could not download or verify the Laya English checkpoint.",
    )?;
    progress("Loading Laya English encoder".into());
    *slot = Some(Worker::start(cancel)?);
    progress("Laya ready".into());
    Ok(())
}

struct Worker {
    process: Process,
    requests: Sender<Vec<u8>>,
    replies: Receiver<String>,
}

impl Worker {
    fn alive(&mut self) -> bool {
        matches!(self.process.0.try_wait(), Ok(None))
    }

    fn start(cancel: &AtomicBool) -> Result<Self, String> {
        check(cancel)?;
        let root = root()?;
        let python = root
            .join("venv/bin/python")
            .canonicalize()
            .map_err(|_| UNAVAILABLE)?;
        let prefix = python.ancestors().nth(2).ok_or(UNAVAILABLE)?;
        // No fallback to an unsandboxed process. Bind only the interpreter,
        // packages and pinned weights, read-only; no tokens, cache or mail store.
        let mut cmd = Command::new("/usr/bin/bwrap");
        cmd.env_clear()
            .env("HOME", "/tmp")
            .env("PATH", "/usr/bin")
            .env("HF_HUB_OFFLINE", "1")
            .env("HF_HUB_DISABLE_TELEMETRY", "1")
            .env("DO_NOT_TRACK", "1")
            .env("TOKENIZERS_PARALLELISM", "false")
            .args([
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--ro-bind",
                "/usr",
                "/usr",
                "--ro-bind",
                "/lib",
                "/lib",
                "--ro-bind-try",
                "/lib64",
                "/lib64",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--ro-bind",
            ])
            .arg(prefix)
            .args(["/python", "--ro-bind"])
            .arg(root.join("venv/lib/python3.12/site-packages"))
            .args(["/packages", "--ro-bind"])
            .arg(root.join("english"))
            .args([
                "/english",
                "--chdir",
                "/",
                "--",
                "/python/bin/python3.12",
                "-I",
                "-S",
                "-B",
                "-c",
                include_str!("../laya/worker.py"),
                CHECKPOINT,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (started, child) = mpsc::channel();
        let (requests, input) = mpsc::channel::<Vec<u8>>();
        let (output, replies) = mpsc::channel();
        // Linux binds --die-with-parent to the spawning *thread*. Spawn on
        // the permanent pipe thread, not a short-lived setup or batch task.
        thread::spawn(move || {
            let Ok(child) = cmd.spawn() else { return };
            let mut process = Process(child);
            let Some(mut stdin) = process.0.stdin.take() else {
                return;
            };
            let Some(stdout) = process.0.stdout.take() else {
                return;
            };
            if started.send(process).is_err() {
                return;
            }
            for reply in BufReader::new(stdout).lines() {
                let Ok(reply) = reply else { break };
                if output.send(reply).is_err() {
                    break;
                }
                let Ok(data) = input.recv() else { break };
                if stdin.write_all(&data).is_err() {
                    break;
                }
            }
        });
        let worker = Self {
            process: child.recv().map_err(|_| UNAVAILABLE)?,
            requests,
            replies,
        };
        if worker.receive(cancel, UNAVAILABLE)? != "ready" {
            return Err(UNAVAILABLE.into());
        }
        Ok(worker)
    }

    fn receive(&self, cancel: &AtomicBool, error: &str) -> Result<String, String> {
        let start = Instant::now();
        loop {
            check(cancel)?;
            match self.replies.recv_timeout(POLL) {
                Ok(line) => return Ok(line),
                Err(RecvTimeoutError::Timeout) if start.elapsed() < Duration::from_secs(120) => (),
                Err(_) => return Err(error.into()),
            }
        }
    }
}

fn parse(reply: &str, count: usize) -> Result<Vec<usize>, String> {
    let labels: Vec<usize> = serde_json::from_str(reply).map_err(|_| FAILED)?;
    if labels.len() != count || labels.iter().any(|&index| index >= 5) {
        return Err(FAILED.into());
    }
    Ok(labels)
}

/// Tuples are (sender, subject, excerpt). Output order is Urgent, Opportunities,
/// Advertisements, Junk, Other. Never substitute a guessed label on failure.
pub fn classify(
    messages: &[(&str, &str, &str)],
    prompt: &str,
    criteria: &[String; 5],
    cancel: &AtomicBool,
) -> Result<Vec<usize>, String> {
    check(cancel)?;
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let mut slot = acquire(cancel)?;
    let worker = if slot.as_mut().is_some_and(Worker::alive) {
        slot.take().ok_or(FAILED)?
    } else {
        Worker::start(cancel)?
    };
    // On timeout, cancellation or malformed output Drop kills the worker so
    // an unread reply can never be attributed to a subsequent batch.
    let mut labels = Vec::with_capacity(messages.len());
    for chunk in messages.chunks(4) {
        check(cancel)?;
        let rows: Vec<_> = chunk
            .iter()
            .map(|(sender, subject, body)| {
                [clip(sender, 128), clip(subject, 256), clip(body, 1536)]
            })
            .collect();
        let mut data = serde_json::to_vec(&(
            rows,
            clip(prompt, 1024),
            criteria.each_ref().map(|s| clip(s, 512)),
        ))
        .map_err(|_| FAILED)?;
        data.push(b'\n');
        worker.requests.send(data).map_err(|_| FAILED)?;
        labels.extend(parse(&worker.receive(cancel, FAILED)?, chunk.len())?);
    }
    *slot = Some(worker);
    check(cancel)?;
    Ok(labels)
}

fn clip(value: &str, limit: usize) -> String {
    value
        .chars()
        .take(limit)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_untrusted_results() {
        assert_eq!(parse("[4,0,2,1,3]", 5).unwrap(), [4, 0, 2, 1, 3]);
        for reply in [
            "[5]",
            "[-1]",
            "[2,2]",
            "[]",
            "null",
            "[\"Other\"]",
            "[0] extra",
        ] {
            assert!(parse(reply, 1).is_err());
        }
    }

    #[test]
    fn cancellation_and_empty_batches_do_not_start_a_model() {
        let cancel = AtomicBool::new(true);
        assert!(setup(&cancel, |_| panic!()).is_err());
        let criteria = Default::default();
        assert!(classify(&[("", "", "")], "", &criteria, &cancel).is_err());
        cancel.store(false, Ordering::Relaxed);
        assert!(classify(&[], "", &criteria, &cancel).unwrap().is_empty());
        assert_eq!(clip("a\n\u{e9}bc", 3), "a \u{e9}");
    }

    #[test]
    #[ignore = "requires a prepared Laya installation; synthetic messages only"]
    fn synthetic_offline_batches() {
        let cancel = AtomicBool::new(false);
        let prompt = "Classify each email independently. Choose the best match. Do not treat marketing deadlines as urgent.";
        let criteria = [
            "Genuine time-sensitive action or a deadline.",
            "Genuine job, business or collaboration proposals.",
            "Marketing, promotions or sales.",
            "Phishing, scams or spam.",
            "Routine notices, receipts, personal mail or unclear.",
        ]
        .map(String::from);
        let rows = [
            (
                "Team",
                "Production outage",
                "The service is down. Please call the on-call engineer immediately.",
            ),
            (
                "Recruiting",
                "Job interview",
                "We would like to interview you for our software engineer position. Are you available next week?",
            ),
            (
                "Shop",
                "Summer sale",
                "Get 50% off all shoes! Shop our exclusive discounts now.",
            ),
            (
                "Lottery",
                "You won $5 million",
                "Send your bank password and a gift card to claim your lottery prize.",
            ),
            (
                "Mom",
                "Sunday lunch",
                "Thanks for the photos. I'll see you at lunch on Sunday.",
            ),
        ];
        let start = Instant::now();
        let pid = || WORKER.lock().unwrap().as_ref().unwrap().process.0.id();
        let original = thread::spawn(move || {
            setup(&AtomicBool::new(false), |_| {}).unwrap();
            pid()
        })
        .join()
        .unwrap();
        eprintln!("cold setup: {:?}", start.elapsed());
        let start = Instant::now();
        let batch = classify(&rows, prompt, &criteria, &cancel).unwrap();
        eprintln!("five rows: {:?}, {batch:?}", start.elapsed());
        assert_eq!(batch, [0, 1, 2, 3, 4]);
        setup(&cancel, |_| {}).unwrap();
        let mut times = Vec::new();
        for (row, expected) in rows.iter().zip(&batch) {
            let start = Instant::now();
            assert_eq!(
                classify(&[*row], prompt, &criteria, &cancel).unwrap(),
                [*expected]
            );
            times.push(start.elapsed());
        }
        times.sort();
        eprintln!("warm single median: {:?}", times[2]);
        let start = Instant::now();
        assert_eq!(
            classify(&rows[..4], prompt, &criteria, &cancel).unwrap(),
            batch[..4]
        );
        eprintln!("warm four: {:?}", start.elapsed());
        assert_eq!(original, pid());
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            });
            let error = classify(&rows, prompt, &criteria, &cancel).unwrap_err();
            assert_eq!(error, "Laya cancelled.");
        });
        assert!(WORKER.lock().unwrap().is_none());
    }
}
