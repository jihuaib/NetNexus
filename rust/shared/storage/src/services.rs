//! A revision and its credential changes must be committed by one atomic rename.
use crate::{Secrets, Store};
use anyhow::Result;
use serde::{de::DeserializeOwned, Serialize};

#[derive(Clone, Copy)]
pub enum ServiceFile {
    Dhcp,
    Ntp,
    Radius,
    Hwtacacs,
    Snmp,
    Rpki,
}

impl ServiceFile {
    fn name(self) -> &'static str {
        match self {
            Self::Dhcp => "dhcp.json",
            Self::Ntp => "ntp.json",
            Self::Radius => "radius.enc",
            Self::Hwtacacs => "hwtacacs.enc",
            Self::Snmp => "snmp.enc",
            Self::Rpki => "rpki.json",
        }
    }

    pub fn encrypted(self) -> bool {
        matches!(self, Self::Radius | Self::Hwtacacs | Self::Snmp)
    }
}

impl Store {
    pub fn load_service<T: Default + DeserializeOwned>(&self, file: ServiceFile) -> Result<T> {
        if file.encrypted() {
            return Ok(Secrets::new(self.directory())
                .read(file.name())?
                .unwrap_or_default());
        }
        self.read_settings(file.name())
    }

    pub fn save_service(&self, file: ServiceFile, data: &impl Serialize) -> Result<()> {
        if file.encrypted() {
            return Secrets::new(self.directory()).write(file.name(), data);
        }
        self.write(
            &self.directory.join(file.name()),
            &serde_json::to_vec_pretty(data)?,
        )
    }
}
