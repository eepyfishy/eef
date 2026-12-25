//! A module's helper for tools/test-shared-store.mjs, built with plain rustc:
//! it passes lines between two files in its folder and its line to eefn.
use std::io::{BufRead, Write};
use std::{fs, path::Path, thread::sleep, time::Duration};

fn main() {
    let folder = std::env::args().nth(1).expect("the data folder");
    let file = |name: &str| Path::new(&folder).join(name);
    let mut answers = std::io::stdin().lock().lines();
    loop {
        sleep(Duration::from_millis(50));
        let Ok(ask) = fs::read_to_string(file("ask")) else {
            continue;
        };
        if fs::remove_file(file("ask")).is_err() {
            continue;
        }
        let answer = if let Some(address) = ask.strip_prefix("connect ") {
            let address = address.trim().parse().expect("an address");
            let wait = Duration::from_secs(3);
            match std::net::TcpStream::connect_timeout(&address, wait) {
                Ok(_) => "connected".to_owned(),
                Err(_) => "refused".to_owned(),
            }
        } else {
            println!("{}", ask.trim());
            std::io::stdout().flush().expect("the line to eefn");
            match answers.next() {
                Some(Ok(answer)) => answer,
                // eefn closed the line: this program is no longer wanted.
                _ => return,
            }
        };
        fs::write(file("draft"), answer).expect("an answer");
        fs::rename(file("draft"), file("answer")).expect("an answer");
    }
}
