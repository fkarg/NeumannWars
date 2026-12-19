use std::process::Command;

#[test]
fn server_rejects_the_removed_external_core_option() {
    // A trailing help flag prevents an old binary from starting a server.
    let output = Command::new(env!("CARGO_BIN_EXE_neumannwars"))
        .args(["--newtonwars-core", "unused", "--help"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown option --newtonwars-core"));
}

#[test]
fn live_map_is_only_available_to_explicit_training_arenas() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        process::Stdio,
    };
    for (flags, full) in [
        (vec![], false),
        (vec!["--reveal-on-end-card"], false),
        (vec!["--send-planets"], true),
        (vec!["--send-planets", "--bot-view-only"], false),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_neumannwars"))
            .args([
                "--web",
                "127.0.0.1:0",
                "--bots",
                "127.0.0.1:0",
                "--history",
                ":memory:",
            ])
            .args(flags)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let addr = line.trim().split_once("http://").unwrap().1;
        let get = |path: &str| {
            let mut socket = TcpStream::connect(addr).unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            write!(
                socket,
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).unwrap();
            response
        };
        let options = get("/watch/options");
        let hidden = (!full).then(|| get("/watch/full"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(options.ends_with(&format!("{{\"full_live\":{full}}}")));
        if let Some(response) = hidden {
            assert!(response.starts_with("HTTP/1.1 404"));
        }
    }
}
