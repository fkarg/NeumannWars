use neumannwars::bot_protocol::{Command, Event, parse};

#[test]
fn accepts_both_bots_handshakes_and_finite_game_commands() {
    assert_eq!(parse(b"n Einstein\r\n"), Some(Command::Name("Einstein")));
    assert_eq!(parse(b"b 8\n"), Some(Command::BotMode(8)));
    assert_eq!(parse(b"b 9\n"), Some(Command::BotMode(9)));
    assert_eq!(parse(b"u\n"), Some(Command::Energy));
    assert_eq!(parse(b"v 12.5\n"), Some(Command::Velocity(12.5)));
    assert_eq!(parse(b"-90.5\n"), Some(Command::Aim(-90.5)));
    assert_eq!(parse(b"c\r"), Some(Command::Clear));
    assert_eq!(parse(b"q\n"), Some(Command::Quit));
    assert_eq!(parse(b"v NaN\n"), None);
    assert_eq!(parse(b"inf\n"), None);
    assert_eq!(parse(b"v 1 2\n"), None);
    assert_eq!(parse(b"\xff\xfa"), None);
}

#[test]
fn game_mode_and_identity_match_the_v8_and_v9_handshake() {
    assert_eq!(
        Event::Mode(2).encode(8).unwrap(),
        [7, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]
    );
    assert_eq!(Event::Mode(2).encode(9), None);
    assert_eq!(
        Event::Identity(2).encode(9).unwrap(),
        [1, 0, 0, 0, 2, 0, 0, 0]
    );
    assert_eq!(
        Event::Position(2, [1.0, -2.0]).encode(8).unwrap(),
        [3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 192]
    );
}

#[test]
fn trace_keeps_all_points_and_uses_the_negotiated_layout() {
    let path = [[1.0, 2.0], [3.0, 4.0]];
    let old = Event::Trace(1, 90.0, 10.0, &path).encode(4).unwrap();
    let modern = Event::Trace(1, 90.0, 10.0, &path).encode(9).unwrap();
    assert_eq!(
        old,
        [
            4, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 64, 0, 0, 64, 64, 0, 0,
            128, 64
        ]
    );
    assert_eq!(
        modern,
        [
            6, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 128, 86, 64, 0, 0, 0, 0, 0, 0, 36, 64, 2, 0, 0,
            0, 0, 0, 128, 63, 0, 0, 0, 64, 0, 0, 64, 64, 0, 0, 128, 64
        ]
    );
    assert_eq!(Event::Launch(1, 90.0, 10.0).encode(4), None);
}
