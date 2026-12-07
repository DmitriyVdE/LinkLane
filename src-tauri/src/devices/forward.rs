//! Forwarding for links sent to another device. A link to localhost (a dev
//! server), or with a localhost callback in it (an OAuth loopback login), has
//! its port forwarded: the receiving device listens on its own
//! `localhost:PORT`, and each connection there goes back to the sender over
//! its own mutual-TLS connection, to the sender's `localhost:PORT`. The link
//! stays `localhost`, so cookies and secure-context features act as on the
//! sender.
//!
//! The sender hands out a grant per device and port, so a linked device can
//! only reach the ports it was sent, and only for a while (`Lifetime`).

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;
use url::{Host, Url};

use super::wire::{recv, send, Msg};
use super::{reply_error, Service, Tls, CONNECT_TIMEOUT, STEP_TIMEOUT};

/// Most ports forwarded for one link.
pub const MAX_PORTS: usize = 4;
/// A login callback is forwarded this long at most...
const CALLBACK_MAX: Duration = Duration::from_secs(10 * 60);
/// ...and ends this long after its last connection closed.
const CALLBACK_GRACE: Duration = Duration::from_secs(30);
/// A dev server ends after this long without any connection.
const DEV_SERVER_IDLE: Duration = Duration::from_secs(60 * 60);
/// Open connections per forwarded port, and in all.
const MAX_PER_FORWARD: usize = 64;
const MAX_ALL: usize = 256;
/// Forwarded connections being set up at once. The sender takes at most
/// `MAX_CONNECTIONS_PER_IP` handshakes from one address, so a page that opens
/// several connections at once waits here instead of being cut off.
pub const MAX_DIALS: usize = 3;
/// How deep a callback is looked for in links inside links.
const MAX_DEPTH: usize = 3;

/// What a forward is for, which sets how long it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A login callback (`redirect_uri=http://localhost:PORT/...`).
    Callback,
    /// The link itself is on localhost.
    DevServer,
}

/// A port the sender offers with a link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub port: u16,
    pub grant: String,
    pub kind: Kind,
}

/// The ports `url` needs forwarded: its own port when it is on localhost,
/// and the port of every localhost link in its query or fragment (decoded
/// once or twice, also inside links in links). At most `MAX_PORTS`.
pub fn ports_in(url: &Url) -> Vec<(u16, Kind)> {
    let mut found = Vec::new();
    if is_loopback(url) {
        if let Some(port) = url.port_or_known_default() {
            add(&mut found, port, Kind::DevServer);
        }
    }
    scan_params(url, 0, &mut found);
    found.truncate(MAX_PORTS);
    found
}

/// Adds `port` once; a dev server wins over a callback on the same port.
pub fn add(found: &mut Vec<(u16, Kind)>, port: u16, kind: Kind) {
    if port == 0 {
        return;
    }
    match found.iter_mut().find(|(p, _)| *p == port) {
        Some(existing) if kind == Kind::DevServer => existing.1 = kind,
        Some(_) => {}
        None => found.push((port, kind)),
    }
}

fn scan_params(url: &Url, depth: usize, found: &mut Vec<(u16, Kind)>) {
    if depth >= MAX_DEPTH {
        return;
    }
    let mut values: Vec<String> = url.query_pairs().map(|(_, v)| v.into_owned()).collect();
    if let Some(fragment) = url.fragment() {
        values.extend(url::form_urlencoded::parse(fragment.as_bytes()).map(|(_, v)| v.into_owned()));
    }
    for value in values {
        scan_value(&value, depth, found);
    }
}

fn scan_value(value: &str, depth: usize, found: &mut Vec<(u16, Kind)>) {
    // Encoded once more inside another value: decode again.
    let decoded = percent_encoding::percent_decode_str(value).decode_utf8_lossy();
    for candidate in [value, decoded.as_ref()] {
        let Ok(inner) = Url::parse(candidate) else {
            continue;
        };
        if matches!(inner.scheme(), "http" | "https") {
            if is_loopback(&inner) {
                if let Some(port) = inner.port_or_known_default() {
                    add(found, port, Kind::Callback);
                }
            } else {
                scan_params(&inner, depth + 1, found);
            }
        }
        return;
    }
}

/// Whether `url` points at this computer: `localhost`, `*.localhost`,
/// 127.0.0.0/8 or `[::1]`.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// How long a forward lasts. The same rules on both sides, so the receiver's
/// listener closes about when the sender's grant does.
#[derive(Debug, Clone)]
pub struct Lifetime {
    kind: Kind,
    started: Instant,
    last: Instant,
    open: usize,
    used: bool,
}

impl Lifetime {
    pub fn new(kind: Kind, now: Instant) -> Lifetime {
        Lifetime { kind, started: now, last: now, open: 0, used: false }
    }

    /// The link was sent again: starts over (a dev server stays one).
    pub fn renew(&mut self, kind: Kind, now: Instant) {
        if kind == Kind::DevServer {
            self.kind = kind;
        }
        self.started = now;
        self.last = now;
        self.used = false;
    }

    fn opened(&mut self, now: Instant) {
        self.open += 1;
        self.used = true;
        self.last = now;
    }

    fn closed(&mut self, now: Instant) {
        self.open = self.open.saturating_sub(1);
        self.last = now;
    }

    pub fn ended(&self, now: Instant) -> bool {
        let idle = self.open == 0;
        match self.kind {
            Kind::Callback => {
                now.duration_since(self.started) > CALLBACK_MAX
                    || (self.used && idle && now.duration_since(self.last) > CALLBACK_GRACE)
            }
            Kind::DevServer => idle && now.duration_since(self.last) > DEV_SERVER_IDLE,
        }
    }
}

/// A port of this device that another device may use (sender side).
struct Grant {
    device: String,
    port: u16,
    life: Lifetime,
    /// Dropping it ends the grant's open connections.
    stop: watch::Sender<()>,
}

/// A port this device listens on for another device (receiver side).
struct Listen {
    device: String,
    grant: String,
    life: Lifetime,
    /// Dropping it closes the listeners and their connections.
    stop: watch::Sender<()>,
    /// The port actually listened on (another one in tests).
    #[cfg_attr(not(test), allow(dead_code))]
    local_port: u16,
}

/// Both sides' forwards, under one lock.
#[derive(Default)]
pub struct Forwards {
    grants: HashMap<String, Grant>,
    listens: HashMap<u16, Listen>,
}

impl Forwards {
    fn open_count(&self) -> usize {
        self.grants.values().map(|g| g.life.open).sum::<usize>() + self.listens.values().map(|l| l.life.open).sum::<usize>()
    }

    /// Drops all forwards with `device`. Returns whether there were any.
    fn drop_device(&mut self, device: &str) -> bool {
        let before = self.grants.len() + self.listens.len();
        self.grants.retain(|_, g| g.device != device);
        self.listens.retain(|_, l| l.device != device);
        before != self.grants.len() + self.listens.len()
    }

    /// Drops the forwards that ended. Returns whether there were any.
    fn sweep(&mut self, now: Instant) -> bool {
        let before = self.grants.len() + self.listens.len();
        self.grants.retain(|_, g| !g.life.ended(now));
        self.listens.retain(|_, l| !l.life.ended(now));
        before != self.grants.len() + self.listens.len()
    }

    pub fn clear(&mut self) {
        self.grants.clear();
        self.listens.clear();
    }

    #[cfg(test)]
    pub(super) fn grants_for_tests(&self) -> Vec<String> {
        self.grants.keys().cloned().collect()
    }
}

/// A forward, for the Devices tab.
#[derive(Debug, Clone, Serialize)]
pub struct ForwardView {
    /// For `stop_forward`.
    pub key: String,
    pub port: u16,
    /// The other device's name.
    pub device: String,
    /// True: this device listens and forwards to `device`. False: `device`
    /// uses this device's port.
    pub listening: bool,
    pub kind: Kind,
}

/// One open forwarded connection, counted in its `Lifetime` while it lives.
pub struct Open {
    service: Weak<Service>,
    side: Side,
}

enum Side {
    Grant(String),
    Listen(u16),
}

impl Drop for Open {
    fn drop(&mut self) {
        let Some(service) = self.service.upgrade() else {
            return;
        };
        let mut forwards = service.forwards.lock().unwrap();
        let life = match &self.side {
            Side::Grant(id) => forwards.grants.get_mut(id).map(|g| &mut g.life),
            Side::Listen(port) => forwards.listens.get_mut(port).map(|l| &mut l.life),
        };
        if let Some(life) = life {
            life.closed(Instant::now());
        }
    }
}

/// A forwarded connection accepted on the sender, to be piped once the
/// handshake limits no longer apply (see `Service::serve`).
pub struct Pipe {
    port: u16,
    tls: Tls,
    local: TcpStream,
    stop: watch::Receiver<()>,
    _open: Open,
}

impl Pipe {
    pub async fn run(self) {
        pipe(self.port, self.local, self.tls, self.stop).await;
    }
}

/// Copies both ways between `local` (the browser on the receiver, the
/// server on the sender) and the other device, until either side closes or
/// the forward ends. Logs each connection, so a forward can be checked
/// afterwards (a login callback is one short connection).
async fn pipe(port: u16, mut local: TcpStream, mut remote: Tls, mut stop: watch::Receiver<()>) {
    let copied = tokio::select! {
        copied = tokio::io::copy_bidirectional(&mut local, &mut remote) => Some(copied),
        // Changes only by the sender being dropped: the forward ended.
        _ = stop.changed() => None,
    };
    match copied {
        Some(Ok((sent, received))) => log::info!(
            "devices: forwarded a connection on localhost:{port} ({sent} bytes sent to the other device, {received} received)"
        ),
        // A local server often resets instead of closing (az after its
        // callback): normal, so not at info.
        Some(Err(e)) => log::debug!("devices: forwarded connection on localhost:{port} broke off: {e}"),
        None => log::info!("devices: forwarded connection on localhost:{port} cut off: the forward ended"),
    }
}

/// The grant id handed out: 128 random bits, hex.
fn new_grant() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

fn valid_grant(grant: &str) -> bool {
    grant.len() == 32 && grant.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A listener on `addr` without `SO_REUSEADDR`, so a program already on that
/// port (also on all addresses) makes it fail instead of being shadowed.
fn bind_one(addr: SocketAddr) -> io::Result<std::net::TcpListener> {
    let socket = socket2::Socket::new(socket2::Domain::for_address(addr), socket2::Type::STREAM, None)?;
    if addr.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.bind(&addr.into())?;
    socket.listen(128)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

/// Whether something already answers on `localhost:port` here.
async fn answers(port: u16) -> bool {
    let probe = Duration::from_millis(300);
    for addr in [SocketAddr::from((Ipv4Addr::LOCALHOST, port)), SocketAddr::from((Ipv6Addr::LOCALHOST, port))] {
        if matches!(timeout(probe, TcpStream::connect(addr)).await, Ok(Ok(_))) {
            return true;
        }
    }
    false
}

/// Connects to `localhost:port` on this computer: 127.0.0.1 first, then
/// `[::1]` (Node and Vite often listen on that only).
async fn connect_local(port: u16) -> io::Result<TcpStream> {
    if let Ok(Ok(stream)) = timeout(CONNECT_TIMEOUT, TcpStream::connect((Ipv4Addr::LOCALHOST, port))).await {
        return Ok(stream);
    }
    timeout(CONNECT_TIMEOUT, TcpStream::connect((Ipv6Addr::LOCALHOST, port)))
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

impl Service {
    // ---- Sender ----

    /// Grants `device` the `ports` for a link. Returns the offers to send and
    /// the grants made new here (to take back if the send fails); a port it
    /// already has is renewed.
    pub(super) fn grant_ports(&self, device: &str, ports: &[(u16, Kind)]) -> (Vec<Offer>, Vec<String>) {
        let now = Instant::now();
        let mut forwards = self.forwards.lock().unwrap();
        let mut offers = Vec::new();
        let mut new = Vec::new();
        for &(port, kind) in ports {
            let existing = forwards.grants.iter_mut().find(|(_, g)| g.device == device && g.port == port);
            let (grant, kind) = match existing {
                Some((id, g)) => {
                    g.life.renew(kind, now);
                    (id.clone(), g.life.kind)
                }
                None => {
                    let id = new_grant();
                    let (stop, _) = watch::channel(());
                    let life = Lifetime::new(kind, now);
                    forwards.grants.insert(id.clone(), Grant { device: device.to_string(), port, life, stop });
                    new.push(id.clone());
                    (id, kind)
                }
            };
            offers.push(Offer { port, grant, kind });
        }
        (offers, new)
    }

    pub(super) fn revoke(&self, grants: &[String]) {
        let mut forwards = self.forwards.lock().unwrap();
        for grant in grants {
            forwards.grants.remove(grant);
        }
    }

    /// The receiver asks to forward a connection on `grant`. Returns the pipe
    /// to run when the grant is live and something answers on its port here.
    pub(super) async fn accept_forward(self: &Arc<Self>, mut tls: Tls, peer_id: &str, grant: &str) -> io::Result<Option<Pipe>> {
        let taken = self.take_open(Side::Grant(grant.to_string()), Some(peer_id));
        let (open, port, stop) = match taken {
            Ok(taken) => taken,
            Err(Refused::Gone) => {
                send(&mut tls, &Msg::ForwardEnded).await?;
                return Ok(None);
            }
            Err(Refused::Full) => {
                reply_error(&mut tls, "Too many forwarded connections at once.").await?;
                return Ok(None);
            }
        };
        let Ok(local) = connect_local(port).await else {
            reply_error(&mut tls, &format!("Nothing answers on port {port} on {}.", self.name())).await?;
            return Ok(None);
        };
        send(&mut tls, &Msg::Ok).await?;
        Ok(Some(Pipe { port, tls, local, stop, _open: open }))
    }

    // ---- Receiver ----

    /// Listens on `localhost` for the ports `device` offered with a link,
    /// before the link opens. Fails (and the link isn't opened) when a port
    /// is in use here.
    pub(super) async fn open_forwards(self: &Arc<Self>, device: &str, offers: &[Offer]) -> Result<(), String> {
        if offers.is_empty() {
            return Ok(());
        }
        if offers.len() > MAX_PORTS || offers.iter().any(|o| o.port == 0 || !valid_grant(&o.grant)) {
            return Err("It asked to forward ports in a way this LinkLane doesn't understand. Update LinkLane on both devices.".into());
        }
        let me = self.name();
        let mut fresh = Vec::new();
        {
            let forwards = self.forwards.lock().unwrap();
            for offer in offers {
                match forwards.listens.get(&offer.port) {
                    Some(l) if l.device == device => {}
                    Some(_) => return Err(format!("Port {} is in use on {me}: forwarded for another device.", offer.port)),
                    None => fresh.push(offer),
                }
            }
        }
        let mut bound = Vec::new();
        for offer in fresh {
            let in_use = || format!("Port {} is in use on {me}.", offer.port);
            if !self.testing && answers(offer.port).await {
                return Err(in_use());
            }
            let sockets = self.bind_loopback(offer.port).map_err(|e| {
                if e.kind() == io::ErrorKind::AddrInUse {
                    in_use()
                } else {
                    log::warn!("devices: can't listen on localhost:{}: {e}", offer.port);
                    format!("Couldn't forward port {} on {me}.", offer.port)
                }
            })?;
            bound.push((offer, sockets));
        }

        let now = Instant::now();
        let mut forwards = self.forwards.lock().unwrap();
        for offer in offers {
            if let Some(l) = forwards.listens.get_mut(&offer.port).filter(|l| l.device == device) {
                l.grant = offer.grant.clone();
                l.life.renew(offer.kind, now);
            }
        }
        for (offer, sockets) in bound {
            let (stop, _) = watch::channel(());
            let local_port = sockets[0].local_addr().map(|a| a.port()).unwrap_or(offer.port);
            for socket in sockets {
                let listener = TcpListener::from_std(socket).map_err(|_| format!("Couldn't forward port {} on {me}.", offer.port))?;
                tokio::spawn(Self::serve_forward(Arc::downgrade(self), offer.port, listener, stop.subscribe()));
            }
            log::info!("devices: forwarding localhost:{} to another device", offer.port);
            forwards.listens.insert(
                offer.port,
                Listen { device: device.to_string(), grant: offer.grant.clone(), life: Lifetime::new(offer.kind, now), stop, local_port },
            );
        }
        drop(forwards);
        self.hooks.changed();
        Ok(())
    }

    /// `127.0.0.1:port`, and `[::1]:port` when this computer has IPv6
    /// loopback (a browser may try that first for `localhost`). Tests take a
    /// free port: both devices run on one computer.
    fn bind_loopback(&self, port: u16) -> io::Result<Vec<std::net::TcpListener>> {
        let v4 = bind_one(SocketAddr::from((Ipv4Addr::LOCALHOST, if self.testing { 0 } else { port })))?;
        let port = v4.local_addr()?.port();
        let mut sockets = vec![v4];
        match bind_one(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
            Ok(v6) => sockets.push(v6),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
            Err(_) => {} // No IPv6 loopback.
        }
        Ok(sockets)
    }

    /// Takes the connections on one of a forward's listeners until the
    /// forward ends.
    async fn serve_forward(service: Weak<Self>, port: u16, listener: TcpListener, mut stop: watch::Receiver<()>) {
        loop {
            let tcp = tokio::select! {
                _ = stop.changed() => return,
                accepted = listener.accept() => match accepted {
                    Ok((tcp, _)) => tcp,
                    Err(e) => {
                        log::debug!("devices: accept on localhost:{port} failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
            };
            let Some(service) = service.upgrade() else {
                return;
            };
            // Over the caps: dropped, the browser sees a closed connection.
            if let Ok((open, _, stop)) = service.take_open(Side::Listen(port), None) {
                tokio::spawn(service.forward_out(port, tcp, stop, open));
            }
        }
    }

    /// Sends one browser connection on `localhost:port` to the device the
    /// forward is for.
    async fn forward_out(self: Arc<Self>, port: u16, tcp: TcpStream, stop: watch::Receiver<()>, open: Open) {
        let Some((device, grant)) = self.forwards.lock().unwrap().listens.get(&port).map(|l| (l.device.clone(), l.grant.clone())) else {
            return;
        };
        let opened = {
            let _dial = self.forward_dials.acquire().await;
            timeout(STEP_TIMEOUT * 2, async {
                let (mut tls, _) = self.connect(&device).await.map_err(io::Error::other)?;
                send(&mut tls, &Msg::Forward { grant: grant.clone() }).await?;
                let answer = timeout(STEP_TIMEOUT, recv(&mut tls))
                    .await
                    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
                Ok::<_, io::Error>((tls, answer))
            })
            .await
        };
        match opened {
            Ok(Ok((tls, Msg::Ok))) => {
                let _open = open;
                pipe(port, tcp, tls, stop).await;
            }
            Ok(Ok((_, Msg::ForwardEnded))) => {
                log::info!("devices: the forward of localhost:{port} ended on the other device");
                self.end_listen(port, &grant);
            }
            Ok(Ok((_, Msg::Error { message }))) => log::debug!("devices: forward of localhost:{port}: {message}"),
            Ok(Ok(_)) => log::debug!("devices: forward of localhost:{port}: unexpected answer"),
            Ok(Err(e)) => log::debug!("devices: forward of localhost:{port}: {e}"),
            Err(_) => log::debug!("devices: forward of localhost:{port} timed out"),
        }
    }

    fn end_listen(&self, port: u16, grant: &str) {
        let removed = {
            let mut forwards = self.forwards.lock().unwrap();
            let current = forwards.listens.get(&port).is_some_and(|l| l.grant == grant);
            current && forwards.listens.remove(&port).is_some()
        };
        if removed {
            self.hooks.changed();
        }
    }

    // ---- Both ----

    /// Counts a new connection on a forward, within the caps. `device`: the
    /// grant must be for that device.
    fn take_open(self: &Arc<Self>, side: Side, device: Option<&str>) -> Result<(Open, u16, watch::Receiver<()>), Refused> {
        let now = Instant::now();
        let mut forwards = self.forwards.lock().unwrap();
        let full = forwards.open_count() >= MAX_ALL;
        let (port, life, stop) = match &side {
            Side::Grant(id) => {
                let g = forwards.grants.get_mut(id).filter(|g| Some(g.device.as_str()) == device).ok_or(Refused::Gone)?;
                (g.port, &mut g.life, &g.stop)
            }
            Side::Listen(port) => {
                let l = forwards.listens.get_mut(port).ok_or(Refused::Gone)?;
                (*port, &mut l.life, &l.stop)
            }
        };
        if life.ended(now) {
            return Err(Refused::Gone);
        }
        if full || life.open >= MAX_PER_FORWARD {
            return Err(Refused::Full);
        }
        life.opened(now);
        let stop = stop.subscribe();
        Ok((Open { service: Arc::downgrade(self), side }, port, stop))
    }

    /// Drops the forwards with `device` (unlinked).
    pub(super) fn drop_forwards_of(&self, device: &str) {
        if self.forwards.lock().unwrap().drop_device(device) {
            self.hooks.changed();
        }
    }

    /// Drops the forwards that ended; run at every address check.
    pub(super) fn sweep_forwards(&self) {
        if self.forwards.lock().unwrap().sweep(Instant::now()) {
            self.hooks.changed();
        }
    }

    /// Stops a forward from the Devices tab, and tells the other device so
    /// it ends there too (if it can't be reached, it ends there by its
    /// `Lifetime`).
    pub fn stop_forward(self: &Arc<Self>, key: &str) {
        let stopped = {
            let mut forwards = self.forwards.lock().unwrap();
            match key.split_once(':') {
                Some(("grant", id)) => forwards.grants.remove(id).map(|g| (g.device, id.to_string(), g.port)),
                Some(("listen", port)) => port
                    .parse()
                    .ok()
                    .and_then(|p: u16| forwards.listens.remove(&p).map(|l| (l.device, l.grant, p))),
                _ => None,
            }
        };
        let Some((device, grant, port)) = stopped else {
            return;
        };
        log::info!("devices: stopped forwarding localhost:{port}");
        self.hooks.changed();
        let this = self.clone();
        tauri::async_runtime::spawn(async move { this.tell_forward_stopped(&device, &grant).await });
    }

    async fn tell_forward_stopped(&self, device: &str, grant: &str) {
        let told = async {
            let (mut tls, _) = self.connect(device).await.map_err(io::Error::other)?;
            send(&mut tls, &Msg::StopForward { grant: grant.to_string() }).await?;
            timeout(STEP_TIMEOUT, recv(&mut tls)).await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            Ok::<_, io::Error>(())
        };
        if let Err(e) = told.await {
            log::debug!("devices: couldn't tell the other device a forward stopped: {e}");
        }
    }

    /// The other device stopped the forward `grant`: ends it here too.
    pub(super) fn forward_stopped_by(&self, device: &str, grant: &str) {
        let ports = {
            let mut forwards = self.forwards.lock().unwrap();
            let mut ports = Vec::new();
            if forwards.grants.get(grant).is_some_and(|g| g.device == device) {
                ports.extend(forwards.grants.remove(grant).map(|g| g.port));
            }
            forwards.listens.retain(|port, l| {
                let theirs = l.device == device && l.grant == grant;
                if theirs {
                    ports.push(*port);
                }
                !theirs
            });
            ports
        };
        for port in &ports {
            log::info!("devices: the other device stopped the forward of localhost:{port}");
        }
        if !ports.is_empty() {
            self.hooks.changed();
        }
    }

    pub(super) fn forward_views(&self) -> Vec<ForwardView> {
        let now = Instant::now();
        let list: Vec<(String, u16, String, bool, Kind)> = {
            let forwards = self.forwards.lock().unwrap();
            let grants = forwards
                .grants
                .iter()
                .filter(|(_, g)| !g.life.ended(now))
                .map(|(id, g)| (format!("grant:{id}"), g.port, g.device.clone(), false, g.life.kind));
            let listens = forwards
                .listens
                .iter()
                .filter(|(_, l)| !l.life.ended(now))
                .map(|(port, l)| (format!("listen:{port}"), *port, l.device.clone(), true, l.life.kind));
            grants.chain(listens).collect()
        };
        let mut views: Vec<ForwardView> = list
            .into_iter()
            .map(|(key, port, device, listening, kind)| ForwardView { key, port, device: self.device_name(&device), listening, kind })
            .collect();
        views.sort_by_key(|v| (v.port, v.listening));
        views
    }

    /// Tests: the port actually listened on for a forwarded `port`.
    #[cfg(test)]
    pub(super) fn forward_local_port(&self, port: u16) -> Option<u16> {
        self.forwards.lock().unwrap().listens.get(&port).map(|l| l.local_port)
    }
}

enum Refused {
    /// No such forward (any more), or not for this device.
    Gone,
    /// Over the connection caps.
    Full,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports(url: &str) -> Vec<(u16, Kind)> {
        ports_in(&Url::parse(url).unwrap())
    }

    #[test]
    fn a_link_on_localhost_is_a_dev_server() {
        assert_eq!(ports("http://localhost:5173/app"), [(5173, Kind::DevServer)]);
        assert_eq!(ports("http://127.0.0.5:3000"), [(3000, Kind::DevServer)]);
        assert_eq!(ports("http://[::1]:8080/"), [(8080, Kind::DevServer)]);
        assert_eq!(ports("http://app.localhost:4000/"), [(4000, Kind::DevServer)]);
        assert_eq!(ports("http://LOCALHOST./"), [(80, Kind::DevServer)]);
        assert_eq!(ports("https://localhost/"), [(443, Kind::DevServer)]);
    }

    #[test]
    fn finds_a_callback_in_the_query() {
        let url = "https://login.example.com/authorize?client_id=x&redirect_uri=http%3A%2F%2Flocalhost%3A8400%2Fcb&scope=a";
        assert_eq!(ports(url), [(8400, Kind::Callback)]);
        // Any parameter name, and in the fragment.
        assert_eq!(ports("https://idp.example.com/#return_to=http://127.0.0.1:9000/done"), [(9000, Kind::Callback)]);
    }

    #[test]
    fn finds_a_callback_encoded_twice_or_inside_another_link() {
        // Encoded twice: still encoded after the query is decoded once.
        let twice = "https://idp.example.com/?state=http%253A%252F%252Flocalhost%253A7000%252Fcb";
        assert_eq!(ports(twice), [(7000, Kind::Callback)]);
        // A link in a link: the callback is in the inner link's query.
        let inner = "https://idp.example.com/authorize?redirect_uri=http://localhost:7001/cb";
        let outer = format!("https://sso.example.com/login?next={}", percent_encoding::utf8_percent_encode(inner, percent_encoding::NON_ALPHANUMERIC));
        assert_eq!(ports(&outer), [(7001, Kind::Callback)]);
    }

    #[test]
    fn leaves_other_links_alone() {
        assert!(ports("https://example.com/?q=localhost").is_empty());
        assert!(ports("http://192.168.1.15:5173/").is_empty());
        assert!(ports("https://idp.example.com/?redirect_uri=myapp://callback").is_empty());
        assert!(ports("https://idp.example.com/?redirect_uri=http://localhost.example.com:80/").is_empty());
    }

    #[test]
    fn a_port_counts_once_and_at_most_four() {
        let url = "http://localhost:5173/?a=http://localhost:5173/x&b=http://localhost:1/&c=http://localhost:2/&d=http://localhost:3/&e=http://localhost:4/";
        assert_eq!(
            ports(url),
            [(5173, Kind::DevServer), (1, Kind::Callback), (2, Kind::Callback), (3, Kind::Callback)]
        );
    }

    #[test]
    fn a_port_in_use_isnt_taken_over() {
        let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let err = bind_one(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    }

    // Windows lets a specific address in over another program's wildcard
    // listener; `answers` catches that case there.
    #[cfg(not(windows))]
    #[test]
    fn a_program_on_all_addresses_isnt_shadowed() {
        let all = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let port = all.local_addr().unwrap().port();
        assert!(bind_one(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).is_err());
    }

    #[tokio::test]
    async fn sees_a_program_on_the_port() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        // Not checked after it closes: macOS hands the freed port to the next
        // bind on port 0, often another test's.
        assert!(answers(port).await);
    }

    #[test]
    fn a_callback_lasts_ten_minutes_or_until_used() {
        let t0 = Instant::now();
        let mut life = Lifetime::new(Kind::Callback, t0);
        assert!(!life.ended(t0 + Duration::from_secs(9 * 60)));
        assert!(life.ended(t0 + Duration::from_secs(11 * 60)));
        // Used: ends 30 s after the last connection closed.
        life.opened(t0 + Duration::from_secs(60));
        assert!(!life.ended(t0 + Duration::from_secs(5 * 60)), "open connections keep it");
        life.closed(t0 + Duration::from_secs(70));
        assert!(!life.ended(t0 + Duration::from_secs(90)));
        assert!(life.ended(t0 + Duration::from_secs(101)));
        // Sent again: starts over.
        life.renew(Kind::Callback, t0 + Duration::from_secs(200));
        assert!(!life.ended(t0 + Duration::from_secs(400)));
    }

    #[test]
    fn a_dev_server_lasts_until_an_hour_without_connections() {
        let t0 = Instant::now();
        let mut life = Lifetime::new(Kind::DevServer, t0);
        assert!(!life.ended(t0 + Duration::from_secs(59 * 60)));
        assert!(life.ended(t0 + Duration::from_secs(61 * 60)));
        life.opened(t0 + Duration::from_secs(60));
        assert!(!life.ended(t0 + Duration::from_secs(5 * 60 * 60)), "an open websocket keeps it");
        life.closed(t0 + Duration::from_secs(5 * 60 * 60));
        assert!(life.ended(t0 + Duration::from_secs(6 * 60 * 60 + 61)));
        // A callback sent for a dev server's port keeps it a dev server.
        life.renew(Kind::Callback, t0);
        assert_eq!(life.kind, Kind::DevServer);
    }
}
