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
        Some("read-file") => {
            let path = args.next().expect("file to open");
            let bytes = std::fs::read(path).expect("redirect target opens before child runs");
            let payload = args.next().expect("expected bytes or empty string");
            assert_eq!(bytes, payload.as_bytes());
            println!("captured");
        }
        Some("write-file") => {
            let path = args.next().expect("redirect target");
            assert!(std::fs::read(&path).expect("placeholder").is_empty());
            std::fs::write(path, b"child update").expect("update placeholder");
            println!("captured");
        }
        Some("hold-visible-output") => {
            let path = args.next().expect("redirect target");
            assert!(std::fs::read(path).expect("placeholder").is_empty());
            std::fs::write(args.next().expect("ready path"), b"ready").expect("signal parent");
            thread::sleep(Duration::from_secs(30));
        }
        _ => std::process::exit(64),
    }
}
