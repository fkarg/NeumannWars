use crate::arena::Well;

const DEFAULT_BOT_VERSION: u32 = 4;

#[derive(Debug, PartialEq)]
pub enum Command<'a> {
    Name(&'a str),
    BotMode(u32),
    Velocity(f64),
    Aim(f64),
    Color,
    Echo,
    Energy,
    Clear,
    Quit,
}

fn number(text: &str) -> Option<f64> {
    let value: f64 = text.parse().ok()?;
    value.is_finite().then_some(value)
}

pub fn parse(line: &[u8]) -> Option<Command<'_>> {
    let line = std::str::from_utf8(line).ok()?.trim_ascii();
    match line {
        "b" => Some(Command::BotMode(DEFAULT_BOT_VERSION)),
        "g" => Some(Command::Color),
        "e" => Some(Command::Echo),
        "u" => Some(Command::Energy),
        "c" => Some(Command::Clear),
        "q" => Some(Command::Quit),
        _ => match line.split_once(' ') {
            Some(("n", name)) if name.bytes().all(|byte| (32..=126).contains(&byte)) => {
                let name = &name[..name.len().min(15)];
                Some(Command::Name(name))
            }
            Some(("b", version)) => {
                let version = version.trim_ascii().parse().ok()?;
                Some(Command::BotMode(match version {
                    0 => DEFAULT_BOT_VERSION,
                    version => version,
                }))
            }
            Some(("v", velocity)) => Some(Command::Velocity(number(velocity.trim_ascii())?)),
            _ => Some(Command::Aim(number(line)?)),
        },
    }
}

pub enum Event<'a> {
    Mode(u32),
    Identity(u32),
    Planets(&'a [Well]),
    Position(u32, [f32; 2]),
    Leave(u32),
    Energy(u32, f64),
    Launch(u32, f64, f64),
    Trace(u32, f64, f64, &'a [[f32; 2]]),
}

impl Event<'_> {
    /// Encode the binary messages understood by the little-endian legacy clients.
    pub fn encode(&self, version: u32) -> Option<Vec<u8>> {
        let (message, player) = match *self {
            Self::Identity(player) => (1_u32, player),
            Self::Planets(wells) => (9, u32::try_from(wells.len()).ok()?),
            Self::Leave(player) => (2, player),
            Self::Position(player, _) => (3, player),
            Self::Trace(player, _, _, _) if version < 6 => (4, player),
            Self::Launch(player, _, _) if version >= 5 => (5, player),
            Self::Trace(player, _, _, _) => (6, player),
            Self::Mode(player) if (7..=8).contains(&version) => (7, player),
            Self::Energy(player, _) if version >= 8 => (8, player),
            _ => return None,
        };
        let mut bytes = message.to_le_bytes().to_vec();
        bytes.extend(player.to_le_bytes());

        match *self {
            Self::Identity(_) | Self::Leave(_) => {}
            Self::Planets(wells) => {
                // Message 9 carries the record size in bytes and four doubles per planet.
                bytes.extend(32_u32.to_le_bytes());
                for well in wells {
                    let [x, y] = well.position;
                    for value in [x, y, well.radius, well.mass()] {
                        bytes.extend(value.to_le_bytes());
                    }
                }
            }
            Self::Position(_, [x, y]) => {
                bytes.extend(x.to_le_bytes());
                bytes.extend(y.to_le_bytes());
            }
            Self::Launch(_, angle, velocity) => {
                bytes.extend(angle.to_le_bytes());
                bytes.extend(velocity.to_le_bytes());
            }
            Self::Trace(_, angle, velocity, path) => {
                if message == 6 {
                    bytes.extend(angle.to_le_bytes());
                    bytes.extend(velocity.to_le_bytes());
                }
                bytes.extend(u32::try_from(path.len()).ok()?.to_le_bytes());
                for &[x, y] in path {
                    bytes.extend(x.to_le_bytes());
                    bytes.extend(y.to_le_bytes());
                }
            }
            Self::Mode(_) => bytes.extend(3_u32.to_le_bytes()),
            Self::Energy(_, energy) => bytes.extend(energy.to_le_bytes()),
        }

        Some(bytes)
    }
}
