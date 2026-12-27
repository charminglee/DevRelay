use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::Serialize;

const SERVICE: &str = "_devrelay._tcp.local.";

pub struct Announcement {
    daemon: ServiceDaemon,
    name:   String,
}

impl Drop for Announcement {
    fn drop(&mut self) {

        let _ = self.daemon.unregister(&self.name);

        let _ = self.daemon.shutdown();
    }
}

pub fn announce(port: u16, id: &str) -> Result<Announcement> {

    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "DevRelayNode".into());

    let name = format!("devrelay-{}", &id[..16]);

    let info = ServiceInfo::new(
        SERVICE,
        &name,
        &format!("{name}.local."),
        "",
        port,
        &[("id", id), ("name", host.as_str()), ("version", relay_core::VERSION)][..],
    )?
    .enable_addr_auto();

    let daemon = ServiceDaemon::new()?;

    let name = info.get_fullname().to_owned();

    daemon.register(info)?;

    Ok(Announcement { daemon, name })
}

#[derive(Serialize)]

pub struct Candidate {
    pub name:        String,
    pub version:     String,
    pub fingerprint: String,
    pub addresses:   Vec<String>,
}

pub async fn browse(wait: Duration) -> Result<Vec<Candidate>> {

    let daemon = ServiceDaemon::new()?;

    let rx = daemon.browse(SERVICE)?;

    let mut found = BTreeMap::new();

    let _ = tokio::time::timeout(wait, async {

        while let Ok(event) = rx.recv_async().await {

            if let ServiceEvent::ServiceResolved(info) = event {

                let Some(id) = info.get_property_val_str("id") else {

                    continue;
                };

                if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {

                    continue;
                }

                let device = found.entry(id.to_string()).or_insert_with(|| Candidate {
                    name:        info.get_property_val_str("name").unwrap_or_default().into(),
                    fingerprint: id.to_owned(),
                    version:     info.get_property_val_str("version").unwrap_or_default().to_owned(),
                    addresses:   Vec::new(),
                });

                for addr in info.get_addresses_v4() {

                    device.addresses.push(format!("{addr}:{}", info.get_port()));
                }

                device.addresses.sort();

                device.addresses.dedup();
            }
        }
    })
    .await;

    let _ = daemon.stop_browse(SERVICE);

    let _ = daemon.shutdown();

    Ok(found.into_values().collect())
}
