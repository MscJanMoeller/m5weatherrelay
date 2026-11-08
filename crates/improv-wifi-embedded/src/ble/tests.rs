use super::*;

#[test]
fn advertisement_has_improv_uuids_and_current_state() {
    let mut bytes = [0; 31];
    assert_eq!(
        encode_advertisement(State::Authorized, 0x0f, &mut bytes).unwrap(),
        31
    );
    assert_eq!(&bytes[..5], &[2, 1, 6, 17, 7]);
    assert_eq!(&bytes[5..21], &SERVICE_UUID[0]);
    assert_eq!(&bytes[21..], &[9, 0x16, 0x77, 0x46, 2, 15, 0, 0, 0, 0]);
    assert!(encode_advertisement(State::Provisioning, 0x0f, &mut [0; 30]).is_err());
}

#[test]
fn advertising_diagnostics_only_report_state_changes() {
    let mut diagnostics = AdvertisingDiagnostics::new();
    assert!(diagnostics.should_report(State::AuthorizationRequired));
    assert!(!diagnostics.should_report(State::AuthorizationRequired));
    assert!(diagnostics.should_report(State::Authorized));
    assert!(!diagnostics.should_report(State::Authorized));
    assert!(diagnostics.should_report(State::AuthorizationRequired));
}

#[test]
fn pending_diagnostics_preserve_the_advertising_future() {
    use core::{cell::Cell, future::poll_fn, task::Poll};

    struct DropCounter<'a>(&'a Cell<u32>);
    impl Drop for DropCounter<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    let drops = Cell::new(0);
    let reports = Cell::new(0);
    let ready = Cell::new(false);
    let advertising = async {
        let _counter = DropCounter(&drops);
        poll_fn(|_| {
            if ready.get() {
                Poll::Ready(42)
            } else {
                Poll::Pending
            }
        })
        .await
    };
    let result = embassy_futures::block_on(monitor_advertising(
        advertising,
        Duration::from_millis(1),
        || {
            assert_eq!(drops.get(), 0);
            reports.set(reports.get() + 1);
            ready.set(true);
        },
    ));
    assert_eq!(result, (42, true));
    assert_eq!(reports.get(), 1);
    assert_eq!(drops.get(), 1);
}

#[test]
fn capabilities_characteristic_can_be_initialized() {
    let server = Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: "test",
        appearance: &appearance::UNKNOWN,
    }))
    .unwrap();
    server.set(&server.improv.capabilities, &0x0f).unwrap();
    assert_eq!(server.get(&server.improv.capabilities).unwrap(), 0x0f);
}

#[test]
fn scan_response_respects_mtu_and_reports_truncation() {
    let mut networks = Networks::new();
    networks
        .push(Network {
            ssid: String::try_from("strong").unwrap(),
            rssi: -30,
            authentication: "WPA2",
        })
        .unwrap();
    networks
        .push(Network {
            ssid: String::try_from("weak").unwrap(),
            rssi: -80,
            authentication: "NO",
        })
        .unwrap();
    let mut bytes = [0; MAX_RPC_LEN];
    let (length, included, truncated) = encode_networks(&networks, 20, &mut bytes).unwrap();
    assert_eq!(length, 19);
    assert_eq!(included, 1);
    assert!(truncated);
    assert_eq!(
        &bytes[..18],
        &[
            4, 16, 6, b's', b't', b'r', b'o', b'n', b'g', 3, b'-', b'3', b'0', 4, b'W', b'P', b'A',
            b'2'
        ]
    );
    assert_eq!(
        bytes[18],
        bytes[..18]
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
    );
    assert!(encode_networks(&networks, 14, &mut bytes).is_none());
    assert_eq!(
        encode_networks(&Networks::new(), 3, &mut bytes),
        Some((3, 0, false))
    );
    let (length, included, truncated) = encode_networks(&networks, 40, &mut bytes).unwrap();
    assert_eq!((length, included, truncated), (31, 2, false));
    assert_eq!(
        &bytes[..length],
        &[
            4, 28, 6, b's', b't', b'r', b'o', b'n', b'g', 3, b'-', b'3', b'0', 4, b'W', b'P', b'A',
            b'2', 4, b'w', b'e', b'a', b'k', 3, b'-', b'8', b'0', 2, b'N', b'O', 0x57
        ]
    );
}

#[test]
fn scan_response_uses_smaller_networks_when_stronger_ones_do_not_fit() {
    let mut networks = Networks::new();
    networks
        .push(Network {
            ssid: String::try_from("12345678901234567890123456789012").unwrap(),
            rssi: -30,
            authentication: "WPA2",
        })
        .unwrap();
    networks
        .push(Network {
            ssid: String::try_from("short").unwrap(),
            rssi: -50,
            authentication: "NO",
        })
        .unwrap();
    let mut bytes = [0; MAX_RPC_LEN];
    let (length, included, truncated) = encode_networks(&networks, 20, &mut bytes).unwrap();
    assert_eq!((length, included, truncated), (16, 1, true));
    assert_eq!(&bytes[..7], &[4, 13, 5, b's', b'h', b'o', b'r']);
    assert_eq!(&bytes[7..15], &[b't', 3, b'-', b'5', b'0', 2, b'N', b'O']);
    assert_eq!(
        bytes[15],
        bytes[..15]
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
    );
}

#[test]
fn config_rejects_nonrandom_address_and_overlong_name() {
    let config = Config {
        random_address: Address::random([0, 0, 0, 0, 0, 0xc0]),
        name: "1234567890123456789012",
        appearance: &appearance::power_device::GENERIC_POWER_DEVICE,
        authorization_timeout_ms: 60_000,
    };
    assert_eq!(validate_config(&config), Ok(()));
    let overlong = Config {
        name: "12345678901234567890123",
        ..config
    };
    assert_eq!(validate_config(&overlong), Err(InitError::NameTooLong));
    let public = Config {
        random_address: Address::new(AddrKind::PUBLIC, BdAddr::new([0; 6])),
        name: "relay",
        ..config
    };
    assert_eq!(validate_config(&public), Err(InitError::InvalidAddress));
}

#[test]
fn outcomes_only_apply_while_provisioning() {
    let mut provisioner = Provisioner::with_authorization_timeout_ms(100);
    provisioner.authorize(0);
    assert!(!apply_outcome(&mut provisioner, Ok(()), 1));
    assert_eq!(provisioner.state(1), State::Authorized);

    assert!(
        provisioner
            .receive(&[1, 4, 1, b'n', 1, b'p', 0xe5], 2)
            .unwrap()
            .is_some()
    );
    assert!(apply_outcome(
        &mut provisioner,
        Err(RpcError::UnableToConnect),
        3
    ));
    assert_eq!(provisioner.state(3), State::Authorized);
    assert!(!apply_outcome(&mut provisioner, Ok(()), 4));
    assert!(
        provisioner
            .receive(&[1, 4, 1, b'n', 1, b'p', 0xe5], 5)
            .unwrap()
            .is_some()
    );
    assert!(apply_outcome(&mut provisioner, Ok(()), 6));
    assert_eq!(provisioner.state(6), State::Provisioned);
}
