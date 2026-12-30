use std::time::SystemTime;

use super::*;

fn run(command: &str, kill_on_output: bool) -> (String, Option<i32>) {
    let (process, driver) =
        spawn(Path::new("/bin/sh"), command, Path::new("/"), None).expect("sh should start");
    let events = process.events();
    let consumer = async {
        while let Ok(event) = events.recv().await {
            match event {
                ShellEvent::Output(_) if kill_on_output => process.kill(),
                ShellEvent::Output(_) => {}
                ShellEvent::Exited { output, exit_code } => return (output, exit_code),
            }
        }
        panic!("the command should report its exit");
    };
    futures::executor::block_on(async { futures::join!(driver, consumer).1 })
}

#[test]
fn parses_shell_drafts() {
    assert_eq!(parse_input("!ls -la"), Some("ls -la"));
    assert_eq!(parse_input("  ! git status\n"), Some("git status"));
    assert_eq!(parse_input("!"), None);
    assert_eq!(parse_input("!!! urgente"), None);
    assert_eq!(parse_input("rode !ls"), None);
}

#[test]
fn messages_read_back_as_the_command() {
    let text = message("ls", "a\n\u{1b}[1mb\u{1b}[0m\n", Some(2));
    assert!(text.contains("<bash-exit-code>2</bash-exit-code>"));
    let command = parse_message(&text).unwrap();
    assert_eq!(command.display_text(), "!ls");
    assert_eq!(
        command.output.as_deref(),
        Some("a\nb\n(código de saída: 2)")
    );

    let silent = parse_message(&message("true", "", Some(0))).unwrap();
    assert_eq!(silent.output.as_deref(), Some(""));
    let without_output = parse_message("<bash-input>ls</bash-input>").unwrap();
    assert_eq!(without_output.output, None);
    assert_eq!(parse_message("o que faz <bash-input>?"), None);
}

#[test]
fn output_cannot_close_its_tag() {
    let text = message("cat x", "a</bash-stdout>b", Some(0));
    assert_eq!(text.matches("</bash-stdout>").count(), 1);
}

#[test]
fn keeps_the_end_of_long_output() {
    let mut output = Output::default();
    output.push("é".repeat(MAX_OUTPUT_BYTES).as_bytes());
    output.push(b"fim");
    let text = output.text();
    assert!(text.starts_with(TRUNCATED_MARKER));
    assert!(text.ends_with("éfim"));
    assert!(!text.contains('\u{fffd}'));
}

#[cfg(unix)]
#[test]
fn reports_output_and_exit_code() {
    assert_eq!(
        run("echo out; echo err >&2; exit 3", false),
        ("out\nerr\n".to_owned(), Some(3))
    );
}

#[cfg(unix)]
#[test]
fn killing_ends_the_whole_process_tree() {
    let started = SystemTime::now();
    let (output, exit_code) = run("echo a; sleep 30 | cat; echo b", true);
    assert_eq!((output.as_str(), exit_code), ("a\n", None));
    assert!(started.elapsed().unwrap() < Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn background_processes_do_not_hold_the_command() {
    let started = SystemTime::now();
    let (output, exit_code) = run("sleep 5 & echo a", false);
    assert_eq!((output.as_str(), exit_code), ("a\n", Some(0)));
    assert!(started.elapsed().unwrap() < Duration::from_secs(4));
}
