use serde::{de, Deserialize, Deserializer, Serialize};

const DEFAULT_SIZE_MB: u32 = 5;
const DEFAULT_FILE_COUNT: u32 = 3;

/// Only the file policy is persisted. The runtime level always starts at Off.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
// The dynamic filter compares these in order of increasing verbosity.
#[repr(u8)]
pub enum LogLevel {
    #[default]
    Off,
    Error,
    Warn,
    Info,
    Debug,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileSettings {
    #[serde(deserialize_with = "size")]
    pub(crate) log_max_size_mb: u32,
    #[serde(deserialize_with = "count")]
    pub(crate) log_max_files: u32,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self {
            log_max_size_mb: DEFAULT_SIZE_MB,
            log_max_files: DEFAULT_FILE_COUNT,
        }
    }
}

const SIZE: std::ops::RangeInclusive<u32> = 1..=1024;
const COUNT: std::ops::RangeInclusive<u32> = 1..=100;

fn size<'de, D: Deserializer<'de>>(value: D) -> Result<u32, D::Error> {
    let n = u32::deserialize(value)?;
    SIZE.contains(&n)
        .then_some(n)
        .ok_or_else(|| de::Error::custom("日志文件大小应为 1–1024 MB"))
}

fn count<'de, D: Deserializer<'de>>(value: D) -> Result<u32, D::Error> {
    let n = u32::deserialize(value)?;
    COUNT
        .contains(&n)
        .then_some(n)
        .ok_or_else(|| de::Error::custom("保留日志文件数应为 1–100"))
}

impl FileSettings {
    /// A malformed on-disk field must not prevent startup or reset the other field.
    pub fn from_storage(size: Option<u32>, count: Option<u32>) -> Self {
        let defaults = Self::default();
        Self {
            log_max_size_mb: size
                .filter(|n| SIZE.contains(n))
                .unwrap_or(defaults.log_max_size_mb),
            log_max_files: count
                .filter(|n| COUNT.contains(n))
                .unwrap_or(defaults.log_max_files),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogSettings {
    pub log_level: LogLevel,
    #[serde(flatten)]
    pub files: FileSettings,
}
