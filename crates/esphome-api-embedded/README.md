# esphome-api-embedded

Allocation-free, sans-IO `no_std` server side of the
[ESPHome Native API](https://esphome.io/components/api), so that a device appears
in Home Assistant's built-in ESPHome integration.

| Provided | Left to the application |
| --- | --- |
| Plaintext and Noise (`Noise_NNpsk0_25519_ChaChaPoly_SHA256`) framing | TCP sockets |
| API 1.19 subset | mDNS (`_esphomelib._tcp`) |
| Sensor, binary sensor, text sensor, select and text entities | Key storage |
| Runtime key provisioning | Randomness |
| Time request, log forwarding, configuration wizard | Clock and timeouts |

Not supported: API passwords, user-defined actions, OTA, Bluetooth proxy.

## Usage

Implement `Entities` (`count`, `entity`, `reading`), then run one `Session` per
connection: write every frame it hands out, then feed it what you read.

```rust
use std::{
    io::{self, Read, Write},
    net::TcpStream,
};

use esphome_api_embedded::{Entities, Identity, Session, noise::KEY_LEN};

fn serve(
    mut stream: TcpStream,
    identity: &Identity<'_>,
    key: [u8; KEY_LEN],
    ephemeral: [u8; KEY_LEN],
    entities: &dyn Entities,
) -> io::Result<()> {
    let mut session = Session::encrypted(identity, key, ephemeral);
    loop {
        while let Some(frame) = session.poll_transmit(entities) {
            stream.write_all(frame)?;
        }
        if session.is_closed() {
            return Ok(());
        }
        match stream.read(session.receive_buffer())? {
            0 => return Ok(()),
            length => session.received(length),
        }
    }
}
```

`ephemeral` must be fresh random bytes for every session.

A real loop also handles the following. The session reads nothing further until a
command is taken or a key update is answered.

| Call | Purpose |
| --- | --- |
| `request_states` | Send the states again after values changed. Disconnects the client if the entity count or `Entities::layout` changed, so that it lists them again. |
| `take_command` | A client set a select or text: apply it, then `request_states`. |
| `request_time`, `take_time` | Ask the client for the Unix time. |
| `request_ping` | Ping a quiet client. Clients only ping a silent device, so a device that keeps sending states must ask itself. |
| `log_level`, `log_frame` | Forward log lines to a subscribed client. |
| `take_key_update`, `key_stored` | Store a key the client sets. |
| `close_provisioning` | End the provisioning of a device without a key. |

See [`examples/serve.rs`](examples/serve.rs) for all of them.

## Key provisioning

`Session::encrypted` is for a device that has a key. `Session::unprovisioned`
follows ESPHome's runtime provisioning:

- It serves no entities and no states: only hello, device info, ping,
  disconnect and an empty entity list.
- Plaintext cannot be refused: Home Assistant reads the name and asks for the
  entity list in plaintext before it provisions a key.
- A key is accepted only over Noise with the well-known all-zeros key. This stops
  passive sniffing, not an active attacker.
- The key is the base64 text of 32 bytes, as ESPHome clients send it. Other forms
  and the all-zeros key are refused.

The application decides *when* provisioning is allowed (for example after a
button press). Once it stored a key, it must end all sessions that were made with
a different one.

## Limits

Frames from the client up to 256 bytes, to the client up to 1024. Entity names and
text values 48 bytes, select 17 options of 24 bytes, log lines 240 bytes, wizard
`MAX_WIZARD_LEN` bytes.

## Test

```sh
cargo test -p esphome-api-embedded --target <host-triple>
cargo run -p esphome-api-embedded --example serve --target <host-triple> -- [port] [key-hex]
```

The tests include a client built on `snow`, an independent Noise implementation.
The example server listens on localhost for `aioesphomeapi` or a local Home
Assistant; type `open` or `close` to control its provisioning window.

License: [MIT](../../LICENSE)
