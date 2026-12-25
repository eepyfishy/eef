//! A module's helper for tools/test-shared-store.mjs, built with plain rustc:
//! it passes lines between two files in its folder and its line to eefn, and
//! writes down the events eefn sends.
use std::io::{BufRead, Write};
use std::{fs, path::Path, sync::mpsc, thread::sleep, time::Duration};

fn main() {
    let folder = std::env::args().nth(1).expect("the data folder");
    let file = |name: &str| Path::new(&folder).join(name);
    let (sender, answers) = mpsc::channel();
    let events = file("events");
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line.contains("\"event\":") && !line.contains("\"id\":") {
                let mut events = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&events)
                    .expect("the list of events");
                writeln!(events, "{line}").expect("an event");
            } else if sender.send(line).is_err() {
                return;
            }
        }
        // eefn closed the line: this program is no longer wanted.
        std::process::exit(0);
    });
    loop {
        sleep(Duration::from_millis(50));
        let Ok(ask) = fs::read_to_string(file("ask")) else {
            continue;
        };
        if fs::remove_file(file("ask")).is_err() {
            continue;
        }
        let answer = if let Some(address) = ask.strip_prefix("connect ") {
            let address: std::net::SocketAddr = address.trim().parse().expect("an address");
            let wait = Duration::from_secs(3);
            // The sandbox does not even let Windows start its network parts,
            // which Rust answers with a panic.
            let tried = std::panic::catch_unwind(|| {
                std::net::TcpStream::connect_timeout(&address, wait).is_ok()
            });
            match tried {
                Ok(true) => "connected".to_owned(),
                _ => "refused".to_owned(),
            }
        } else {
            println!("{}", ask.trim());
            std::io::stdout().flush().expect("the line to eefn");
            answers.recv().expect("an answer")
        };
        fs::write(file("draft"), answer).expect("an answer");
        fs::rename(file("draft"), file("answer")).expect("an answer");
    }
}
