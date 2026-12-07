//! Linked devices: send a link to LinkLane on another computer on the local
//! network, where its picker opens. Kept in its own module so the fork stays
//! easy to rebase on upstream.

mod discovery;
mod forward;
mod identity;
mod net;
mod pairing;
mod wire;

pub mod commands;

pub use identity::default_dir;

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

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
/// How long "Allow linking" stays on.
const LINK_WINDOW: Duration = Duration::from_secs(120);
/// Wrong codes (across tries) after which "Allow linking" turns off.
const MAX_WRONG_CODES: u32 = 3;
/// Connections handled at once; more are dropped. Linking holds one for up
/// to `CODE_TIMEOUT`, a link a fraction of a second.
const MAX_CONNECTIONS: usize = 16;
/// Connections handled at once from one address, so one computer can't
/// take all of them.
const MAX_CONNECTIONS_PER_IP: usize = 4;
/// How long a connection may take to say what it wants (TLS, hello and the
/// first message, which come at once from a real device), so one that
/// doesn't is let go soon.
const OPENING_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest any one incoming connection may take.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(150);
/// How often the listeners check whether the network changed.
const ADDR_CHECK_INTERVAL: Duration = Duration::from_secs(10);
/// How often an unlinked device that is online but didn't answer is tried
/// again (it is also tried whenever mDNS reports it).
const UNLINK_RETRY: Duration = Duration::from_secs(60);
const ACCEPT_BACKOFF_MIN: Duration = Duration::from_millis(50);
const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(2);
/// At most this many addresses are tried per connection, within this time,
/// so made-up mDNS records can't hold up a send for long.
const MAX_DIAL_ADDRS: usize = 4;
/// At most this many from one mDNS record when there are several, so one
/// record can't take most of the tries (a lone record may use them all).
const MAX_DIAL_ADDRS_PER_RECORD: usize = 2;
const DIAL_BUDGET: Duration = Duration::from_secs(8);
const NO_ANSWER: &str = "It didn't answer in time.";
const OTHER_VERSION: &str = "Update LinkLane on both devices to the same version.";
/// Longest device name, in bytes. mDNS carries it in a TXT entry of at most
/// 255 bytes (with `name=`), so this leaves plenty of room.
const MAX_NAME_BYTES: usize = 100;
/// Longest error message from another device that is shown, in bytes.
const MAX_PEER_TEXT_BYTES: usize = 300;

/// What the device service needs from the app.
pub trait Hooks: Send + Sync + 'static {
    /// A linked device sent a link.
    fn open_link(&self, url: &str);
    /// Another device wants to link: show this code (in the Devices tab,
    /// which is open, as linking is only allowed from there).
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
    /// Why this device doesn't listen, if it doesn't.
    pub listen_problem: Option<String>,
    /// Other devices may ask to link (turned on in the Devices tab).
    pub allow_linking: bool,
    /// "Allow linking" turned off after too many failed tries.
    pub linking_locked: bool,
    pub linked: Vec<DeviceView>,
    pub nearby: Vec<DeviceView>,
    /// Ports forwarded for links, both ways.
    pub forwards: Vec<forward::ForwardView>,
}

type Tls = tokio_rustls::TlsStream<TcpStream>;

/// A link being made from this side: connected, waiting for the code.
struct Outgoing {
    peer_id: String,
    peer_name: String,
    stream: Tls,
}

/// Whether other devices may ask to link, from the Devices tab.
/// Whether other devices may ask to link, and the request being answered.
/// One lock for all of it, so whether a request is accepted, the count of
/// failed tries and the lockout are decided together.
#[derive(Default)]
struct LinkWindow {
    /// Open until then. `None`: closed.
    until: Option<Instant>,
    /// Requests that ended without a link (wrong code, or given up).
    failed: u32,
    /// Closed after `MAX_WRONG_CODES`; the user has to open it again.
    locked: bool,
    /// Tells a timer whether the window it would close is still this one.
    generation: u64,
    /// The code this device shows for another device, if any.
    incoming: Option<Incoming>,
}

impl LinkWindow {
    fn is_open(&self) -> bool {
        !self.locked && self.until.is_some_and(|until| Instant::now() < until)
    }

    fn close(&mut self) {
        self.until = None;
        self.generation += 1;
        if let Some(incoming) = &self.incoming {
            incoming.cancel.notify_one();
        }
    }
}

/// A code this device shows for another device.
struct Incoming {
    cancel: Arc<tokio::sync::Notify>,
}

/// How a request to link ended, for `IncomingGuard`.
#[derive(PartialEq)]
enum Outcome {
    /// Ended without a link: a wrong code, or the other side gave up or
    /// went away. Counts toward the lockout.
    Failed,
    /// Stopped on this side (Cancel, the tab closed).
    Stopped,
    Linked,
}

/// Holds the request being answered. When it ends, in any way (also when
/// the connection's time runs out), it counts a failed try and clears the
/// request under the window's lock, and tells the tab.
struct IncomingGuard<'a> {
    service: &'a Service,
    outcome: Outcome,
}

impl Drop for IncomingGuard<'_> {
    fn drop(&mut self) {
        {
            let mut window = self.service.link_window.lock().unwrap();
            if self.outcome == Outcome::Failed {
                window.failed += 1;
                if window.failed >= MAX_WRONG_CODES {
                    log::warn!("devices: {MAX_WRONG_CODES} failed tries, no more linking until it is allowed again");
                    window.locked = true;
                    window.close();
                }
            }
            window.incoming = None;
        }
        self.service.hooks.code_done();
        self.service.hooks.changed();
    }
}

pub struct Service {
    me: Identity,
    dir: PathBuf,
    store: Mutex<Store>,
    /// Found devices by mDNS record (see `set_peer`).
    peers: Mutex<HashMap<String, Peer>>,
    /// The address each device was last reached on.
    last_good: Mutex<HashMap<String, SocketAddrV4>>,
    /// Unlinked devices being told, or last tried, by id.
    unlink_tries: Mutex<HashMap<String, UnlinkTry>>,
    hooks: Arc<dyn Hooks>,
    connector: TlsConnector,
    acceptor: TlsAcceptor,
    /// The Devices tab in Preferences is open (and its window shown).
    tab_open: Mutex<bool>,
    link_window: Mutex<LinkWindow>,
    /// How long "Allow linking" stays on (shorter in tests).
    link_window_length: Mutex<Duration>,
    outgoing: Mutex<Option<Outgoing>>,
    /// Bumped by every start and cancel of an outgoing link, so a start
    /// that was cancelled while it waited for the other device ends there.
    outgoing_generation: Mutex<u64>,
    discovery: Mutex<Option<Discovery>>,
    /// mDNS goodbyes still being sent, in the background.
    goodbyes: Arc<Goodbyes>,
    /// Quitting: never listens again.
    stopped_for_good: std::sync::atomic::AtomicBool,
    listener: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    /// Which listener run is current; one that was stopped meanwhile mustn't
    /// announce itself.
    run: Mutex<u64>,
    listening_port: Mutex<Option<u16>>,
    /// Why this device doesn't listen, for the Devices tab.
    listen_problem: Mutex<Option<String>>,
    /// Limits the connections handled at once.
    handlers: Arc<tokio::sync::Semaphore>,
    /// Connections handled at once per address.
    per_ip: Arc<Mutex<HashMap<std::net::IpAddr, usize>>>,
    /// Wakes the listeners to check the addresses now (tests).
    recheck: Arc<tokio::sync::Notify>,
    /// Address checks done (tests).
    addr_checks: std::sync::atomic::AtomicUsize,
    /// Addresses that failed to bind, so each is logged once.
    failing_addrs: Mutex<std::collections::HashSet<AddrKey>>,
    /// Bind failures logged (tests).
    bind_warnings: std::sync::atomic::AtomicUsize,
    /// Tests: the addresses to listen on instead of 127.0.0.1.
    test_addrs: Mutex<Option<Vec<net::LanAddr>>>,
    /// Tests: listen on 127.0.0.1 and stay off mDNS.
    testing: bool,
    /// Tests: take connections on 127.0.0.1 (normal use refuses them).
    allow_loopback: std::sync::atomic::AtomicBool,
    /// Ports forwarded for links (`forward.rs`).
    forwards: Mutex<forward::Forwards>,
    /// Forwarded connections being set up at once (`forward::MAX_DIALS`).
    forward_dials: tokio::sync::Semaphore,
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
            store: Mutex::new(Store::load(&dir)?),
            me,
            dir,
            peers: Mutex::new(HashMap::new()),
            last_good: Mutex::new(HashMap::new()),
            unlink_tries: Mutex::new(HashMap::new()),
            hooks,
            connector,
            acceptor,
            tab_open: Mutex::new(false),
            link_window: Mutex::new(LinkWindow::default()),
            link_window_length: Mutex::new(LINK_WINDOW),
            outgoing: Mutex::new(None),
            outgoing_generation: Mutex::new(0),
            discovery: Mutex::new(None),
            goodbyes: Arc::new(Goodbyes::default()),
            stopped_for_good: std::sync::atomic::AtomicBool::new(false),
            listener: Mutex::new(None),
            run: Mutex::new(0),
            listening_port: Mutex::new(None),
            listen_problem: Mutex::new(None),
            handlers: Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS)),
            per_ip: Arc::new(Mutex::new(HashMap::new())),
            recheck: Arc::new(tokio::sync::Notify::new()),
            addr_checks: std::sync::atomic::AtomicUsize::new(0),
            failing_addrs: Mutex::new(std::collections::HashSet::new()),
            bind_warnings: std::sync::atomic::AtomicUsize::new(0),
            test_addrs: Mutex::new(None),
            testing,
            allow_loopback: std::sync::atomic::AtomicBool::new(testing),
            forwards: Mutex::new(forward::Forwards::default()),
            forward_dials: tokio::sync::Semaphore::new(forward::MAX_DIALS),
        }))
    }

    /// Starts listening and announcing if a device is linked. Runs on
    /// Tauri's async runtime.
    pub fn start(self: &Arc<Self>) {
        self.update_running();
    }

    /// Listening and mDNS run only while a device is linked, an unlinked
    /// device still has to be told, or the Devices tab is open, so a
    /// LinkLane that never links stays off the network.
    fn should_run(&self) -> bool {
        if *self.tab_open.lock().unwrap() {
            return true;
        }
        // Pending unlinks don't keep it online: a device that never comes back
        // (reinstalled, reset) would keep it there for 30 days. They go out
        // while it's online anyway, and a device not told gets `not_linked`.
        !self.store.lock().unwrap().linked.is_empty()
    }

    fn running(&self) -> bool {
        self.listener.lock().unwrap().is_some()
    }

    /// Starts or stops listening and mDNS to match `should_run`.
    fn update_running(self: &Arc<Self>) {
        match (self.should_run(), self.running()) {
            (true, false) => self.listen(),
            (false, true) => {
                log::info!("devices: nothing linked and the Devices tab is closed, going offline");
                self.shutdown();
                self.peers.lock().unwrap().clear();
                self.hooks.changed();
            }
            _ => {}
        }
    }

    /// Stops listening and withdraws this device from mDNS, so others see
    /// it go at once instead of after the record expires. For going offline,
    /// quitting and restarting; safe to call more than once.
    ///
    /// The goodbye takes up to a second, so it is sent in the background:
    /// this runs on the main thread (the Devices tab closing) and on async
    /// workers. A new run waits for it before it announces again.
    pub fn shutdown(&self) {
        self.stop(false);
    }

    /// For quitting: stops like `shutdown`, waits until the goodbye is
    /// sent, and never starts listening again (a late call can't bring the
    /// device back while the app exits).
    pub fn stop_for_good(&self) {
        self.stop(true);
    }

    fn stop(&self, for_good: bool) {
        {
            let mut run = self.run.lock().unwrap();
            if for_good {
                // Under the run lock, which `listen` checks it under.
                self.stopped_for_good.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            *run += 1;
            // Before `running()` turns false, and under the run lock, so no
            // run sets them again.
            *self.listening_port.lock().unwrap() = None;
            *self.listen_problem.lock().unwrap() = None;
            if let Some(listener) = self.listener.lock().unwrap().take() {
                listener.abort();
            }
            // Offline: forwards end too (their connections with them).
            self.forwards.lock().unwrap().clear();
            // Counted under the run lock, so a run that starts after this
            // always sees it.
            if let Some(discovery) = self.discovery.lock().unwrap().take() {
                self.goodbyes.send(move || discovery.shutdown());
            }
        }
        if for_good {
            // Also those a new run was already waiting for.
            self.goodbyes.wait(GOODBYE_WAIT);
        }
    }

    /// Waits (a bounded time) until earlier goodbyes are sent, so one can't
    /// arrive after this device announced itself again and make others
    /// drop it.
    async fn withdrawn(&self) {
        if self.goodbyes.pending() {
            let goodbyes = self.goodbyes.clone();
            tokio::task::spawn_blocking(move || goodbyes.wait(GOODBYE_WAIT)).await.ok();
        }
    }

    /// The Devices tab opened or closed (or its window was shown or
    /// hidden). Closing it also turns "Allow linking" off.
    pub fn set_devices_tab(self: &Arc<Self>, open: bool) {
        *self.tab_open.lock().unwrap() = open;
        if !open {
            self.close_link_window();
        }
        self.update_running();
        self.hooks.changed();
    }

    /// Turns "Allow linking" on (for `LINK_WINDOW`, and only while the
    /// Devices tab is open) or off.
    pub fn allow_linking(self: &Arc<Self>, on: bool) -> Result<(), String> {
        if !on {
            self.close_link_window();
            self.hooks.changed();
            return Ok(());
        }
        if !*self.tab_open.lock().unwrap() {
            return Err("Open Devices in Preferences first.".into());
        }
        let length = *self.link_window_length.lock().unwrap();
        let generation = {
            let mut window = self.link_window.lock().unwrap();
            window.generation += 1;
            window.until = Some(Instant::now() + length);
            window.failed = 0;
            window.locked = false;
            window.generation
        };
        let service = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(length).await;
            let Some(service) = service.upgrade() else {
                return;
            };
            let expired = {
                let mut window = service.link_window.lock().unwrap();
                let expired = window.generation == generation && window.until.is_some();
                if expired {
                    window.until = None;
                }
                expired
            };
            // A code already shown keeps its own 2 minutes.
            if expired {
                service.hooks.changed();
            }
        });
        self.hooks.changed();
        Ok(())
    }

    /// Whether another device may ask to link right now.
    fn accepting_links(&self) -> bool {
        self.link_window.lock().unwrap().is_open()
    }

    /// Turns "Allow linking" off and drops a code being shown.
    fn close_link_window(&self) {
        self.link_window.lock().unwrap().close();
    }

    /// Cancel on a shown code: "I didn't ask for this". Drops the code (the
    /// other device is told) and turns "Allow linking" off.
    pub fn cancel_incoming(&self) {
        self.close_link_window();
        self.hooks.changed();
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
        if self.running() {
            self.listen();
        }
        Ok(())
    }

    /// Factory reset: the computer's name and the default port again. Links
    /// stay.
    pub fn reset_preferences(self: &Arc<Self>) -> Result<(), String> {
        let port_changed = {
            let mut store = self.store.lock().unwrap();
            let port_changed = store.port.is_some();
            store.name = None;
            store.port = None;
            self.save(&store)?;
            port_changed
        };
        if port_changed && self.running() {
            // Announces the new port and name.
            self.listen();
        } else if let Some(d) = self.discovery.lock().unwrap().as_mut() {
            d.announce(&self.me.id, &self.name()).ok();
        }
        self.hooks.changed();
        Ok(())
    }

    /// (Re)starts the listeners on the chosen port and announces it.
    fn listen(self: &Arc<Self>) {
        let mut run = self.run.lock().unwrap();
        if self.stopped_for_good.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        *run += 1;
        if let Some(old) = self.listener.lock().unwrap().take() {
            old.abort();
        }
        // A new run (another port, say) logs its failures again.
        self.failing_addrs.lock().unwrap().clear();
        let task = tauri::async_runtime::spawn(Self::run_listeners(Arc::downgrade(self), *run));
        *self.listener.lock().unwrap() = Some(task);
    }

    /// The addresses to listen on: one per local-network adapter (the
    /// loopback address in tests).
    fn listen_addrs(&self) -> Vec<net::LanAddr> {
        if self.testing {
            if let Some(addrs) = self.test_addrs.lock().unwrap().clone() {
                return addrs;
            }
            return vec![net::LanAddr {
                name: "loopback".into(),
                ip: Ipv4Addr::LOCALHOST,
                netmask: Ipv4Addr::new(255, 0, 0, 0),
                index: None,
            }];
        }
        net::lan_addrs()
    }

    /// Listens on every local-network address (not on all addresses, so
    /// nothing gets in over a VPN tunnel), and follows the addresses as they
    /// change, e.g. on another Wi-Fi network. Each address has its own
    /// listener, so one that fails doesn't take the others down; it is tried
    /// again at the next check.
    async fn run_listeners(service: Weak<Self>, run: u64) {
        let Some(recheck) = service.upgrade().map(|s| s.recheck.clone()) else {
            return;
        };
        let mut serving = Serving::default();
        let mut port: Option<u16> = None;
        let mut reported = None;
        loop {
            let Some(this) = service.upgrade() else {
                return;
            };
            let addrs = this.listen_addrs();
            // Listeners whose address went away are closed (and waited for)
            // before anything is bound, so their port is free again.
            let gone: Vec<AddrKey> = serving
                .0
                .iter()
                .filter(|(key, task)| task.is_finished() || !addrs.iter().any(|a| addr_key(a) == **key))
                .map(|(key, _)| *key)
                .collect();
            if !gone.is_empty() {
                log::info!("devices: the network changed, listening again");
            }
            for key in gone {
                serving.stop(key).await;
            }
            if serving.0.is_empty() {
                port = None;
            }
            let missing: Vec<net::LanAddr> = addrs
                .iter()
                .filter(|a| !serving.0.contains_key(&addr_key(a)))
                .cloned()
                .collect();
            if !missing.is_empty() {
                let (bound_port, listeners) = this.bind(&missing, port).await;
                port = bound_port;
                for (addr, listener) in listeners {
                    let task = tokio::spawn(Self::serve(service.clone(), listener));
                    serving.0.insert(addr_key(&addr), task);
                }
            }
            let problem = if addrs.is_empty() {
                Some("This computer isn't on a local network.")
            } else if serving.0.is_empty() {
                Some("LinkLane can't listen on the network.")
            } else {
                None
            };
            let port = if serving.0.is_empty() { None } else { port };
            if reported != Some((port, problem)) {
                reported = Some((port, problem));
                this.withdrawn().await;
                this.listening(run, port, problem);
            }
            this.addr_checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            this.sweep_forwards();
            if !this.store.lock().unwrap().unlinking.is_empty() {
                tauri::async_runtime::spawn(this.clone().retry_unlinks());
            }
            drop(this);

            tokio::select! {
                _ = tokio::time::sleep(ADDR_CHECK_INTERVAL) => {}
                _ = recheck.notified() => {}
            }
        }
    }

    /// Binds `addrs` on `port`, or, when the run has no port yet, on the
    /// chosen port; only when that is taken, on one free port for all.
    /// Addresses that fail are left out (and tried again later). A taken
    /// port is tried a few more times first: on a run's first bind the
    /// previous run's listeners may still be closing, and after a network
    /// change another program may hold it for a moment (macOS hands a port
    /// just freed to the next bind on port 0).
    async fn bind(
        &self,
        addrs: &[net::LanAddr],
        port: Option<u16>,
    ) -> (Option<u16>, Vec<(net::LanAddr, TcpListener)>) {
        if let Some(port) = port {
            let (bound, _) = self.bind_on(addrs, port);
            return (Some(port), bound);
        }
        let mut wanted = self.port();
        if self.testing && wanted == DEFAULT_PORT {
            // Never the port an installed LinkLane may use.
            wanted = 0;
        }
        for attempt in 0.. {
            let (bound, in_use) = self.bind_on(addrs, wanted);
            if let Some(port) = bound_port(&bound) {
                return (Some(port), bound);
            }
            if !in_use {
                return (None, bound);
            }
            if attempt >= 5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        log::warn!("devices: port {wanted} is taken, using a free one");
        let (bound, _) = self.bind_on(addrs, 0);
        (bound_port(&bound), bound)
    }

    /// Binds each address on `port` (0: the first that binds picks a free
    /// port for the rest). Also tells whether one failed because the port
    /// is taken.
    /// A failing address is logged once, not at every check.
    fn bind_on(&self, addrs: &[net::LanAddr], mut port: u16) -> (Vec<(net::LanAddr, TcpListener)>, bool) {
        let mut bound = Vec::new();
        let mut in_use = false;
        for addr in addrs {
            match net::listen_on(addr, port) {
                Ok(listener) => {
                    if port == 0 {
                        port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
                    }
                    self.failing_addrs.lock().unwrap().remove(&addr_key(addr));
                    bound.push((addr.clone(), listener));
                }
                Err(e) => {
                    in_use |= e.kind() == io::ErrorKind::AddrInUse;
                    if self.failing_addrs.lock().unwrap().insert(addr_key(addr)) {
                        log::warn!("devices: can't listen on {}:{port}: {e}", addr.ip);
                        self.bind_warnings.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
        }
        (bound, in_use)
    }

    /// Records where this device listens and announces it.
    fn listening(self: &Arc<Self>, run: u64, port: Option<u16>, problem: Option<&str>) {
        // Held throughout, so a stop can't come in between.
        let current = self.run.lock().unwrap();
        if *current != run {
            return;
        }
        match port {
            Some(port) => log::info!("devices: listening on port {port}"),
            None => log::warn!("devices: not listening: {}", problem.unwrap_or("?")),
        }
        *self.listening_port.lock().unwrap() = port;
        *self.listen_problem.lock().unwrap() = problem.map(String::from);
        if let Some(port) = port {
            let mut discovery = self.discovery.lock().unwrap();
            match discovery.as_mut() {
                Some(d) => {
                    if let Err(e) = d.set_port(port, &self.me.id, &self.name()) {
                        log::warn!("devices: mDNS announce failed: {e}");
                    }
                }
                None if self.testing => {}
                None => match Discovery::start(self, port) {
                    Ok(d) => *discovery = Some(d),
                    Err(e) => log::warn!("devices: mDNS unavailable: {e}"),
                },
            }
        }
        drop(current);
        self.hooks.changed();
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
        // Before `peers` is locked: it may ask the system.
        let name = self.name();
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
            name,
            port: store.port.unwrap_or(DEFAULT_PORT),
            listening_port: *self.listening_port.lock().unwrap(),
            listen_problem: self.listen_problem.lock().unwrap().clone(),
            allow_linking: self.accepting_links(),
            linking_locked: self.link_window.lock().unwrap().locked,
            linked,
            nearby,
            forwards: self.forward_views(),
        }
    }

    /// A device found by mDNS. `key` is one record (service and host name):
    /// a device announced by two hosts keeps both records, so one that claims
    /// another device's id can't push the real one out. mDNS isn't
    /// authenticated, so names from it are only shown for devices that
    /// aren't linked; a linked device's name comes from its hello.
    pub(crate) fn set_peer(self: &Arc<Self>, key: String, peer: Peer) {
        // A late mDNS event after going offline.
        if !self.running() {
            return;
        }
        let id = peer.id.clone();
        let changed = self.peers.lock().unwrap().insert(key, peer.clone()) != Some(peer);
        if changed {
            self.hooks.changed();
        }
        // An unlinked device that was offline is back. A new or changed
        // record (it came back) tells it at once; mDNS repeating the same
        // record waits for `UNLINK_RETRY` after the last try.
        if self.store.lock().unwrap().is_unlinking(&id, identity::now_secs()) {
            let this = self.clone();
            tauri::async_runtime::spawn(async move {
                this.tell_unlinked(&id, changed).await;
            });
        }
    }

    /// The device announced as `fullname` left (all its records).
    pub(crate) fn remove_peer(&self, fullname: &str) {
        let prefix = format!("{fullname}|");
        let removed = {
            let mut peers = self.peers.lock().unwrap();
            let before = peers.len();
            peers.retain(|key, _| key != fullname && !key.starts_with(&prefix));
            peers.len() != before
        };
        if removed {
            self.hooks.changed();
        }
    }

    /// The addresses to try for the device `id`, best first, taken in turn
    /// from each of its mDNS records (see `net::dial_plan_records`). Capped,
    /// so records with made-up addresses can't stall a send for long. Records
    /// that rank the same are shuffled, so made-up ones can't always go
    /// first by picking names that sort first.
    fn dial_plan(&self, id: &str) -> Vec<(SocketAddrV4, Option<net::LanAddr>)> {
        use rand::seq::SliceRandom;
        let mut records: Vec<Vec<SocketAddrV4>> = self
            .peers
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.id == id)
            .map(|p| p.addrs.iter().map(|ip| SocketAddrV4::new(*ip, p.port)).collect())
            .collect();
        records.shuffle(&mut rand::thread_rng());
        let last = self.last_good.lock().unwrap().get(id).copied();
        net::dial_plan_records(&records, last, &self.lan_addrs(), MAX_DIAL_ADDRS_PER_RECORD, MAX_DIAL_ADDRS)
    }

    // ---- Outgoing ----

    /// Connects to the device `id` over the best adapter and exchanges
    /// hellos. Returns the connection and the name the device gave itself.
    async fn connect(&self, id: &str) -> Result<(Tls, String), String> {
        let plan = self.dial_plan(id);
        if plan.is_empty() {
            return Err("That device isn't online.".into());
        }
        let deadline = tokio::time::Instant::now() + DIAL_BUDGET;
        let mut last_error = String::from("It didn't answer in time.");
        // Worth more than why a later address failed: says what to check.
        let mut impostor = false;

        for (addr, via) in plan {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let tcp = match net::connect(addr, via.as_ref(), CONNECT_TIMEOUT.min(left)).await {
                Ok(tcp) => tcp,
                Err(e) => {
                    log::debug!("devices: {addr} via {:?}: {e}", via.map(|v| v.name));
                    last_error = format!("Couldn't reach it. {}", friendly(&e));
                    continue;
                }
            };
            let tls = match timeout(STEP_TIMEOUT.min(left), self.connector.connect(wire::server_name(), tcp)).await {
                Ok(Ok(tls)) => tls,
                Ok(Err(e)) => {
                    log::warn!("devices: TLS with {addr} failed: {e}");
                    last_error = friendly(&e);
                    continue;
                }
                Err(_) => {
                    last_error = NO_ANSWER.into();
                    continue;
                }
            };
            if wire::peer_id(tls.get_ref().1.peer_certificates()).as_deref() != Some(id) {
                log::warn!("devices: another device answered at {addr}");
                impostor = true;
                continue;
            }
            // From here on it is the right device: its errors count.
            let mut tls = Tls::from(tls);
            send(&mut tls, &Msg::Hello { v: wire::VERSION, name: self.name() })
                .await
                .map_err(|e| friendly(&e))?;
            let name = match timeout(STEP_TIMEOUT, recv(&mut tls)).await {
                Ok(Ok(Msg::Hello { v, name })) if v == wire::VERSION => peer_name(&name),
                Ok(Ok(Msg::Hello { .. })) => return Err(OTHER_VERSION.into()),
                Ok(Ok(Msg::Error { message })) => return Err(peer_text(&message)),
                Ok(Ok(_)) => return Err("Unexpected answer.".into()),
                Ok(Err(e)) => return Err(friendly(&e)),
                Err(_) => return Err(NO_ANSWER.into()),
            };
            self.last_good.lock().unwrap().insert(id.to_string(), addr);
            self.update_linked_name(id, &name);
            return Ok((tls, name));
        }
        if impostor {
            return Err("Another device answered at its address.".into());
        }
        Err(last_error)
    }

    /// Keeps a linked device's name as it gave it in its (authenticated)
    /// hello.
    fn update_linked_name(&self, id: &str, name: &str) {
        if name.is_empty() {
            return;
        }
        let mut store = self.store.lock().unwrap();
        if store.linked.iter().any(|d| d.id == id && d.name != name) {
            store.link(id, name);
            self.save(&store).ok();
            drop(store);
            self.hooks.changed();
        }
    }

    /// Sends `url` to the linked device `id`, whose picker then opens.
    #[cfg(test)]
    pub async fn send_link(self: &Arc<Self>, id: &str, url: &str) -> Result<(), String> {
        self.send_link_with_ports(id, url, &[]).await
    }

    /// Sends `url` to the linked device `id`, forwarding the ports it needs
    /// (`forward::ports_in`) plus `extra_ports` (a login whose callback isn't
    /// in the link).
    pub async fn send_link_with_ports(self: &Arc<Self>, id: &str, url: &str, extra_ports: &[u16]) -> Result<(), String> {
        let Some(url) = web_url(url) else {
            return Err("Only web links can be sent.".into());
        };
        let mut ports = forward::ports_in(&url);
        for &port in extra_ports {
            forward::add(&mut ports, port, forward::Kind::Callback);
        }
        if ports.len() > forward::MAX_PORTS {
            return Err(format!("At most {} ports can be forwarded with a link.", forward::MAX_PORTS));
        }
        // The message around the link takes a few dozen bytes more.
        if url.as_str().len() > wire::MAX_LEN - 1024 {
            return Err("This link is too long to send to another device (over 63 KB).".into());
        }
        if !self.store.lock().unwrap().is_linked(id) {
            return Err("That device isn't linked.".into());
        }
        let (offers, new_grants) = self.grant_ports(id, &ports);
        let sent = self.send_open_link(id, url.as_str(), offers).await;
        if sent.is_err() {
            // Not opened there: the new grants have no use.
            self.revoke(&new_grants);
        }
        sent
    }

    async fn send_open_link(self: &Arc<Self>, id: &str, url: &str, forwards: Vec<forward::Offer>) -> Result<(), String> {
        let (mut tls, name) = self.connect(id).await?;
        send(&mut tls, &Msg::OpenLink { url: url.to_string(), forwards })
            .await
            .map_err(|e| friendly(&e))?;
        match timeout(STEP_TIMEOUT, recv(&mut tls)).await {
            Ok(Ok(Msg::NotLinked)) => {
                // It unlinked while this side was offline. The connection is
                // pinned to its certificate, so this really comes from it.
                {
                    let mut store = self.store.lock().unwrap();
                    store.unlink(id);
                    self.save(&store).ok();
                }
                self.drop_forwards_of(id);
                self.update_running();
                self.hooks.changed();
                Err(format!(
                    "{name} unlinked this computer, so it was removed here too. Link them again to send links."
                ))
            }
            other => answer_from(other),
        }
    }

    /// Asks the device `id` to link. It shows a code, which goes to `finish_link`.
    /// Nothing is locked while it waits, so Cancel works at any time.
    pub async fn start_link(&self, id: &str) -> Result<(), String> {
        let name = self.device_name(id);
        self.start_link_with(id).await.map_err(|e| name_the_device(e, &name))
    }

    async fn start_link_with(&self, id: &str) -> Result<(), String> {
        let generation = {
            let mut generation = self.outgoing_generation.lock().unwrap();
            *generation += 1;
            *self.outgoing.lock().unwrap() = None;
            *generation
        };
        let (mut tls, name) = self.connect(id).await?;
        send(&mut tls, &Msg::PairStart).await.map_err(|e| friendly(&e))?;
        match timeout(STEP_TIMEOUT, recv(&mut tls)).await {
            Ok(Ok(Msg::PairCodeShown)) => {
                let current = self.outgoing_generation.lock().unwrap();
                if *current != generation {
                    return Err("Linking was cancelled.".into());
                }
                *self.outgoing.lock().unwrap() = Some(Outgoing {
                    peer_id: id.to_string(),
                    peer_name: name,
                    stream: tls,
                });
                Ok(())
            }
            Ok(Ok(Msg::Error { message })) => Err(peer_text(&message)),
            Ok(Ok(_)) => Err("Unexpected answer.".into()),
            Ok(Err(e)) => Err(friendly(&e)),
            Err(_) => Err(NO_ANSWER.into()),
        }
    }

    /// Links with the device from `start_link` using the code it showed.
    pub async fn finish_link(self: &Arc<Self>, code: &str) -> Result<(), String> {
        let mut out = self.outgoing.lock().unwrap().take().ok_or("Start linking again.")?;
        timeout(
            STEP_TIMEOUT,
            pairing::initiate(&mut out.stream, code, &self.me.id, &out.peer_id),
        )
        .await
        .map_err(|_| NO_ANSWER.to_string())
        .and_then(|done| done.map_err(|e| friendly(&e)))
        .map_err(|e| format!("{} Start linking again.", name_the_device(e, &out.peer_name)))?;

        let mut store = self.store.lock().unwrap();
        store.link(&out.peer_id, &out.peer_name);
        let saved = self.save(&store);
        drop(store);
        self.update_running();
        self.hooks.changed();
        saved
    }

    /// The name to show for the device `id`: as linked, or as found.
    fn device_name(&self, id: &str) -> String {
        if let Some(device) = self.store.lock().unwrap().linked.iter().find(|d| d.id == id) {
            return device.name.clone();
        }
        self.peers
            .lock()
            .unwrap()
            .values()
            .find(|p| p.id == id && !p.name.is_empty())
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "the other computer".into())
    }

    /// Stops linking from this side, also while `start_link` still waits.
    pub fn cancel_link(&self) {
        *self.outgoing_generation.lock().unwrap() += 1;
        *self.outgoing.lock().unwrap() = None;
    }

    /// Forgets the device `id` and tells it, if it's online.
    /// Unlinks the device `id` here and tells it. If it can't be told now
    /// (it is offline), it is told when it shows up again, for up to
    /// `UNLINK_PENDING_DAYS`; until then this device stays on the network.
    pub async fn unlink(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let saved = {
            let mut store = self.store.lock().unwrap();
            store.unlink_and_tell(id, identity::now_secs());
            self.save(&store)
        };
        self.drop_forwards_of(id);
        self.hooks.changed();
        self.tell_unlinked(id, true).await;
        self.update_running();
        saved
    }

    /// Tells the unlinked device `id` that it was unlinked, and forgets the
    /// pending unlink once it knows. `now`: also if it was tried a moment
    /// ago. Returns whether it was told.
    async fn tell_unlinked(self: &Arc<Self>, id: &str, now: bool) -> bool {
        {
            let mut tries = self.unlink_tries.lock().unwrap();
            if let Some(last) = tries.get(id) {
                if last.busy || (!now && last.at.elapsed() < UNLINK_RETRY) {
                    return false;
                }
            }
            tries.insert(id.to_string(), UnlinkTry { busy: true, at: Instant::now() });
        }
        let told = async {
            let (mut tls, _) = self.connect(id).await.ok()?;
            // Linked again while this dialed: the new link wins.
            if !self.store.lock().unwrap().is_unlinking(id, identity::now_secs()) {
                return None;
            }
            send(&mut tls, &Msg::Unlink).await.ok()?;
            answer(&mut tls).await.ok()
        }
        .await
        .is_some();
        self.unlink_tries.lock().unwrap().insert(id.to_string(), UnlinkTry { busy: false, at: Instant::now() });
        if told {
            log::info!("devices: told an unlinked device");
            self.unlink_told(id);
        }
        told
    }

    /// The unlinked device `id` knows now (or no longer has to be told).
    fn unlink_told(self: &Arc<Self>, id: &str) {
        let dropped = {
            let mut store = self.store.lock().unwrap();
            let dropped = store.drop_unlinking(identity::now_secs(), Some(id));
            if dropped {
                self.save(&store).ok();
            }
            dropped
        };
        if dropped {
            self.unlink_tries.lock().unwrap().remove(id);
            self.update_running();
        }
    }

    /// Run at every address check: drops unlinks that waited too long, and
    /// tries again to tell unlinked devices that are online.
    async fn retry_unlinks(self: Arc<Self>) {
        let now = identity::now_secs();
        let (expired, waiting) = {
            let mut store = self.store.lock().unwrap();
            let expired = store.drop_unlinking(now, None);
            if expired {
                self.save(&store).ok();
            }
            let waiting: Vec<String> = store.unlinking.iter().map(|p| p.id.clone()).collect();
            (expired, waiting)
        };
        if expired {
            self.update_running();
        }
        for id in waiting {
            let online = self.peers.lock().unwrap().values().any(|p| p.id == id);
            if online {
                self.tell_unlinked(&id, false).await;
            }
        }
    }

    // ---- Incoming ----

    /// Hands each connection on `listener` to `handle`. Holds the service
    /// weakly, so a running listener doesn't keep it alive.
    async fn serve(service: Weak<Self>, listener: TcpListener) {
        let mut backoff = ACCEPT_BACKOFF_MIN;
        loop {
            let (tcp, from) = match listener.accept().await {
                Ok(accepted) => {
                    backoff = ACCEPT_BACKOFF_MIN;
                    accepted
                }
                Err(e) => {
                    // E.g. out of file handles: wait instead of spinning.
                    log::warn!("devices: accept failed: {e}");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(ACCEPT_BACKOFF_MAX);
                    continue;
                }
            };
            let Some(service) = service.upgrade() else {
                return;
            };
            let Some(ip_slot) = IpSlot::take(&service.per_ip, from.ip()) else {
                log::debug!("devices: too many connections from {}, dropping one", from.ip());
                continue;
            };
            let Ok(permit) = service.handlers.clone().try_acquire_owned() else {
                log::debug!("devices: too many connections, dropping the one from {from}");
                continue;
            };
            tokio::spawn(async move {
                match timeout(CONNECTION_TIMEOUT, service.handle(tcp)).await {
                    // A forwarded connection may stay open long: it no
                    // longer counts toward the handshake limits.
                    Ok(Ok(Some(pipe))) => {
                        drop(permit);
                        drop(ip_slot);
                        pipe.run().await;
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => log::debug!("devices: connection from {from}: {e}"),
                    Err(_) => log::debug!("devices: connection from {from} took too long"),
                }
            });
        }
    }

    /// This computer's local-network addresses (tests can set them).
    fn lan_addrs(&self) -> Vec<net::LanAddr> {
        if self.testing {
            if let Some(addrs) = self.test_addrs.lock().unwrap().clone() {
                return addrs;
            }
        }
        net::lan_addrs()
    }

    /// This computer's adapters (tests can set the local-network ones).
    fn adapters(&self) -> net::Adapters {
        if self.testing {
            if let Some(lan) = self.test_addrs.lock().unwrap().clone() {
                return net::Adapters { lan, skipped: Vec::new() };
            }
        }
        net::adapters()
    }

    /// Whether a connection from `remote` that came in on `local` (our
    /// side) may be handled (see `net::accepts`): only on a local-network
    /// address, and not from a tunnel's network or the internet. The
    /// listeners only take local-network addresses, but an address can move
    /// to another adapter after it was bound, and macOS may not apply a
    /// listener's adapter binding to incoming connections; checking the
    /// sender's address works everywhere. Loopback only in tests.
    fn accepts(&self, local: SocketAddr, remote: SocketAddr) -> bool {
        let loopback_ok = self.allow_loopback.load(std::sync::atomic::Ordering::Relaxed);
        let adapters = self.adapters();
        (loopback_ok && local.ip().is_loopback() && remote.ip().is_loopback())
            || net::accepts(local.ip(), remote.ip(), &adapters.lan, &adapters.skipped)
    }

    /// Answers one connection. A forwarded connection comes back as a pipe
    /// to run outside the limits for handshakes (see `serve`).
    async fn handle(self: &Arc<Self>, tcp: TcpStream) -> io::Result<Option<forward::Pipe>> {
        if !self.accepts(tcp.local_addr()?, tcp.peer_addr()?) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not from the local network"));
        }
        let opening = tokio::time::Instant::now() + OPENING_TIMEOUT;
        let tls = tokio::time::timeout_at(opening, self.acceptor.accept(tcp)).await??;
        let peer_id = wire::peer_id(tls.get_ref().1.peer_certificates())
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no certificate"))?;
        let mut tls = Tls::from(tls);

        // Both sides say hello, so each learns the other's name over the
        // authenticated connection.
        send(&mut tls, &Msg::Hello { v: wire::VERSION, name: self.name() }).await?;
        let name = match tokio::time::timeout_at(opening, recv(&mut tls)).await?? {
            Msg::Hello { v, name } if v == wire::VERSION => peer_name(&name),
            Msg::Hello { .. } => return reply_error(&mut tls, OTHER_VERSION).await.map(|()| None),
            _ => return reply_error(&mut tls, "Unexpected message.").await.map(|()| None),
        };
        let linked = self.store.lock().unwrap().is_linked(&peer_id);
        if linked {
            self.update_linked_name(&peer_id, &name);
        }

        let msg = tokio::time::timeout_at(opening, recv(&mut tls)).await??;
        if let Msg::Forward { grant } = msg {
            return self.accept_forward(tls, &peer_id, &grant).await;
        }
        self.answer_message(tls, &peer_id, &name, linked, msg).await.map(|()| None)
    }

    async fn answer_message(self: &Arc<Self>, mut tls: Tls, peer_id: &str, name: &str, linked: bool, msg: Msg) -> io::Result<()> {
        let peer_id = peer_id.to_string();
        match msg {
            Msg::OpenLink { url, forwards } => {
                if !linked {
                    let sent = send(&mut tls, &Msg::NotLinked).await;
                    if sent.is_ok() {
                        // It unlinks itself on this answer.
                        self.unlink_told(&peer_id);
                    }
                    return sent;
                }
                let Some(url) = web_url(&url) else {
                    return reply_error(&mut tls, "Only web links can be opened.").await;
                };
                // Listening before the link opens, so its first request
                // already reaches the other device.
                if let Err(message) = self.open_forwards(&peer_id, &forwards).await {
                    log::info!("devices: didn't open a link from {name}: {message}");
                    return reply_error(&mut tls, &message).await;
                }
                // The parsed form: what was checked is what opens.
                self.hooks.open_link(url.as_str());
                send(&mut tls, &Msg::Ok).await
            }
            Msg::Unlink => {
                let unlinking = self.store.lock().unwrap().is_unlinking(&peer_id, identity::now_secs());
                if linked || unlinking {
                    let mut store = self.store.lock().unwrap();
                    store.unlink(&peer_id);
                    self.save(&store).ok();
                    drop(store);
                    self.drop_forwards_of(&peer_id);
                    self.hooks.changed();
                }
                let sent = send(&mut tls, &Msg::Ok).await;
                self.update_running();
                sent
            }
            Msg::StopForward { grant } => {
                self.forward_stopped_by(&peer_id, &grant);
                send(&mut tls, &Msg::Ok).await
            }
            Msg::PairStart => self.respond_link(tls, &peer_id, name).await,
            _ => reply_error(&mut tls, "Unexpected message.").await,
        }
    }

    /// Another device asks to link: only while "Allow linking" is on, one
    /// at a time, and the window closes after `MAX_WRONG_CODES` failed tries,
    /// so the 6-digit code can't be guessed by trying.
    async fn respond_link(self: &Arc<Self>, mut tls: Tls, peer_id: &str, peer_name: &str) -> io::Result<()> {
        let cancel = Arc::new(tokio::sync::Notify::new());
        // Checked and taken under one lock, so a window that closes meanwhile
        // can't leave a code showing.
        let refusal = {
            let mut window = self.link_window.lock().unwrap();
            if !window.is_open() {
                Some(format!(
                    "{} isn't accepting links: open Devices on it and turn on Allow linking.",
                    self.name()
                ))
            } else if window.incoming.is_some() {
                Some("It is already linking with another device. Try again in a moment.".to_string())
            } else {
                window.incoming = Some(Incoming { cancel: cancel.clone() });
                None
            }
        };
        if let Some(refusal) = refusal {
            return reply_error(&mut tls, &refusal).await;
        }
        let mut guard = IncomingGuard { service: self, outcome: Outcome::Failed };
        let code = pairing::new_code();
        self.hooks.show_code(peer_name, &code);

        let result = async {
            send(&mut tls, &Msg::PairCodeShown).await?;
            tokio::select! {
                done = timeout(CODE_TIMEOUT, pairing::respond(&mut tls, &code, &self.me.id, peer_id)) => done?,
                _ = cancel.notified() => Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled here")),
            }
        }
        .await;

        let stopped = matches!(&result, Err(e) if e.kind() == io::ErrorKind::Interrupted);
        guard.outcome = match &result {
            Ok(()) => Outcome::Linked,
            Err(_) if stopped => Outcome::Stopped,
            Err(_) => Outcome::Failed,
        };
        if result.is_ok() {
            let mut store = self.store.lock().unwrap();
            store.link(peer_id, peer_name);
            self.save(&store).ok();
            drop(store);
            // One link per "Allow linking".
            self.close_link_window();
        }
        // Counts the try and clears the code before the slow goodbye below.
        drop(guard);
        if stopped {
            let message = format!("{} stopped linking. Start linking again.", self.name());
            reply_error(&mut tls, &message).await.ok();
            linger(&mut tls).await;
        }
        result?;
        self.update_running();
        self.hooks.changed();
        Ok(())
    }
}

/// A device name fit to show and announce: without control or bidi
/// characters (which could make it look like another text), with single
/// spaces, at most `MAX_NAME_BYTES` long. Names from other devices go through
/// it too.
pub(crate) fn clean_name(raw: &str) -> String {
    clean_text(raw, MAX_NAME_BYTES)
}

/// `raw` on one line, without hidden characters, at most `max` bytes.
fn clean_text(raw: &str, max: usize) -> String {
    let mut name = String::new();
    for word in raw
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|w| w.chars().filter(|c| !is_hidden_char(*c)).collect::<String>())
        .filter(|w| !w.is_empty())
    {
        let sep = if name.is_empty() { "" } else { " " };
        if name.len() + sep.len() + word.len() > max {
            // Cut the last word at a character boundary.
            let room = max.saturating_sub(name.len() + sep.len());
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

/// The name another device gave in its hello, cleaned, or a stand-in.
fn peer_name(raw: &str) -> String {
    let name = clean_name(raw);
    if name.is_empty() {
        "Unnamed computer".into()
    } else {
        name
    }
}

/// An error message another device sent, cleaned like a name (it is shown
/// as is), or a stand-in.
fn peer_text(raw: &str) -> String {
    let text = clean_text(raw, MAX_PEER_TEXT_BYTES);
    if text.is_empty() {
        "It reported an error.".into()
    } else {
        text
    }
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

/// What to tell the user about a failed network step. The raw error goes to
/// the log; the user gets a sentence.
fn friendly(e: &io::Error) -> String {
    use io::ErrorKind::*;
    log::debug!("devices: {e:?}");
    if let Some(said) = e.get_ref().and_then(|inner| inner.downcast_ref::<wire::PeerSaid>()) {
        return peer_text(&said.0);
    }
    if e.get_ref().is_some_and(|inner| inner.is::<pairing::WrongCode>()) {
        return pairing::WrongCode.to_string();
    }
    if e.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) {
        return "The secure connection failed. Try again, or link the devices again.".into();
    }
    match e.kind() {
        PermissionDenied => "This computer blocked the connection. Check its firewall.".into(),
        TimedOut | WouldBlock => NO_ANSWER.into(),
        ConnectionRefused => "It refused the connection. Check that LinkLane is running on it.".into(),
        ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof | NotConnected => {
            "The connection was cut off.".into()
        }
        HostUnreachable | NetworkUnreachable | AddrNotAvailable | NetworkDown => {
            "It can't be reached from this network.".into()
        }
        InvalidData => "It sent something this LinkLane doesn't understand. Update LinkLane on both devices.".into(),
        _ => "Something went wrong on the network.".into(),
    }
}

/// Why linked devices didn't start, in a sentence for the Devices tab.
pub fn start_error(e: &io::Error) -> String {
    let why = match e.get_ref().and_then(|inner| inner.downcast_ref::<identity::Unreadable>()) {
        Some(file) if e.kind() == io::ErrorKind::PermissionDenied => {
            format!("LinkLane isn't allowed to read {}.", file.path.display())
        }
        Some(file) => format!("{} can't be read right now; another program may be using it.", file.path.display()),
        None if e.kind() == io::ErrorKind::PermissionDenied => {
            "LinkLane isn't allowed to use its settings folder.".into()
        }
        None => "Its files couldn't be read or written.".into(),
    };
    format!("Linked devices didn't start. {why} Restart LinkLane to try again.")
}

/// "It didn't answer in time." with the device's name in it.
fn name_the_device(error: String, name: &str) -> String {
    if error == NO_ANSWER {
        format!("Couldn't reach {name}: it didn't answer in time.")
    } else {
        error
    }
}

async fn answer(tls: &mut Tls) -> Result<(), String> {
    answer_from(timeout(STEP_TIMEOUT, recv(tls)).await)
}

fn answer_from(received: Result<io::Result<Msg>, tokio::time::error::Elapsed>) -> Result<(), String> {
    match received {
        Ok(Ok(Msg::Ok)) => Ok(()),
        Ok(Ok(Msg::Error { message })) => Err(peer_text(&message)),
        Ok(Ok(_)) => Err("Unexpected answer.".into()),
        Ok(Err(e)) => Err(friendly(&e)),
        Err(_) => Err(NO_ANSWER.into()),
    }
}

/// Closes our side and waits briefly for the other side to read what was
/// sent and close too. Closing with unread data in the buffer resets the
/// connection, and the other side may then lose the last message.
async fn linger(tls: &mut Tls) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tls.shutdown().await.ok();
    let mut sink = [0u8; 1024];
    let drain = async { while matches!(tls.read(&mut sink).await, Ok(n) if n > 0) {} };
    timeout(Duration::from_secs(2), drain).await.ok();
}

async fn reply_error(tls: &mut Tls, message: &str) -> io::Result<()> {
    send(tls, &Msg::Error { message: message.into() }).await
}

/// Longest wait for mDNS goodbyes (each takes up to a second).
const GOODBYE_WAIT: Duration = Duration::from_secs(2);

/// mDNS goodbyes being sent on their own threads.
#[derive(Default)]
struct Goodbyes {
    pending: Mutex<usize>,
    done: std::sync::Condvar,
}

impl Goodbyes {
    /// Runs `goodbye` on its own thread.
    fn send(self: &Arc<Self>, goodbye: impl FnOnce() + Send + 'static) {
        *self.pending.lock().unwrap() += 1;
        let this = self.clone();
        std::thread::spawn(move || {
            goodbye();
            *this.pending.lock().unwrap() -= 1;
            this.done.notify_all();
        });
    }

    fn pending(&self) -> bool {
        *self.pending.lock().unwrap() > 0
    }

    /// Waits until all are sent, or `max` passed.
    fn wait(&self, max: Duration) {
        let pending = self.pending.lock().unwrap();
        let _ = self.done.wait_timeout_while(pending, max, |n| *n > 0);
    }
}

/// Telling an unlinked device (`Service::tell_unlinked`).
struct UnlinkTry {
    busy: bool,
    at: Instant,
}

/// A listener's address: the same IP on another adapter is another one.
type AddrKey = (Ipv4Addr, Option<u32>);

fn addr_key(addr: &net::LanAddr) -> AddrKey {
    (addr.ip, addr.index)
}

fn bound_port(bound: &[(net::LanAddr, TcpListener)]) -> Option<u16> {
    bound.first().and_then(|(_, l)| l.local_addr().ok()).map(|a| a.port())
}

/// One of the connections from an address (`MAX_CONNECTIONS_PER_IP`);
/// given back when dropped.
struct IpSlot {
    counts: Arc<Mutex<HashMap<std::net::IpAddr, usize>>>,
    ip: std::net::IpAddr,
}

impl IpSlot {
    fn take(counts: &Arc<Mutex<HashMap<std::net::IpAddr, usize>>>, ip: std::net::IpAddr) -> Option<IpSlot> {
        let mut map = counts.lock().unwrap();
        let count = map.entry(ip).or_insert(0);
        if *count >= MAX_CONNECTIONS_PER_IP {
            return None;
        }
        *count += 1;
        Some(IpSlot { counts: counts.clone(), ip })
    }
}

impl Drop for IpSlot {
    fn drop(&mut self) {
        let mut map = self.counts.lock().unwrap();
        if let Some(count) = map.get_mut(&self.ip) {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

/// One run's listener tasks by address; dropping it stops them (not the
/// connections they handed on).
#[derive(Default)]
struct Serving(HashMap<AddrKey, tokio::task::JoinHandle<()>>);

impl Serving {
    /// Stops one listener and waits until its socket is closed.
    async fn stop(&mut self, key: AddrKey) {
        if let Some(task) = self.0.remove(&key) {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        for task in self.0.values() {
            task.abort();
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Withdraws the device from mDNS when Tauri cleans up before quitting,
/// which also happens right before the Windows updater ends the process
/// without a `RunEvent::Exit`. Kept in the app's resource table, which that
/// cleanup empties.
pub struct ShutdownGuard(pub Arc<Service>);

impl tauri::Resource for ShutdownGuard {}

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        self.0.stop_for_good();
    }
}

#[cfg(test)]
mod tests;
