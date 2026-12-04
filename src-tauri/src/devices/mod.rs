//! Linked devices: send a link to LinkLane on another computer on the local
//! network, where its picker opens. Kept in its own module so the fork stays
//! easy to rebase on upstream.

mod discovery;
mod identity;
mod net;
mod pairing;
mod wire;

pub mod commands;

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use discovery::Discovery;
use identity::{Identity, Store};
use wire::{recv, send, Msg};

/// Default listening port. The user can pick another one; when the chosen
/// port is taken, a free one is used (others find it through mDNS anyway).
pub const DEFAULT_PORT: u16 = 47821;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a shown code waits for the other device.
const CODE_TIMEOUT: Duration = Duration::from_secs(120);
/// Longest device name, in bytes. mDNS carries it in a TXT entry of at most
/// 255 bytes (with `name=`), so this leaves plenty of room.
const MAX_NAME_BYTES: usize = 100;

/// What the device service needs from the app.
pub trait Hooks: Send + Sync + 'static {
    /// A linked device sent a link.
    fn open_link(&self, url: &str);
    /// Another device wants to link: show this code.
    fn show_code(&self, from: &str, code: &str);
    /// The code is no longer needed (linked, wrong code or timed out).
    fn code_done(&self);
    /// The list of devices changed.
    fn changed(&self);
}

/// Another LinkLane found on the network.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub addrs: Vec<Ipv4Addr>,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub online: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DevicesView {
    pub id: String,
    pub name: String,
    /// The port chosen in Preferences (or the default).
    pub port: u16,
    /// The port actually listened on; differs when the chosen one was taken.
    pub listening_port: Option<u16>,
    pub linked: Vec<DeviceView>,
    pub nearby: Vec<DeviceView>,
}

type Tls = tokio_rustls::TlsStream<TcpStream>;

/// A link being made from this side: connected, waiting for the code.
struct Outgoing {
    peer_id: String,
    peer_name: String,
    stream: Tls,
}

pub struct Service {
    me: Identity,
    dir: PathBuf,
    store: Mutex<Store>,
    /// Found devices by mDNS full name (a device on two adapters is one name).
    peers: Mutex<HashMap<String, Peer>>,
    hooks: Arc<dyn Hooks>,
    connector: TlsConnector,
    acceptor: TlsAcceptor,
    showing_code: Mutex<bool>,
    outgoing: tokio::sync::Mutex<Option<Outgoing>>,
    discovery: Mutex<Option<Discovery>>,
    listener: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    listening_port: Mutex<Option<u16>>,
    /// Tests: accept 127.0.0.1 (normal use refuses it) and stay off mDNS.
    testing: bool,
}

impl Service {
    pub fn new(dir: PathBuf, hooks: Arc<dyn Hooks>) -> io::Result<Arc<Service>> {
        Self::build(dir, hooks, false)
    }

    fn build(dir: PathBuf, hooks: Arc<dyn Hooks>, testing: bool) -> io::Result<Arc<Service>> {
        let me = identity::load_or_create(&dir)?;
        let connector = TlsConnector::from(wire::client_config(&me).map_err(io::Error::other)?);
        let acceptor = TlsAcceptor::from(wire::server_config(&me).map_err(io::Error::other)?);
        Ok(Arc::new(Service {
            store: Mutex::new(Store::load(&dir)),
            me,
            dir,
            peers: Mutex::new(HashMap::new()),
            hooks,
            connector,
            acceptor,
            showing_code: Mutex::new(false),
            outgoing: tokio::sync::Mutex::new(None),
            discovery: Mutex::new(None),
            listener: Mutex::new(None),
            listening_port: Mutex::new(None),
            testing,
        }))
    }

    /// Starts listening and announcing. Runs on Tauri's async runtime.
    pub fn start(self: &Arc<Self>) {
        self.listen();
    }

    /// The port chosen in Preferences, or the default.
    pub fn port(&self) -> u16 {
        self.store.lock().unwrap().port.unwrap_or(DEFAULT_PORT)
    }

    /// Uses `port` from now on (`None`: the default), and listens on it.
    pub fn set_port(self: &Arc<Self>, port: Option<u16>) -> Result<(), String> {
        if port.is_some_and(|p| p < 1024) {
            return Err("Pick a port from 1024 to 65535.".into());
        }
        let port = port.filter(|p| *p != DEFAULT_PORT);
        {
            let mut store = self.store.lock().unwrap();
            if store.port == port {
                return Ok(());
            }
            store.port = port;
            self.save(&store)?;
        }
        self.listen();
        Ok(())
    }

    /// (Re)starts the listener on the chosen port and announces it.
    fn listen(self: &Arc<Self>) {
        if let Some(old) = self.listener.lock().unwrap().take() {
            old.abort();
        }
        let service = self.clone();
        let task = tauri::async_runtime::spawn(async move {
            let wanted = service.port();
            let listener = match TcpListener::bind((Ipv4Addr::UNSPECIFIED, wanted)).await {
                Ok(l) => l,
                Err(e) => {
                    log::warn!("devices: port {wanted} unavailable ({e}), using a free one");
                    match TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
                        Ok(l) => l,
                        Err(e) => {
                            log::warn!("devices: can't listen: {e}");
                            *service.listening_port.lock().unwrap() = None;
                            service.hooks.changed();
                            return;
                        }
                    }
                }
            };
            let port = listener.local_addr().map(|a| a.port()).unwrap_or(wanted);
            log::info!("devices: listening on port {port}");
            *service.listening_port.lock().unwrap() = Some(port);
            {
                let mut discovery = service.discovery.lock().unwrap();
                match discovery.as_mut() {
                    Some(d) => {
                        if let Err(e) = d.set_port(port, &service.me.id, &service.name()) {
                            log::warn!("devices: mDNS announce failed: {e}");
                        }
                    }
                    None if service.testing => {}
                    None => match Discovery::start(&service, port) {
                        Ok(d) => *discovery = Some(d),
                        Err(e) => log::warn!("devices: mDNS unavailable: {e}"),
                    },
                }
            }
            service.hooks.changed();
            service.serve(listener).await;
        });
        *self.listener.lock().unwrap() = Some(task);
    }

    pub fn my_id(&self) -> &str {
        &self.me.id
    }

    /// This device's name as others see it.
    pub fn name(&self) -> String {
        let chosen = self.store.lock().unwrap().name.clone();
        let name = clean_name(&chosen.unwrap_or_else(crate::platform::computer_name));
        if name.is_empty() {
            "LinkLane".into()
        } else {
            name
        }
    }

    pub fn set_name(&self, name: &str) -> Result<(), String> {
        let name = clean_name(name);
        {
            let mut store = self.store.lock().unwrap();
            store.name = (!name.is_empty()).then_some(name);
            self.save(&store)?;
        }
        if let Some(d) = self.discovery.lock().unwrap().as_mut() {
            d.announce(&self.me.id, &self.name()).ok();
        }
        self.hooks.changed();
        Ok(())
    }

    /// Writes `devices.json`. A failure is logged and comes back as a message
    /// for the user.
    fn save(&self, store: &Store) -> Result<(), String> {
        store.save(&self.dir).map_err(|e| {
            log::warn!("devices: can't save {}: {e}", self.dir.display());
            format!("Couldn't save the linked devices ({e}).")
        })
    }

    pub fn view(&self) -> DevicesView {
        let store = self.store.lock().unwrap().clone();
        let peers = self.peers.lock().unwrap();
        let online = |id: &str| peers.values().any(|p| p.id == id);

        let linked = store
            .linked
            .iter()
            .map(|d| DeviceView {
                id: d.id.clone(),
                name: d.name.clone(),
                online: online(&d.id),
            })
            .collect();

        let mut nearby: Vec<DeviceView> = Vec::new();
        for peer in peers.values() {
            if !store.is_linked(&peer.id) && !nearby.iter().any(|d| d.id == peer.id) {
                nearby.push(DeviceView {
                    id: peer.id.clone(),
                    name: peer.name.clone(),
                    online: true,
                });
            }
        }
        nearby.sort_by(|a, b| a.name.cmp(&b.name));

        DevicesView {
            id: self.me.id.clone(),
            name: self.name(),
            port: store.port.unwrap_or(DEFAULT_PORT),
            listening_port: *self.listening_port.lock().unwrap(),
            linked,
            nearby,
        }
    }

    pub(crate) fn set_peer(&self, key: String, peer: Peer) {
        {
            // Keep a linked device's name current.
            let mut store = self.store.lock().unwrap();
            if store.linked.iter().any(|d| d.id == peer.id && d.name != peer.name) {
                store.link(&peer.id, &peer.name);
                self.save(&store).ok();
            }
        }
        let changed = self.peers.lock().unwrap().insert(key, peer.clone()) != Some(peer);
        if changed {
            self.hooks.changed();
        }
    }

    pub(crate) fn remove_peer(&self, key: &str) {
        if self.peers.lock().unwrap().remove(key).is_some() {
            self.hooks.changed();
        }
    }

    fn peer(&self, id: &str) -> Option<Peer> {
        self.peers.lock().unwrap().values().find(|p| p.id == id).cloned()
    }

    // ---- Outgoing ----

    /// Connects to the device `id` over the best adapter and says hello.
    async fn connect(&self, id: &str) -> Result<Tls, String> {
        let peer = self.peer(id).ok_or("That device isn't online.")?;
        let plan = net::dial_plan(&peer.addrs, &net::lan_addrs());
        let mut last_error = String::from("No address to reach it on.");

        for (ip, via) in plan {
            let addr = SocketAddrV4::new(ip, peer.port);
            let tcp = match net::connect(addr, via.as_ref(), CONNECT_TIMEOUT).await {
                Ok(tcp) => tcp,
                Err(e) => {
                    log::debug!("devices: {addr} via {:?}: {e}", via.map(|v| v.name));
                    last_error = format!("Couldn't reach it ({e}).");
                    continue;
                }
            };
            let tls = match timeout(STEP_TIMEOUT, self.connector.connect(wire::server_name(), tcp)).await {
                Ok(Ok(tls)) => tls,
                Ok(Err(e)) => {
                    last_error = format!("Secure connection failed ({e}).");
                    continue;
                }
                Err(_) => {
                    last_error = "Secure connection timed out.".into();
                    continue;
                }
            };
            if wire::peer_id(tls.get_ref().1.peer_certificates()).as_deref() != Some(id) {
                last_error = "Another device answered at its address.".into();
                continue;
            }
            let mut tls = Tls::from(tls);
            send(&mut tls, &Msg::Hello { v: wire::VERSION, name: self.name() })
                .await
                .map_err(|e| e.to_string())?;
            return Ok(tls);
        }
        Err(last_error)
    }

    /// Sends `url` to the linked device `id`, whose picker then opens.
    pub async fn send_link(&self, id: &str, url: &str) -> Result<(), String> {
        let Some(url) = web_url(url) else {
            return Err("Only web links can be sent.".into());
        };
        // The message around the link takes a few dozen bytes more.
        if url.as_str().len() > wire::MAX_LEN - 1024 {
            return Err("This link is too long to send to another device (over 63 KB).".into());
        }
        if !self.store.lock().unwrap().is_linked(id) {
            return Err("That device isn't linked.".into());
        }
        let mut tls = self.connect(id).await?;
        send(&mut tls, &Msg::OpenLink { url: url.as_str().to_string() })
            .await
            .map_err(|e| e.to_string())?;
        answer(&mut tls).await
    }

    /// Asks the device `id` to link. It shows a code, which goes to `finish_link`.
    pub async fn start_link(&self, id: &str) -> Result<(), String> {
        let peer = self.peer(id).ok_or("That device isn't online.")?;
        let mut outgoing = self.outgoing.lock().await;
        *outgoing = None;
        let mut tls = self.connect(id).await?;
        send(&mut tls, &Msg::PairStart).await.map_err(|e| e.to_string())?;
        match timeout(STEP_TIMEOUT, recv(&mut tls)).await {
            Ok(Ok(Msg::PairCodeShown)) => {
                *outgoing = Some(Outgoing {
                    peer_id: peer.id,
                    peer_name: peer.name,
                    stream: tls,
                });
                Ok(())
            }
            Ok(Ok(Msg::Error { message })) => Err(message),
            Ok(Ok(_)) => Err("Unexpected answer.".into()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("No answer.".into()),
        }
    }

    /// Links with the device from `start_link` using the code it showed.
    pub async fn finish_link(&self, code: &str) -> Result<(), String> {
        let mut out = self
            .outgoing
            .lock()
            .await
            .take()
            .ok_or("Start linking again.")?;
        timeout(
            STEP_TIMEOUT,
            pairing::initiate(&mut out.stream, code, &self.me.id, &out.peer_id),
        )
        .await
        .map_err(|_| "No answer.".to_string())?
        .map_err(|e| format!("{e} Start linking again."))?;

        let mut store = self.store.lock().unwrap();
        store.link(&out.peer_id, &out.peer_name);
        let saved = self.save(&store);
        drop(store);
        self.hooks.changed();
        saved
    }

    pub async fn cancel_link(&self) {
        *self.outgoing.lock().await = None;
    }

    /// Forgets the device `id` and tells it, if it's online.
    pub async fn unlink(&self, id: &str) -> Result<(), String> {
        let saved = {
            let mut store = self.store.lock().unwrap();
            store.unlink(id);
            self.save(&store)
        };
        self.hooks.changed();
        if let Ok(mut tls) = self.connect(id).await {
            if send(&mut tls, &Msg::Unlink).await.is_ok() {
                answer(&mut tls).await.ok();
            }
        }
        saved
    }

    // ---- Incoming ----

    async fn serve(self: Arc<Self>, listener: TcpListener) {
        loop {
            let Ok((tcp, from)) = listener.accept().await else {
                continue;
            };
            let service = self.clone();
            tokio::spawn(async move {
                if let Err(e) = service.handle(tcp).await {
                    log::debug!("devices: connection from {from}: {e}");
                }
            });
        }
    }

    fn accepts(&self, local: SocketAddr) -> bool {
        (self.testing && local.ip().is_loopback()) || net::accepts_local(local.ip(), &net::lan_addrs())
    }

    async fn handle(&self, tcp: TcpStream) -> io::Result<()> {
        if !self.accepts(tcp.local_addr()?) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not on a local-network adapter"));
        }
        let tls = timeout(STEP_TIMEOUT, self.acceptor.accept(tcp)).await??;
        let peer_id = wire::peer_id(tls.get_ref().1.peer_certificates())
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no certificate"))?;
        let mut tls = Tls::from(tls);

        let name = match timeout(STEP_TIMEOUT, recv(&mut tls)).await?? {
            Msg::Hello { v, name } if v == wire::VERSION => clean_name(&name),
            Msg::Hello { .. } => {
                return reply_error(&mut tls, "Update LinkLane on both devices to the same version.").await;
            }
            _ => return reply_error(&mut tls, "Unexpected message.").await,
        };
        let linked = self.store.lock().unwrap().is_linked(&peer_id);

        match timeout(STEP_TIMEOUT, recv(&mut tls)).await?? {
            Msg::OpenLink { url } => {
                if !linked {
                    return reply_error(&mut tls, "This device isn't linked with it.").await;
                }
                let Some(url) = web_url(&url) else {
                    return reply_error(&mut tls, "Only web links can be opened.").await;
                };
                // The parsed form: what was checked is what opens.
                self.hooks.open_link(url.as_str());
                send(&mut tls, &Msg::Ok).await
            }
            Msg::Unlink => {
                if linked {
                    let mut store = self.store.lock().unwrap();
                    store.unlink(&peer_id);
                    self.save(&store).ok();
                    drop(store);
                    self.hooks.changed();
                }
                send(&mut tls, &Msg::Ok).await
            }
            Msg::PairStart => self.respond_link(tls, &peer_id, &name).await,
            _ => reply_error(&mut tls, "Unexpected message.").await,
        }
    }

    async fn respond_link(&self, mut tls: Tls, peer_id: &str, peer_name: &str) -> io::Result<()> {
        let busy = std::mem::replace(&mut *self.showing_code.lock().unwrap(), true);
        if busy {
            return reply_error(&mut tls, "It is already linking with another device. Try again in a moment.").await;
        }
        let code = pairing::new_code();
        self.hooks.show_code(peer_name, &code);

        let result = async {
            send(&mut tls, &Msg::PairCodeShown).await?;
            timeout(CODE_TIMEOUT, pairing::respond(&mut tls, &code, &self.me.id, peer_id)).await?
        }
        .await;

        *self.showing_code.lock().unwrap() = false;
        self.hooks.code_done();
        result?;

        let mut store = self.store.lock().unwrap();
        store.link(peer_id, peer_name);
        self.save(&store).ok();
        drop(store);
        self.hooks.changed();
        Ok(())
    }
}

/// A device name fit to show and announce: without control or bidi
/// characters (which could make it look like another text), with single
/// spaces, at most `MAX_NAME_BYTES` long. Names from other devices go through
/// it too.
pub(crate) fn clean_name(raw: &str) -> String {
    let mut name = String::new();
    for word in raw
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|w| w.chars().filter(|c| !is_hidden_char(*c)).collect::<String>())
        .filter(|w| !w.is_empty())
    {
        let sep = if name.is_empty() { "" } else { " " };
        if name.len() + sep.len() + word.len() > MAX_NAME_BYTES {
            // Cut the last word at a character boundary.
            let room = MAX_NAME_BYTES.saturating_sub(name.len() + sep.len());
            let cut = (0..=room.min(word.len())).rev().find(|i| word.is_char_boundary(*i)).unwrap_or(0);
            if cut > 0 {
                name.push_str(sep);
                name.push_str(&word[..cut]);
            }
            break;
        }
        name.push_str(sep);
        name.push_str(&word);
    }
    name
}

/// Bidi controls and invisible characters that have no place in a name.
fn is_hidden_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// `url` parsed, if it is an http or https link.
fn web_url(url: &str) -> Option<url::Url> {
    url::Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https"))
}

async fn answer(tls: &mut Tls) -> Result<(), String> {
    match timeout(STEP_TIMEOUT, recv(tls)).await {
        Ok(Ok(Msg::Ok)) => Ok(()),
        Ok(Ok(Msg::Error { message })) => Err(message),
        Ok(Ok(_)) => Err("Unexpected answer.".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("No answer.".into()),
    }
}

async fn reply_error(tls: &mut Tls, message: &str) -> io::Result<()> {
    send(tls, &Msg::Error { message: message.into() }).await
}

#[cfg(test)]
mod tests;
