use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, ensure};
use relay_core::storage;
use relay_windows::security::dpapi;
use ring::digest::{SHA256, digest};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]

pub struct Device {
    pub address:     String,
    pub fingerprint: String,
}

pub type Devices = BTreeMap<String, Device>;

pub struct Identity {
    pub cert: CertificateDer<'static>,
    key:      Vec<u8>,
}

pub fn fingerprint(cert: &[u8]) -> String {

    digest(&SHA256, cert)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

impl Identity {
    pub fn load(home: &Path) -> Result<Arc<Self>> {

        let file = home.join("identity.bin");

        if !file.try_exists()? {

            let pair = rcgen::generate_simple_self_signed(["devrelay.local".to_owned()])?;

            let data = KeyData {
                cert: pair.cert.der().to_vec(),
                key:  pair.signing_key.serialize_der(),
            };

            let encrypted = dpapi(&serde_json::to_vec(&data)?, true)?;

            storage::write_bytes(&file, &encrypted)?;
        }

        let data: KeyData = serde_json::from_slice(&dpapi(&std::fs::read(&file)?, false)?)?;

        ensure!(!data.key.is_empty() && !data.cert.is_empty(), "无效设备身份");

        Ok(Arc::new(Self {
            cert: data.cert.into(),
            key:  data.key,
        }))
    }

    pub fn id(&self) -> String {

        fingerprint(&self.cert)
    }

    pub fn private_key(&self) -> PrivateKeyDer<'static> {

        PrivatePkcs8KeyDer::from(self.key.clone()).into()
    }
}

#[derive(Serialize, Deserialize)]

struct KeyData {
    cert: Vec<u8>,
    key:  Vec<u8>,
}
