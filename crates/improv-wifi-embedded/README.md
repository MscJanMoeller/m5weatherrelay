# improv-wifi-embedded

`no_std`, allocation-free device side of
[Improv Wi-Fi over BLE](https://www.improv-wifi.com/ble/): RPC parser, response
encoder and authorization state machine. The optional `ble` feature adds the GATT
service and advertisement on `trouble-host`; the core needs no Bluetooth.

Commands: Wi-Fi settings, identify, device info, Wi-Fi scan, hostname, device
name. The serial transport is not implemented. Connecting to Wi-Fi and storing
credentials are the application's job.

## Usage: core

```rust
use improv_wifi_embedded::{Provisioner, Request, RpcError};

/// Call for every write to the RPC command characteristic.
fn on_write(provisioner: &mut Provisioner, fragment: &[u8], now_ms: u64) -> Result<(), RpcError> {
    match provisioner.receive_request(fragment, now_ms)? {
        Some(Request::WifiSettings(credentials)) => {
            // Connect with `credentials.ssid()` and `credentials.password()`, then call
            // `connection_succeeded()` or `connection_failed(now_ms)`.
            let _ = credentials;
        }
        Some(_other) => { /* Answer with `encode_rpc_response`. */ }
        None => {} // The request continues in the next write.
    }
    Ok(())
}
```

Call `provisioner.authorize(now_ms)` after a physical user action. It opens a
60 second window.

| Needs authorization | Does not |
| --- | --- |
| Wi-Fi settings, get/set hostname, set device name | Identify, device info, scan, get device name |

`parse_wifi_settings` and `encode_rpc_response` also work on their own.

## Usage: BLE service

Implement `ble::Handler` and call `ble::run(controller, config, &handler)`.

It needs a `trouble-host` controller, an `embassy-time` driver, a random static
address and a name of at most 22 bytes. Run it once per boot: the GATT table is
static.

- Service UUID: `00467768-6228-2272-4663-277478268000`. The name is in the scan
  response, so a passive scanner may not show it.
- While `Handler::is_connected` is true it does not advertise, until authorization
  asks for new credentials.
- Responses must fit the negotiated ATT MTU. Scan results are shortened to fit;
  other responses that do not fit are reported as errors. A 23-byte MTU is too
  small for some commands.
- `Handler::diagnostic` reports lifecycle events without any credentials.

## Security

There is **no pairing or link encryption**: credentials cross the air in clear
text. Authorization limits *when* they are accepted, not who can listen.
`Credentials` redacts the password in `Debug` output and zeroizes it on drop.

## Test

```sh
cargo test -p improv-wifi-embedded --features ble --target <host-triple>
```

License: [MIT](../../LICENSE)
