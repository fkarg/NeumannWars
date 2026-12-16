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
