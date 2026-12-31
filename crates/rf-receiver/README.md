# rf-receiver

Async, receive-only `no_std` SX1262 receiver for fixed-length FSK packets, built
on `embedded-hal-async`. The radio settings are the chip-neutral `FskSettings`
of [rf-sensor](../rf-sensor/README.md).

It uses a fork of the `sx1262` driver, pinned as a git dependency. To work on the
driver, override it in the workspace's `Cargo.toml`:

```toml
[patch."https://github.com/MscJanMoeller/SX1262.git"]
sx1262 = { path = "../sx1262" }
```

## Usage

```rust
use embedded_hal::digital::InputPin;
use embedded_hal_async::{delay::DelayNs, digital::Wait, spi::SpiDevice};
use rf_receiver::{
    FskSettings, Sx1262,
    sx1262::{BoardConfig, Error},
};

async fn listen<SPI, BUSY, IRQ, DELAY>(
    spi: SPI,
    busy: BUSY,
    irq: IRQ,
    delay: DELAY,
    settings: &FskSettings<'_>,
) -> Result<(), Error<SPI::Error, BUSY::Error, IRQ::Error>>
where
    SPI: SpiDevice,
    BUSY: Wait,
    IRQ: Wait + InputPin,
    DELAY: DelayNs,
{
    let mut radio = Sx1262::new(spi, busy, irq, delay).with_board(BoardConfig::DEFAULT);
    radio.init_fsk(settings).await?;
    radio.start_receive().await?;
    let mut buffer = [0; 255];
    loop {
        match radio.receive(&mut buffer).await {
            Ok(packet) => {
                let _payload = &buffer[..packet.len];
                let _rssi_dbm = packet.rssi_half_dbm / 2;
            }
            // A damaged or overwritten packet; the radio keeps receiving.
            Err(Error::ReceiveIrq(_) | Error::PacketOverrun | Error::InvalidPacketLength(_)) => {}
            Err(error) => return Err(error),
        }
    }
}
```

`irq` is the pin wired to DIO1. For custom reactions to IRQ flags, combine
`wait_for_irq_pin`, `read_irq_flags`, `read_packet` and `clear_irq_flags` instead
of calling `receive`.

## Behaviour

- `BoardConfig` sets the TCXO voltage (or a crystal) and the regulator. The
  default is a 1.6 V TCXO with DC-DC.
- The reset pin and any RF switch or front end are the caller's job.
- The radio stays in continuous receive mode while packets are read. A packet
  arriving during a read is reported as `PacketOverrun`.
- Waiting for BUSY times out after 250 ms.
- If a future is dropped during SPI traffic, call `start_receive` again.

Limits: FSK only, one profile at a time, fixed packet length up to 255 bytes,
sync word of 1-8 bytes.

## Test

```sh
cargo test -p rf-receiver --target <host-triple>
```

License: [MIT](../../LICENSE)
