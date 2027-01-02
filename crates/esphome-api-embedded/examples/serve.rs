//! Serves a made-up device with one entity of each kind on a TCP port, so that real ESPHome
//! clients can be tried against the session, e.g. `aioesphomeapi` or Home Assistant.
//!
//! `cargo run -p esphome-api-embedded --example serve --target <host triple> -- [port] [key-hex]`
//!
//! Without a key the server is unprovisioned and only provisions a key while its window is open,
//! like a device while its button was held. Type `open` or `close` and Enter to change the
//! window. A key a client sets is kept until the server stops, and ends all other connections.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{BufRead, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use esphome_api_embedded::{
    Category, ClimateAction, ClimateMode, Command, CoverOperation, Entities, Entity, Identity,
    Kind, LockAction, LockState, LogLevel, Session, StateClass, SubDevice, Text, Value,
};

const IDENTITY: Identity = Identity {
    name: "demo",
    friendly_name: "Demo device",
    mac: [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
    manufacturer: "Example",
    model: "Demo",
    version: env!("CARGO_PKG_VERSION"),
    wizard: r#"{"version":1,"pages":[{"title":"Demo device","description":"Demo wizard of the example server."}]}"#,
};

const MODES: [&str; 2] = ["Off", "Auto"];
const PRESSES: [&str; 2] = ["single", "double"];
const THERMOSTAT_MODES: &[ClimateMode] = &[ClimateMode::Off, ClimateMode::Heat, ClimateMode::Cool];
const LABEL_LENGTH: u32 = 20;
/// The key of the event entity; a key is 1000 plus the entity's index.
const DOORBELL: u32 = 1013;
/// The sub-device with the doorbell, the motion sensor and the temperature.
const DOOR: u32 = 1;

/// What clients can change.
struct State {
    mode: Text,
    label: Text,
    output: bool,
    setpoint: f32,
    lamp: (bool, f32),
    blind: f32,
    fan: (bool, u8),
    lock: LockState,
    thermostat: (ClimateMode, f32),
}

struct Demo {
    started: Instant,
    state: Mutex<State>,
}

impl Demo {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            state: Mutex::new(State {
                mode: Text::try_from(MODES[0]).unwrap(),
                label: Text::try_from("Hello").unwrap(),
                output: false,
                setpoint: 50.0,
                lamp: (false, 1.0),
                blind: 0.0,
                fan: (false, 1),
                lock: LockState::Locked,
                thermostat: (ClimateMode::Off, 20.0),
            }),
        }
    }

    /// Applies a client's wish, if it is valid.
    fn apply(&self, command: Command) {
        let mut state = self.state.lock().unwrap();
        match command {
            Command::Select { key: 1004, option } if MODES.contains(&option.as_str()) => {
                state.mode = option;
            }
            Command::Text { key: 1005, text } if text.len() <= LABEL_LENGTH as usize => {
                state.label = text;
            }
            Command::Button { key: 1006 } => println!("restart pressed"),
            Command::Switch { key: 1007, on } => state.output = on,
            Command::Number { key: 1008, value } if (0.0..=100.0).contains(&value) => {
                state.setpoint = value;
            }
            Command::Light {
                key: 1009,
                on,
                brightness,
            } => {
                let (was_on, was) = state.lamp;
                state.lamp = (on.unwrap_or(was_on), brightness.unwrap_or(was));
            }
            Command::CoverPosition {
                key: 1010,
                position,
            } => state.blind = position.clamp(0.0, 1.0),
            Command::CoverStop { key: 1010 } => println!("blind stopped"),
            Command::Fan {
                key: 1011,
                on,
                speed,
            } => {
                let (was_on, was) = state.fan;
                state.fan = (on.unwrap_or(was_on), speed.unwrap_or(was).min(3));
            }
            Command::Lock { key: 1012, action } => {
                state.lock = match action {
                    LockAction::Lock => LockState::Locked,
                    LockAction::Unlock | LockAction::Open => LockState::Unlocked,
                };
            }
            Command::Climate {
                key: 1014,
                mode,
                target,
            } if mode.is_none_or(|mode| THERMOSTAT_MODES.contains(&mode)) => {
                let (was_mode, was) = state.thermostat;
                state.thermostat = (mode.unwrap_or(was_mode), target.unwrap_or(was));
            }
            other => println!("refused {other:?}"),
        }
    }
}

impl Entities for Demo {
    fn count(&self) -> usize {
        15
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        let (name, category, kind) = match index {
            0 => (
                "Temperature",
                Category::Primary,
                Kind::Sensor {
                    unit: "°C",
                    accuracy_decimals: 1,
                    device_class: "temperature",
                    state_class: StateClass::Measurement,
                },
            ),
            // Never has a value, so a client shows it as unknown.
            1 => (
                "Supply voltage",
                Category::Diagnostic,
                Kind::Sensor {
                    unit: "V",
                    accuracy_decimals: 2,
                    device_class: "voltage",
                    state_class: StateClass::Measurement,
                },
            ),
            2 => (
                "Motion",
                Category::Primary,
                Kind::BinarySensor {
                    device_class: "motion",
                },
            ),
            3 => (
                "Last update",
                Category::Diagnostic,
                Kind::TextSensor {
                    device_class: "timestamp",
                },
            ),
            4 => ("Mode", Category::Config, Kind::Select),
            5 => (
                "Label",
                Category::Config,
                Kind::Text {
                    max_length: LABEL_LENGTH,
                },
            ),
            6 => (
                "Restart",
                Category::Config,
                Kind::Button {
                    device_class: "restart",
                },
            ),
            7 => (
                "Output",
                Category::Primary,
                Kind::Switch {
                    device_class: "outlet",
                },
            ),
            8 => (
                "Setpoint",
                Category::Config,
                Kind::Number {
                    unit: "%",
                    device_class: "",
                    min: 0.0,
                    max: 100.0,
                    step: 1.0,
                },
            ),
            9 => ("Lamp", Category::Primary, Kind::Light { brightness: true }),
            10 => (
                "Blind",
                Category::Primary,
                Kind::Cover {
                    device_class: "blind",
                    position: true,
                    stop: true,
                },
            ),
            11 => ("Fan", Category::Primary, Kind::Fan { speeds: 3 }),
            12 => ("Door", Category::Primary, Kind::Lock { open: true }),
            13 => (
                "Doorbell",
                Category::Primary,
                Kind::Event {
                    device_class: "doorbell",
                },
            ),
            14 => (
                "Thermostat",
                Category::Primary,
                Kind::Climate {
                    modes: THERMOSTAT_MODES,
                    min: 5.0,
                    max: 30.0,
                    step: 0.5,
                    action: true,
                },
            ),
            _ => return None,
        };
        let sub_device = (index == 0 || index == 2 || index == 13).then_some(DOOR);
        Some(Entity {
            key: 1000 + index as u32,
            name: name.try_into().ok()?,
            category,
            kind,
            device_id: sub_device.unwrap_or(0),
        })
    }

    fn sub_device(&self, index: usize) -> Option<SubDevice> {
        (index == 0).then(|| SubDevice {
            id: DOOR,
            name: "Demo door".try_into().unwrap_or_default(),
        })
    }

    fn reading(&self, index: usize) -> Option<Value> {
        let seconds = self.started.elapsed().as_secs_f32();
        let state = self.state.lock().unwrap();
        let value = match index {
            0 => Value::Sensor(Some(20.0 + seconds)),
            1 => Value::Sensor(None),
            2 => Value::BinarySensor(Some((seconds as u32).is_multiple_of(2))),
            3 => Value::TextSensor(Some(
                format!("2026-01-01T00:00:{:02}+00:00", seconds as u32 % 60)
                    .as_str()
                    .try_into()
                    .ok()?,
            )),
            4 => Value::Select(Some(state.mode.clone())),
            5 => Value::Text(Some(state.label.clone())),
            7 => Value::Switch(Some(state.output)),
            8 => Value::Number(Some(state.setpoint)),
            9 => Value::Light {
                on: state.lamp.0,
                brightness: Some(state.lamp.1),
            },
            10 => Value::Cover {
                position: state.blind,
                operation: CoverOperation::Idle,
            },
            11 => Value::Fan {
                on: state.fan.0,
                speed: state.fan.1,
            },
            12 => Value::Lock(state.lock),
            14 => {
                let (mode, target) = state.thermostat;
                let current = 20.0;
                Value::Climate {
                    mode,
                    target,
                    current: Some(current),
                    action: Some(match mode {
                        ClimateMode::Heat if current < target => ClimateAction::Heating,
                        ClimateMode::Cool if current > target => ClimateAction::Cooling,
                        ClimateMode::Off => ClimateAction::Off,
                        _ => ClimateAction::Idle,
                    }),
                }
            }
            _ => return None,
        };
        Some(value)
    }

    fn options(&self, index: usize, option: &mut dyn FnMut(&str)) {
        match index {
            4 => MODES.into_iter().for_each(option),
            13 => PRESSES.into_iter().for_each(option),
            _ => {}
        }
    }
}

/// Good enough for a demo; a device takes its randomness from the hardware.
fn random_bytes() -> [u8; 32] {
    let state = RandomState::new();
    let mut bytes = [0; 32];
    for (index, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut hasher = state.build_hasher();
        hasher.write_usize(index);
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    bytes
}

fn parse_key(hex: &str) -> [u8; 32] {
    let mut key = [0; 32];
    assert_eq!(hex.len(), 64, "the key is 64 hex digits");
    for (byte, digits) in key.iter_mut().zip(hex.as_bytes().chunks(2)) {
        let digits = std::str::from_utf8(digits).unwrap();
        *byte = u8::from_str_radix(digits, 16).unwrap();
    }
    key
}

struct Shared {
    key: Option<[u8; 32]>,
    provisioning_open: bool,
}

fn serve(mut stream: TcpStream, shared: &Mutex<Shared>, entities: &Demo) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let started_with = shared.lock().unwrap().key;
    let mut session = match started_with {
        Some(key) => Session::encrypted(&IDENTITY, key, random_bytes()),
        None => Session::unprovisioned(&IDENTITY, random_bytes()),
    };
    session.request_time();
    let mut heard = Instant::now();
    loop {
        if started_with.is_none() && !shared.lock().unwrap().provisioning_open {
            session.close_provisioning();
        }
        while let Some(frame) = session.poll_transmit(entities) {
            stream.write_all(frame)?;
        }
        if let Some(epoch) = session.take_time() {
            println!("client time: {epoch}");
        }
        if let Some(command) = session.take_command() {
            println!("command: {command:?}");
            entities.apply(command);
            session.request_states();
            continue;
        }
        if shared.lock().unwrap().key != started_with {
            return Ok(());
        }
        if let Some(update) = session.take_key_update() {
            let mut shared = shared.lock().unwrap();
            let allowed =
                shared.key == started_with && (started_with.is_some() || shared.provisioning_open);
            if allowed {
                println!(
                    "key set to {}",
                    update.map(|byte| format!("{byte:02x}")).concat()
                );
                shared.key = Some(update);
            }
            session.key_stored(allowed);
            continue;
        }
        if session.is_closed() {
            return Ok(());
        }
        match stream.read(session.receive_buffer()) {
            Ok(0) => return Ok(()),
            Ok(len) => {
                session.received(len);
                heard = Instant::now();
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                // A client only pings a silent server, so ask a quiet client for a sign of life.
                if heard.elapsed() > Duration::from_secs(90) {
                    return Ok(());
                }
                if heard.elapsed() > Duration::from_secs(30) {
                    session.request_ping();
                }
                session.request_states();
                if let Some(frame) = session.event_frame(DOOR, DOORBELL, PRESSES[0]) {
                    stream.write_all(frame)?;
                }
                for (level, line) in [
                    (LogLevel::Warn, "demo warning"),
                    (LogLevel::Info, "demo info"),
                    (LogLevel::Debug, "demo debug"),
                ] {
                    if let Some(frame) = session.log_frame(level, line.as_bytes()) {
                        stream.write_all(frame)?;
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
}

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let port = args.next().map_or(6053, |port| port.parse().unwrap());
    let shared = Mutex::new(Shared {
        key: args.next().map(|hex| parse_key(&hex)),
        provisioning_open: false,
    });
    let entities = Demo::new();
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    println!("listening on port {port}");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                match line.trim() {
                    command @ ("open" | "close") => {
                        shared.lock().unwrap().provisioning_open = command == "open";
                        println!("provisioning window: {command}");
                    }
                    other => println!("unknown command {other:?}"),
                }
            }
        });
        for stream in listener.incoming().flatten() {
            println!("connection from {:?}", stream.peer_addr());
            scope.spawn(|| {
                let result = serve(stream, &shared, &entities);
                println!("connection done: {result:?}");
            });
        }
    });
    Ok(())
}
