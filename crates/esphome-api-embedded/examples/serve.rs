//! Serves a few made-up sensors on a TCP port so that real ESPHome clients can be tried against
//! the session, e.g. `aioesphomeapi` or Home Assistant.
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

use esphome_api_embedded::{Entities, Entity, Identity, Kind, Reading, Session, StateClass, Value};

const IDENTITY: Identity = Identity {
    name: "weather-relay",
    friendly_name: "Weather relay",
    mac: [0x24, 0x58, 0x7c, 0x01, 0x02, 0x03],
    manufacturer: "M5Stack",
    model: "Unit C6L",
    version: "0.1.0",
};

struct Demo(Instant);

impl Entities for Demo {
    fn count(&self) -> usize {
        4
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        let (name, diagnostic, kind) = match index {
            0 => (
                "WS90 1a2b3c Temperature",
                false,
                Kind::Sensor {
                    unit: "°C",
                    accuracy_decimals: 1,
                    device_class: "temperature",
                    state_class: StateClass::Measurement,
                },
            ),
            1 => (
                "WS90 1a2b3c Wind direction",
                false,
                Kind::Sensor {
                    unit: "°",
                    accuracy_decimals: 0,
                    device_class: "wind_direction",
                    state_class: StateClass::MeasurementAngle,
                },
            ),
            2 => (
                "WS90 1a2b3c Battery",
                true,
                Kind::Sensor {
                    unit: "V",
                    accuracy_decimals: 2,
                    device_class: "voltage",
                    state_class: StateClass::Measurement,
                },
            ),
            3 => (
                "WS90 1a2b3c Raining",
                false,
                Kind::BinarySensor {
                    device_class: "moisture",
                },
            ),
            _ => return None,
        };
        Some(Entity {
            key: 1000 + index as u32,
            name: name.try_into().ok()?,
            diagnostic,
            kind,
        })
    }

    fn reading(&self, index: usize) -> Option<Reading> {
        let seconds = self.0.elapsed().as_secs_f32();
        let value = match index {
            0 => Value::Sensor(Some(20.0 + seconds)),
            1 => Value::Sensor(Some((seconds * 10.0) % 360.0)),
            2 => Value::Sensor(None),
            3 => Value::BinarySensor(Some((seconds as u32).is_multiple_of(2))),
            _ => return None,
        };
        Some(Reading {
            key: 1000 + index as u32,
            value,
        })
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
    loop {
        if started_with.is_none() && !shared.lock().unwrap().provisioning_open {
            session.close_provisioning();
        }
        while let Some(frame) = session.poll_transmit(entities) {
            stream.write_all(frame)?;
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
            Ok(len) => session.received(len),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                session.request_states();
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
    let entities = Demo(Instant::now());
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
