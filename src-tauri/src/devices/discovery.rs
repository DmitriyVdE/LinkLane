//! Finding other LinkLanes on the local network with mDNS, and announcing
//! this one. Only local-network adapters take part (see `net`), including
//! ones that appear later; VPN tunnels never do.

use std::collections::HashMap;
use std::sync::Arc;

use mdns_sd::{IfKind, IfPredicate, ServiceDaemon, ServiceEvent, ServiceInfo};

use super::net::is_lan_interface;
use super::{Peer, Service};

const SERVICE_TYPE: &str = "_linklane._tcp.local.";

pub struct Discovery {
    daemon: ServiceDaemon,
    fullname: Option<String>,
    port: u16,
}

impl Discovery {
    /// Starts announcing this device on `port` and listening for others.
    pub fn start(service: &Arc<Service>, port: u16) -> Result<Discovery, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        daemon.disable_interface(IfKind::Predicate(IfPredicate::new(|intf| !is_lan_interface(intf))))?;

        let mut discovery = Discovery {
            daemon,
            fullname: None,
            port,
        };
        discovery.announce(service.my_id(), &service.name())?;

        let events = discovery.daemon.browse(SERVICE_TYPE)?;
        let service = Arc::downgrade(service);
        std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                let Some(service) = service.upgrade() else {
                    break;
                };
                match event {
                    ServiceEvent::ServiceResolved(found) => {
                        let Some(id) = found.get_property_val_str("id") else {
                            continue;
                        };
                        if id == service.my_id() {
                            continue;
                        }
                        let name = found.get_property_val_str("name").unwrap_or(id).to_string();
                        let mut addrs: Vec<_> = found.get_addresses_v4().into_iter().collect();
                        addrs.sort();
                        service.set_peer(
                            found.fullname.clone(),
                            Peer {
                                id: id.to_string(),
                                name,
                                addrs,
                                port: found.port,
                            },
                        );
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => service.remove_peer(&fullname),
                    _ => {}
                }
            }
        });

        Ok(discovery)
    }

    /// Announces this device on another port.
    pub fn set_port(&mut self, port: u16, id: &str, name: &str) -> Result<(), mdns_sd::Error> {
        self.port = port;
        self.announce(id, name)
    }

    /// (Re)announces this device, e.g. after a rename.
    pub fn announce(&mut self, id: &str, name: &str) -> Result<(), mdns_sd::Error> {
        if let Some(old) = self.fullname.take() {
            self.daemon.unregister(&old).ok();
        }
        let short = &id[..16];
        let properties = HashMap::from([
            ("id".to_string(), id.to_string()),
            ("name".to_string(), name.to_string()),
            ("v".to_string(), super::wire::VERSION.to_string()),
        ]);
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            short,
            &format!("linklane-{short}.local."),
            "",
            self.port,
            properties,
        )?
        .enable_addr_auto();
        self.fullname = Some(info.get_fullname().to_string());
        self.daemon.register(info)
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if let Some(fullname) = &self.fullname {
            self.daemon.unregister(fullname).ok();
        }
        self.daemon.shutdown().ok();
    }
}
