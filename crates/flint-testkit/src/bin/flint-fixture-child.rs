use std::thread;
use std::time::Duration;

#[allow(
    clippy::zombie_processes,
    reason = "spawn-child deliberately leaves a descendant for supervisor tree-cleanup tests"
)]
fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("echo") => println!("{}", args.collect::<Vec<_>>().join(" ")),
        Some("stderr") => eprintln!("{}", args.collect::<Vec<_>>().join(" ")),
        Some("repeat") => {
            let text = args.next().unwrap_or_default();
            let count: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(1);
            for _ in 0..count {
                print!("{text}");
            }
        }
        Some("exit") => std::process::exit(args.next().and_then(|v| v.parse().ok()).unwrap_or(0)),
        Some("line-echo") => {
            use std::io::BufRead;
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                if line == "quit" {
                    break;
                }
                println!("{line}");
            }
        }
        Some("getenv") => {
            let name = args.next().unwrap_or_default();
            println!("{}", std::env::var(name).unwrap_or_default());
        }
        Some("sleep-ms") => thread::sleep(Duration::from_millis(
            args.next().and_then(|v| v.parse().ok()).unwrap_or(0),
        )),
        Some("spawn-child") => {
            let exe = std::env::current_exe().expect("fixture executable");
            let _child = std::process::Command::new(exe)
                .args(["hold-child"])
                .spawn()
                .expect("child");
            thread::sleep(Duration::from_secs(60));
        }
        Some("hold-child") => thread::sleep(Duration::from_secs(60)),
        _ => std::process::exit(64),
    }
}
