//! Opt-in Linux checks. Only signal a child created by this test.
use crate::{
    collectors::Collectors,
    config::Preferences,
    model::processes::{Process, ProcessSignal},
    sampling::Sampler,
};
use std::{
    fs, io,
    process::{Child, Command},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "samples live devices"]
fn startup_at_longest_interval() {
    thread::scope(|scope| {
        let config = Preferences {
            refresh_ms: 10_000,
            ..Preferences::default()
        }
        .sampling();
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        let sampler = Sampler::start(scope, config, move || {
            let _ = tx.send(());
        })
        .unwrap();
        let mut latest = None;
        for round in 0..2 {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(sampler.try_update(&mut latest));
            let snapshot = &latest.as_ref().unwrap().snapshot;
            let cpu = snapshot.cpu.as_ref().unwrap();
            eprintln!("snapshot {round} after {:?}", start.elapsed());
            assert!(snapshot.memory.is_ok());
            assert!(!cpu.logical_cpus.is_empty());
            assert_eq!(cpu.usage_percent.is_some(), round == 1);
            assert_eq!(cpu.times.is_some(), round == 1);
        }
    });
}

struct Sleeper(Child);

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Sleeper {
    fn spawn() -> (Self, Process) {
        let child = Self(Command::new("sleep").arg("10").spawn().unwrap());
        let process = Collectors::default()
            .sample(Instant::now())
            .processes
            .unwrap()
            .entries
            .into_iter()
            .find(|p| p.id.pid == child.0.id())
            .unwrap();
        (child, process)
    }

    fn wait_for_state(&self, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let stat = fs::read_to_string(format!("/proc/{}/stat", self.0.id())).unwrap();
            if stat.rsplit_once(") ").unwrap().1.starts_with(expected) {
                return;
            }
            assert!(Instant::now() < deadline, "expected state {expected}");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
#[ignore = "sends signals to temporary sleep processes"]
fn process_actions() {
    use ProcessSignal::*;
    use std::os::unix::process::ExitStatusExt;

    let (mut child, mut process) = Sleeper::spawn();
    let original = process.id;
    process.id.start_time_ticks += 1;
    assert_eq!(
        process.user_action(Kill).execute().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    process.id = original;
    process.id.proc_inode += 1;
    assert_eq!(
        process.user_action(Kill).execute().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    process.id = original;
    process.user_action(Stop).execute().unwrap();
    child.wait_for_state("T");
    process.user_action(Continue).execute().unwrap();
    child.wait_for_state("S");
    process.user_action(Terminate).execute().unwrap();
    child.wait_for_state("Z");
    assert_eq!(
        process.user_action(Kill).execute().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(child.0.wait().unwrap().signal(), Some(15));
    assert_eq!(
        process.user_action(Stop).execute().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    let (mut child, process) = Sleeper::spawn();
    process.user_action(Kill).execute().unwrap();
    assert_eq!(child.0.wait().unwrap().signal(), Some(9));
}
