//! Why the relay last restarted. A panic leaves a `Crash` record in RTC memory, which survives
//! the restart; the next start turns it, together with what reset the chip, into a `Report` for
//! the log and Home Assistant. `scripts/decode_crash.py` decodes the backtrace on a PC.

use core::fmt::Write as _;

use crc::{CRC_32_ISO_HDLC, Crc};
use heapless::{String, Vec};
use serde::{Deserialize, Serialize};

use super::logbuf::{Level, Line};

/// Bytes of RTC memory for the record.
pub const RECORD_LEN: usize = 512;
/// Calls kept of a backtrace.
pub const FRAMES: usize = 10;
/// Longest state of the "Last restart" entity.
const SUMMARY_LEN: usize = 48;
const MAGIC: [u8; 4] = *b"CRSH";
const CHECKSUM: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

/// What a panic leaves behind.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crash<'a> {
    /// The version of the crashed firmware.
    pub version: &'a str,
    /// The start of the SHA-256 of its ELF file.
    pub build: [u8; 8],
    /// Panics since power-on, this one included.
    pub count: u32,
    /// Whether the next start still has to attribute its restart to this panic.
    pub pending: bool,
    pub file: &'a str,
    pub line: u32,
    pub message: &'a str,
    /// Addresses of the calls, ending at the first zero.
    pub backtrace: [u32; FRAMES],
}

/// What reset the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reset {
    PowerOn,
    Brownout,
    Watchdog,
    Software,
    Usb,
    Other,
}

impl Reset {
    fn name(self) -> &'static str {
        match self {
            Self::PowerOn => "power on",
            Self::Brownout => "brownout",
            Self::Watchdog => "watchdog",
            Self::Software => "software restart",
            Self::Usb => "reset over USB",
            Self::Other => "unknown reset",
        }
    }
}

/// What the relay tells about its last restart.
pub struct Report {
    /// The state of the "Last restart" entity.
    pub summary: String<SUMMARY_LEN>,
    /// The last crash since power-on, for the log; empty if there was none.
    pub details: Vec<Line, 3>,
}

/// Writes the record. Returns whether it fits.
pub fn encode(crash: &Crash<'_>, store: &mut [u8; RECORD_LEN]) -> bool {
    // Magic, length, record, checksum.
    let Ok(length) =
        postcard::to_slice(crash, &mut store[6..RECORD_LEN - 4]).map(|used| used.len())
    else {
        return false;
    };
    let checksum = CHECKSUM.checksum(&store[6..6 + length]).to_le_bytes();
    store[..4].copy_from_slice(&MAGIC);
    store[4..6].copy_from_slice(&(length as u16).to_le_bytes());
    store[6 + length..10 + length].copy_from_slice(&checksum);
    true
}

/// Reads an intact record; memory holds noise or zeros otherwise.
pub fn decode(store: &[u8; RECORD_LEN]) -> Option<Crash<'_>> {
    if store[..4] != MAGIC {
        return None;
    }
    let length = usize::from(u16::from_le_bytes([store[4], store[5]]));
    let record = store.get(6..6 + length)?;
    if store.get(6 + length..10 + length)? != CHECKSUM.checksum(record).to_le_bytes() {
        return None;
    }
    postcard::from_bytes(record).ok()
}

/// The build identifier as `scripts/decode_crash.py` reads it.
pub fn hex(build: [u8; 8]) -> impl core::fmt::Display {
    core::fmt::from_fn(move |f| build.iter().try_for_each(|byte| write!(f, "{byte:02x}")))
}

pub fn report(reset: Reset, crash: Option<&Crash<'_>>) -> Report {
    let mut summary = String::new();
    match crash {
        Some(crash) if crash.pending => summarize(crash, &mut summary),
        // Cannot fail: every name is short.
        _ => _ = summary.push_str(reset.name()),
    }
    Report {
        summary,
        details: crash.map(describe).unwrap_or_default(),
    }
}

/// Where it crashed, in the length of an entity state.
fn summarize(crash: &Crash<'_>, summary: &mut String<SUMMARY_LEN>) {
    let mut count = String::<16>::new();
    if crash.count > 1 {
        let _ = write!(count, " (#{})", crash.count);
    }
    // A CPU exception panics inside the HAL, so only its address tells where it happened.
    let exception = crash
        .message
        .split_once("mepc=0x")
        .and_then(|(_, rest)| rest.get(..8));
    if let Some(address) = exception {
        let _ = write!(summary, "exception at 0x{address}");
    } else {
        let mut line = String::<12>::new();
        let _ = write!(line, ":{}", crash.line);
        let room = SUMMARY_LEN - "panic ".len() - line.len() - count.len();
        let _ = write!(summary, "panic {}{line}", tail(crash.file, room));
    }
    let _ = summary.push_str(&count);
}

/// The end of a path that fits `room` bytes, starting with a whole component if possible.
fn tail(path: &str, room: usize) -> &str {
    if path.len() <= room {
        return path;
    }
    let mut start = path.len() - room;
    while !path.is_char_boundary(start) {
        start += 1;
    }
    let tail = &path[start..];
    tail.find(['/', '\\'])
        .map_or(tail, |separator| &tail[separator + 1..])
}

fn describe(crash: &Crash<'_>) -> Vec<Line, 3> {
    let addresses = core::fmt::from_fn(|f| {
        crash
            .backtrace
            .iter()
            .take_while(|address| **address != 0)
            .try_for_each(|address| write!(f, " 0x{address:08x}"))
    });
    [
        Line::new(
            Level::Error,
            format_args!(
                "Last crash: #{} since power-on, version {}, build {}, at {}:{}",
                crash.count,
                crash.version,
                hex(crash.build),
                crash.file,
                crash.line
            ),
        ),
        Line::new(
            Level::Error,
            format_args!("Last crash message: {}", crash.message),
        ),
        Line::new(
            Level::Error,
            format_args!("Last crash backtrace:{addresses}"),
        ),
    ]
    .into_iter()
    .collect()
}

#[cfg(target_arch = "riscv32")]
pub use firmware::{record_and_restart, take_report};

#[cfg(target_arch = "riscv32")]
mod firmware {
    use core::{
        panic::PanicInfo,
        sync::atomic::{AtomicBool, Ordering},
    };

    use esp_hal::{delay::Delay, rtc_cntl::SocResetReason, system};

    use super::*;

    /// Longest file path recorded, so that the log line with it stays whole; a longer one keeps
    /// its end.
    const FILE_LEN: usize = 64;

    #[esp_hal::ram(unstable(rtc_fast, persistent))]
    static mut STORE: [u8; RECORD_LEN] = [0; RECORD_LEN];

    fn load() -> [u8; RECORD_LEN] {
        // SAFETY: the chip has one core, and the array is only ever copied as a whole.
        unsafe { (&raw const STORE).read_volatile() }
    }

    fn save(crash: &Crash<'_>) {
        let mut store = [0; RECORD_LEN];
        if encode(crash, &mut store) {
            // SAFETY: as in `load`.
            unsafe { (&raw mut STORE).write_volatile(store) }
        }
    }

    /// For the panic handler: records the crash, prints it in the form `espflash monitor`
    /// decodes and restarts. The pause keeps a crash during startup from becoming a tight
    /// reboot loop.
    pub fn record_and_restart(info: &PanicInfo<'_>, version: &str, build: [u8; 8]) -> ! {
        static PANICKING: AtomicBool = AtomicBool::new(false);
        // A panic while recording one restarts at once.
        if !PANICKING.swap(true, Ordering::SeqCst) {
            let mut backtrace = [0; FRAMES];
            let frames = esp_backtrace::Backtrace::capture();
            for (address, frame) in backtrace.iter_mut().zip(frames.frames()) {
                *address = frame.program_counter() as u32;
            }
            let message = Line::new(Level::Error, format_args!("{}", info.message()));
            let message: String<{ crate::platform::logbuf::LINE_CAPACITY }> = message
                .text
                .chars()
                .map(|c| if c == '\n' { ' ' } else { c })
                .collect();
            let (path, line) = info
                .location()
                .map_or(("unknown", 0), |at| (at.file(), at.line()));
            let mut file = String::<FILE_LEN>::new();
            for c in tail(path, FILE_LEN).chars() {
                let _ = file.push(if c == '\\' { '/' } else { c });
            }
            let count = decode(&load()).map_or(0, |crash| crash.count);
            save(&Crash {
                version,
                build,
                count: count.saturating_add(1),
                pending: true,
                file: &file,
                line,
                message: &message,
                backtrace,
            });
            esp_println::println!("\n====================== PANIC ======================");
            esp_println::println!("{info}\n\nBacktrace:\n");
            for address in backtrace.iter().take_while(|address| **address != 0) {
                esp_println::println!("0x{address:x}");
            }
            Delay::new().delay_millis(2_000);
        }
        system::software_reset()
    }

    /// Reads what the last run left behind; call once per start.
    pub fn take_report() -> Report {
        use SocResetReason as Soc;
        let reset = match system::reset_reason() {
            Some(Soc::ChipPowerOn) => Reset::PowerOn,
            Some(Soc::SysBrownOut) => Reset::Brownout,
            Some(
                Soc::CoreMwdt0
                | Soc::CoreMwdt1
                | Soc::CoreRtcWdt
                | Soc::Cpu0Mwdt0
                | Soc::Cpu0Mwdt1
                | Soc::Cpu0RtcWdt
                | Soc::SysRtcWdt
                | Soc::SysSuperWdt,
            ) => Reset::Watchdog,
            Some(Soc::CoreSw | Soc::Cpu0Sw) => Reset::Software,
            Some(Soc::CoreUsbUart | Soc::CoreUsbJtag) => Reset::Usb,
            _ => Reset::Other,
        };
        let store = load();
        let crash = decode(&store);
        let report = report(reset, crash.as_ref());
        if let Some(crash) = crash
            && crash.pending
        {
            save(&Crash {
                pending: false,
                ..crash
            });
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crash() -> Crash<'static> {
        let mut backtrace = [0; FRAMES];
        backtrace[..2].copy_from_slice(&[0x4200_1234, 0x4200_5678]);
        Crash {
            version: "1.0.0",
            build: [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            count: 2,
            pending: true,
            file: "src/services/rf/service.rs",
            line: 123,
            message: "boom",
            backtrace,
        }
    }

    #[test]
    fn only_an_intact_record_is_read() {
        let mut store = [0; RECORD_LEN];
        assert_eq!(decode(&store), None);
        assert!(encode(&crash(), &mut store));
        assert_eq!(decode(&store), Some(crash()));
        store[10] ^= 1;
        assert_eq!(decode(&store), None);
    }

    #[test]
    fn the_report_names_a_new_crash_and_afterwards_the_reset() {
        let new = report(Reset::Software, Some(&crash()));
        assert_eq!(new.summary, "panic src/services/rf/service.rs:123 (#2)");
        assert!(
            new.details[0]
                .text
                .contains("version 1.0.0, build 0123456789abcdef")
        );
        assert_eq!(
            new.details[2].text,
            "Last crash backtrace: 0x42001234 0x42005678"
        );

        let told = Crash {
            pending: false,
            ..crash()
        };
        let later = report(Reset::Watchdog, Some(&told));
        assert_eq!(later.summary, "watchdog");
        assert_eq!(later.details.len(), 3);

        assert!(report(Reset::PowerOn, None).details.is_empty());
    }

    #[test]
    fn long_paths_and_exceptions_fit_the_entity() {
        let dependency = Crash {
            count: 1,
            file: "C:/Users/someone/.cargo/registry/src/index.crates.io-1949cf8c/heapless-0.9.1/src/vec.rs",
            line: 7,
            ..crash()
        };
        assert_eq!(
            report(Reset::Software, Some(&dependency)).summary,
            "panic heapless-0.9.1/src/vec.rs:7"
        );
        let exception = Crash {
            count: 1,
            message: "[ProCpu] Exception 'Load access fault (5)' mepc=0x42012345, mtval=0x0",
            ..crash()
        };
        assert_eq!(
            report(Reset::Software, Some(&exception)).summary,
            "exception at 0x42012345"
        );
    }
}
