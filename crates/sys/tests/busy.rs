//! Alone in its file, and so in its process: the many programs it starts would
//! hold the sockets and pipes of tests beside it for a moment.
#![cfg(target_os = "linux")]

use meccha_sys::proc::{self, SpawnGroup as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn sleeper() -> Command {
    let mut command = Command::new("sleep");
    command.arg("60").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

#[test]
fn a_variable_is_read_however_busy_the_machine_is() {
    let busy = std::sync::atomic::AtomicBool::new(true);
    std::thread::scope(|s| {
        for _ in 0..8 * std::thread::available_parallelism().map_or(4, |n| n.get()) {
            s.spawn(|| {
                while busy.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::black_box((0..1000u64).sum::<u64>());
                }
            });
        }
        let began = Instant::now();
        let mut missed = 0;
        for _ in 0..200 {
            let mut child = sleeper().env("MECCHA_SYS_TEST", "a value").spawn_detached().unwrap();
            missed += usize::from(proc::variable(child.id() as i32, "MECCHA_SYS_TEST").is_none());
            let _ = child.kill();
            let _ = child.wait();
            if began.elapsed() > Duration::from_secs(20) {
                break;
            }
        }
        busy.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(missed, 0);
    });
    // One without any, and one that has ended, are not waited for.
    let mut bare = sleeper().env_clear().spawn_detached().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let began = Instant::now();
    assert_eq!(proc::variable(bare.id() as i32, "MECCHA_SYS_TEST"), None);
    let _ = bare.kill();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(proc::variable(bare.id() as i32, "MECCHA_SYS_TEST"), None);
    assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
    let _ = bare.wait();
}
