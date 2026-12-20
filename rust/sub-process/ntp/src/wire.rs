//! Fixed NTP header. Extension fields do not participate in the time response.
use crate::Config;
use std::ops::Range;

pub const HEADER_BYTES: usize = 48;
pub const CLIENT: u8 = 3;
const SERVER: u8 = 4;
const LEAP_SHIFT: u8 = 6;
const VERSION_SHIFT: u8 = 3;
const VERSION_MASK: u8 = 0b111;
const MODE_MASK: u8 = 0b111;
const CONTROL: usize = 0;
const STRATUM: usize = 1;
const POLL: usize = 2;
const PRECISION: usize = 3;
const ROOT_DELAY: Range<usize> = 4..8;
const ROOT_DISPERSION: Range<usize> = 8..12;
pub const REFERENCE_ID: Range<usize> = 12..16;
const REFERENCE: Range<usize> = 16..24;
const ORIGINATE: Range<usize> = 24..32;
const RECEIVE: Range<usize> = 32..40;
const TRANSMIT: Range<usize> = 40..HEADER_BYTES;
const CURRENT_VERSION: u8 = 4;
const NTP_EPOCH_SECONDS: i64 = 2_208_988_800;
const MILLIS_PER_SECOND: i64 = 1_000;
const MICROS_PER_SECOND: i64 = 1_000_000;
const FRACTION_BITS: u32 = u32::BITS;
const SHORT_SCALE: f64 = (1 << u16::BITS) as f64;
const MODE_NAMES: [&str; 8] = [
    "Reserved",
    "Sym Active",
    "Sym Passive",
    "Client",
    "Server",
    "Broadcast",
    "Control",
    "Private",
];

fn timestamp(micros: i64) -> [u8; 8] {
    let seconds = micros.div_euclid(MICROS_PER_SECOND) + NTP_EPOCH_SECONDS;
    let fraction = (micros.rem_euclid(MICROS_PER_SECOND) << FRACTION_BITS) / MICROS_PER_SECOND;
    ((seconds << FRACTION_BITS) | fraction).to_be_bytes()
}

fn short(ms: f64) -> [u8; 4] {
    ((ms * SHORT_SCALE / MILLIS_PER_SECOND as f64).round() as u32).to_be_bytes()
}

pub struct Request {
    pub leap: u8,
    pub version: u8,
    pub mode: u8,
    poll: u8,
    transmit: [u8; 8],
}

impl Request {
    pub fn parse(packet: &[u8]) -> Option<Self> {
        let transmit = packet.get(TRANSMIT)?.try_into().ok()?;
        let flags = packet[CONTROL];
        Some(Self {
            leap: flags >> LEAP_SHIFT,
            version: (flags >> VERSION_SHIFT) & VERSION_MASK,
            mode: flags & MODE_MASK,
            poll: packet[POLL],
            transmit,
        })
    }

    pub fn mode_name(&self) -> &'static str {
        MODE_NAMES[self.mode as usize]
    }

    pub fn client_time(&self, now_ms: i64) -> Option<i64> {
        let value = u64::from_be_bytes(self.transmit);
        if value == 0 {
            return None;
        }
        // Unfold the 32-bit seconds field into the era nearest the receiver clock.
        let now = now_ms.div_euclid(MILLIS_PER_SECOND);
        let seconds = (value >> FRACTION_BITS) as u32;
        let offset = seconds.wrapping_sub((now + NTP_EPOCH_SECONDS) as u32) as i32;
        let fraction = i64::from(value as u32);
        let millis = (fraction * MILLIS_PER_SECOND + (1 << (FRACTION_BITS - 1))) >> FRACTION_BITS;
        Some((now + i64::from(offset)) * MILLIS_PER_SECOND + millis)
    }

    pub fn response_version(&self) -> u8 {
        match self.version {
            1..=CURRENT_VERSION => self.version,
            _ => CURRENT_VERSION,
        }
    }

    pub fn reply(&self, config: &Config, received_us: i64, sent_us: i64) -> [u8; HEADER_BYTES] {
        let mut response = [0; HEADER_BYTES];
        response[CONTROL] = self.response_version() << VERSION_SHIFT | SERVER;
        response[STRATUM] = config.stratum;
        response[POLL] = self.poll;
        response[PRECISION] = crate::CLOCK_PRECISION as u8;
        response[ROOT_DELAY].copy_from_slice(&short(config.root_delay_ms));
        response[ROOT_DISPERSION].copy_from_slice(&short(config.root_dispersion_ms));
        let id = config.reference_id.as_bytes();
        response[REFERENCE_ID][..id.len()].copy_from_slice(id);
        response[REFERENCE].copy_from_slice(&timestamp(received_us));
        response[ORIGINATE].copy_from_slice(&self.transmit);
        response[RECEIVE].copy_from_slice(&timestamp(received_us));
        response[TRANSMIT].copy_from_slice(&timestamp(sent_us));
        response
    }
}
