//! Two device services on 127.0.0.1 linking and sending links.

use super::*;

#[derive(Default)]
struct TestHooks {
    opened: Mutex<Vec<String>>,
    code: Mutex<Option<String>>,
    changes: std::sync::atomic::AtomicUsize,
    /// The service, to look at it when a hook is called.
    service: Mutex<std::sync::Weak<Service>>,
    /// (failed tries, locked, a request still open) whenever a code is done.
    at_code_done: Mutex<Vec<(u32, bool, bool)>>,
}

impl Hooks for TestHooks {
    fn open_link(&self, url: &str) {
        self.opened.lock().unwrap().push(url.to_string());
    }
    fn show_code(&self, _from: &str, code: &str) {
        *self.code.lock().unwrap() = Some(code.to_string());
    }
    fn code_done(&self) {
        if let Some(service) = self.service.lock().unwrap().upgrade() {
            let window = service.link_window.lock().unwrap();
            let seen = (window.failed, window.locked, window.incoming.is_some());
            self.at_code_done.lock().unwrap().push(seen);
        }
    }
    fn changed(&self) {
        self.changes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

struct Device {
    service: Arc<Service>,
    hooks: Arc<TestHooks>,
    port: u16,
    dir: PathBuf,
}

impl Drop for Device {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

async fn device(name: &str) -> Device {
    let dir = std::env::temp_dir().join(format!("linklane-dev-{}-{}-{}", name, std::process::id(), rand::random::<u32>()));
    let hooks = Arc::new(TestHooks::default());
    let service = Service::build(dir.clone(), hooks.clone(), true).unwrap();
    *hooks.service.lock().unwrap() = Arc::downgrade(&service);
    service.set_name(name).unwrap();
    service.store.lock().unwrap().port = Some(0); // any free port
    // With the Devices tab open it listens (on 127.0.0.1 in tests).
    service.set_devices_tab(true);
    let listening = || *service.listening_port.lock().unwrap();
    assert!(eventually(|| listening().is_some()).await);
    let port = listening().unwrap();
    Device { service, hooks, port, dir }
}

/// Lets `a` find `b`, as mDNS would.
fn introduce(a: &Device, b: &Device) {
    a.service.set_peer(
        format!("{}.test", b.service.my_id()),
        Peer {
            id: b.service.my_id().to_string(),
            name: b.service.name(),
            addrs: vec![Ipv4Addr::LOCALHOST],
            port: b.port,
        },
    );
}

async fn eventually(check: impl Fn() -> bool) -> bool {
    for _ in 0..100 {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

async fn link(a: &Device, b: &Device) {
    b.service.allow_linking(true).unwrap();
    a.service.start_link(b.service.my_id()).await.unwrap();
    let code = b.hooks.code.lock().unwrap().clone().unwrap();
    a.service.finish_link(&code).await.unwrap();
    let a_id = a.service.my_id().to_string();
    assert!(eventually(|| b.service.store.lock().unwrap().is_linked(&a_id)).await);
}

#[tokio::test]
async fn links_with_the_code_and_sends_a_link() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;

    let view = a.service.view();
    assert_eq!(view.linked.len(), 1);
    assert_eq!(view.linked[0].name, "PC");
    assert!(view.linked[0].online);
    assert_eq!(b.service.view().linked[0].name, "Mac");

    a.service.send_link(b.service.my_id(), "https://example.com/?q=1").await.unwrap();
    assert_eq!(*b.hooks.opened.lock().unwrap(), ["https://example.com/?q=1"]);
}

#[tokio::test]
async fn a_wrong_code_links_nothing() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    b.service.allow_linking(true).unwrap();
    try_wrong_code(&a, &b).await;

    assert!(a.service.view().linked.is_empty());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(b.service.view().linked.is_empty());
    // The shown code is gone, so another try can start.
    assert!(!showing_code(&b));
}

#[tokio::test]
async fn refuses_links_from_a_device_it_isnt_linked_with() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    // a thinks it is linked, b never agreed (or unlinked while a was away).
    a.service.store.lock().unwrap().link(b.service.my_id(), "PC");
    let err = a.service.send_link(b.service.my_id(), "https://example.com").await.unwrap_err();
    assert!(err.contains("PC unlinked this computer"), "{err}");
    assert!(b.hooks.opened.lock().unwrap().is_empty());
    // a drops b, on disk too.
    assert!(a.service.view().linked.is_empty());
    assert!(identity::Store::load(&a.dir).unwrap().linked.is_empty());
}

#[tokio::test]
async fn an_unlink_while_offline_reaches_the_other_side_later() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    introduce(&b, &a);
    link(&a, &b).await;
    // b unlinks while a is away: only b forgets.
    b.service.peers.lock().unwrap().clear();
    b.service.unlink(a.service.my_id()).await.unwrap();
    assert_eq!(a.service.view().linked.len(), 1);
    // a's next send tells it.
    assert!(a.service.send_link(b.service.my_id(), "https://example.com").await.is_err());
    assert!(a.service.view().linked.is_empty());
}

/// The last link, unlinked while the other device is offline, and the tab
/// closed: this side goes offline (a device that never comes back mustn't
/// keep it online), and tells the other one when both are online again.
#[tokio::test]
async fn an_unlink_reaches_an_offline_device_when_it_shows_up() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    b.service.set_devices_tab(false);
    // b goes away.
    b.service.shutdown();
    a.service.unlink(b.service.my_id()).await.unwrap();
    a.service.set_devices_tab(false);
    assert!(a.service.view().linked.is_empty());
    assert!(!a.service.running());
    assert_eq!(identity::Store::load(&a.dir).unwrap().unlinking.len(), 1);
    assert_eq!(b.service.view().linked.len(), 1);

    // a is online again (the tab opened), b comes back (still linked, so it
    // goes online) and a sees it.
    a.service.set_devices_tab(true);
    b.service.update_running();
    let port = || *b.service.listening_port.lock().unwrap();
    assert!(eventually(|| port().is_some()).await);
    a.service.set_peer(
        format!("{}.test", b.service.my_id()),
        Peer { id: b.service.my_id().to_string(), name: "PC".into(), addrs: vec![Ipv4Addr::LOCALHOST], port: port().unwrap() },
    );
    assert!(eventually(|| b.service.view().linked.is_empty()).await);
    assert!(eventually(|| !b.service.running()).await);
    assert!(eventually(|| a.service.store.lock().unwrap().unlinking.is_empty()).await);
    assert!(identity::Store::load(&a.dir).unwrap().unlinking.is_empty());
    a.service.set_devices_tab(false);
    assert!(!a.service.running());
}

/// mDNS repeating the record of an unlinked device that doesn't answer
/// doesn't make it try again each time.
#[tokio::test]
async fn repeated_sightings_dont_retell_at_once() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    b.service.shutdown();
    a.service.unlink(b.service.my_id()).await.unwrap();
    let last_try = || a.service.unlink_tries.lock().unwrap().get(b.service.my_id()).map(|t| (t.busy, t.at));
    let tried = last_try().unwrap();
    introduce(&a, &b); // the same record again
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(last_try(), Some(tried));
}

/// A device linked again while an unlink was on its way isn't sent the
/// unlink: the new link wins.
#[tokio::test]
async fn a_link_made_meanwhile_isnt_undone() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // As if unlinked and linked again while the tell was dialing.
    assert!(!a.service.tell_unlinked(b.service.my_id(), true).await);
    assert_eq!(b.service.view().linked.len(), 1);
    assert_eq!(a.service.view().linked.len(), 1);
}

/// An unlinked device that sends a link first learns it from the answer,
/// which also counts as telling it.
#[tokio::test]
async fn an_unlinked_device_that_sends_is_told_too() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    introduce(&b, &a);
    link(&a, &b).await;
    // a unlinks while it can't reach b.
    let peers = std::mem::take(&mut *a.service.peers.lock().unwrap());
    a.service.unlink(b.service.my_id()).await.unwrap();
    assert!(a.service.store.lock().unwrap().is_unlinking(b.service.my_id(), identity::now_secs()));
    assert!(b.service.send_link(a.service.my_id(), "https://example.com").await.is_err());
    assert!(b.service.view().linked.is_empty());
    assert!(a.service.store.lock().unwrap().unlinking.is_empty());
    drop(peers);
}

#[tokio::test]
async fn refuses_non_web_links() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    assert!(a.service.send_link(b.service.my_id(), "file:///etc/passwd").await.is_err());
    assert!(b.hooks.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unlinking_tells_the_other_device() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    a.service.unlink(b.service.my_id()).await.unwrap();
    assert!(a.service.view().linked.is_empty());
    assert!(b.service.view().linked.is_empty());
}

#[tokio::test]
async fn refuses_another_device_at_the_address() {
    let (a, b, c) = (device("Mac").await, device("PC").await, device("Other").await);
    // a expects b, but c answers at that address.
    a.service.set_peer(
        "b.test".into(),
        Peer {
            id: b.service.my_id().to_string(),
            name: "PC".into(),
            addrs: vec![Ipv4Addr::LOCALHOST],
            port: c.port,
        },
    );
    let err = a.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("Another device"), "{err}");
    assert!(c.hooks.code.lock().unwrap().is_none());

    // Also when an address tried after it fails in another way.
    a.service.set_peer(
        "b.test".into(),
        Peer {
            id: b.service.my_id().to_string(),
            name: "PC".into(),
            addrs: vec![Ipv4Addr::LOCALHOST, Ipv4Addr::new(127, 0, 0, 2)],
            port: c.port,
        },
    );
    let err = a.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("Another device"), "{err}");
}

#[tokio::test]
async fn listens_on_the_chosen_port_or_a_free_one() {
    let d = device("Mac").await;
    let listening = || *d.service.listening_port.lock().unwrap();

    let free = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap().local_addr().unwrap().port();
    d.service.set_port(Some(free)).unwrap();
    assert!(eventually(|| listening() == Some(free)).await);
    assert_eq!(d.service.view().port, free);

    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    d.service.set_port(Some(taken_port)).unwrap();
    assert!(eventually(|| listening().is_some_and(|p| p != taken_port && p != free)).await);
    assert_eq!(d.service.view().port, taken_port);

    assert!(d.service.set_port(Some(80)).is_err());
}

fn loopback(ip: [u8; 4], index: Option<u32>, prefix: u32) -> net::LanAddr {
    let netmask = Ipv4Addr::from(u32::MAX.checked_shl(32 - prefix).unwrap_or(0));
    net::LanAddr { name: "lo".into(), ip: ip.into(), netmask, index }
}

/// Lets the listeners look at the addresses now, and waits until they did.
async fn check_addrs(d: &Device) {
    let checks = || d.service.addr_checks.load(std::sync::atomic::Ordering::SeqCst);
    let before = checks();
    d.service.recheck.notify_one();
    assert!(eventually(|| checks() > before).await);
}

fn accepts_on(ip: [u8; 4], port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&SocketAddr::from((ip, port)), Duration::from_secs(1)).is_ok()
}

#[tokio::test]
async fn keeps_its_port_when_the_network_changes() {
    let d = device("Mac").await;
    let listening = || *d.service.listening_port.lock().unwrap();
    let port = closed_port();
    d.service.set_port(Some(port)).unwrap();
    assert!(eventually(|| listening() == Some(port)).await);

    // The same address on another adapter: the old listener is closed
    // before the new one binds the port. Only lo0 (1) or no index: macOS binds
    // to the index (IP_BOUND_IF), and another real adapter refuses loopback.
    for index in [Some(1), None] {
        *d.service.test_addrs.lock().unwrap() = Some(vec![loopback([127, 0, 0, 1], index, 8)]);
        check_addrs(&d).await;
        assert_eq!(listening(), Some(port));
        assert!(accepts_on([127, 0, 0, 1], port));
    }
}

#[tokio::test]
async fn an_address_that_fails_leaves_the_others_listening() {
    let d = device("Mac").await;
    let listening = || *d.service.listening_port.lock().unwrap();
    // 192.0.2.1 isn't on this computer, so it can't be bound.
    *d.service.test_addrs.lock().unwrap() =
        Some(vec![loopback([192, 0, 2, 1], None, 8), loopback([127, 0, 0, 1], None, 8)]);
    let port = closed_port();
    d.service.set_port(Some(port)).unwrap();
    assert!(eventually(|| listening() == Some(port)).await);
    assert!(accepts_on([127, 0, 0, 1], port));
    // Tried again at every check, but logged once.
    let warnings = || d.service.bind_warnings.load(std::sync::atomic::Ordering::SeqCst);
    let logged = warnings();
    check_addrs(&d).await;
    check_addrs(&d).await;
    assert_eq!(warnings(), logged);
    assert!(logged >= 1);
}

/// An address whose port is taken stays on the chosen port (the others
/// keep listening on it) and is tried again at the next check. (macOS has
/// no 127.0.0.2 without setup.)
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn tries_a_taken_address_again() {
    let d = device("Mac").await;
    let listening = || *d.service.listening_port.lock().unwrap();
    let port = closed_port();
    // Bound but not listening: takes the port without accepting.
    let blocker = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    blocker.bind(&SocketAddr::from(([127, 0, 0, 2], port)).into()).unwrap();
    *d.service.test_addrs.lock().unwrap() =
        Some(vec![loopback([127, 0, 0, 1], None, 8), loopback([127, 0, 0, 2], None, 8)]);
    d.service.set_port(Some(port)).unwrap();
    assert!(eventually(|| listening() == Some(port)).await);
    assert!(!accepts_on([127, 0, 0, 2], port));

    drop(blocker);
    check_addrs(&d).await;
    assert_eq!(listening(), Some(port));
    assert!(accepts_on([127, 0, 0, 2], port));
    assert!(accepts_on([127, 0, 0, 1], port));
}

#[test]
fn cleans_device_names() {
    assert_eq!(clean_name("  Mac\u{202E}Book \n Pro\t "), "MacBook Pro");
    assert_eq!(clean_name("a\u{0007}b"), "a b");
    let long = clean_name(&"\u{e9}".repeat(200));
    assert!(long.len() <= MAX_NAME_BYTES && long.len() >= MAX_NAME_BYTES - 1, "{}", long.len());
    assert!(long.chars().all(|c| c == '\u{e9}'));
    assert_eq!(clean_name("\u{2066}\u{2069}"), "");
}

#[tokio::test]
async fn caps_and_cleans_names_from_other_devices() {
    let (a, b) = (device("Mac").await, device("PC").await);
    // What a modified LinkLane could send in its hello.
    a.service.store.lock().unwrap().name = Some(format!("Evil\u{202E}{}", "x".repeat(500)));
    introduce(&a, &b);
    link(&a, &b).await;
    let seen = b.service.view().linked[0].name.clone();
    assert!(seen.starts_with("Evilx") && seen.len() == MAX_NAME_BYTES, "{seen}");
}

#[tokio::test]
async fn says_when_a_link_is_too_long_to_send() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    let url = format!("https://example.com/?q={}", "a".repeat(70_000));
    let err = a.service.send_link(b.service.my_id(), &url).await.unwrap_err();
    assert!(err.contains("too long"), "{err}");
}

#[tokio::test]
async fn sends_and_opens_the_parsed_link() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    a.service.send_link(b.service.my_id(), " HTTPS://Example.COM/a b").await.unwrap();
    assert_eq!(*b.hooks.opened.lock().unwrap(), ["https://example.com/a%20b"]);
}

#[tokio::test]
async fn mdns_cant_rename_a_linked_device() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // Anyone can announce a record with b's id.
    a.service.set_peer(
        "fake|other.local.".into(),
        Peer {
            id: b.service.my_id().to_string(),
            name: "Fake".into(),
            addrs: vec![Ipv4Addr::LOCALHOST],
            port: closed_port(),
        },
    );
    assert_eq!(a.service.view().linked[0].name, "PC");
    let on_disk = identity::Store::load(&a.dir).unwrap();
    assert_eq!(on_disk.linked[0].name, "PC");

    // The real record still works next to the fake one.
    a.service.send_link(b.service.my_id(), "https://example.com").await.unwrap();

    // A rename reaches the other side through the hello.
    b.service.set_name("Big PC").unwrap();
    a.service.send_link(b.service.my_id(), "https://example.com").await.unwrap();
    assert_eq!(a.service.view().linked[0].name, "Big PC");
}

#[tokio::test]
async fn tries_a_capped_number_of_addresses() {
    let a = device("Mac").await;
    let id = "f".repeat(64);
    for i in 0..10 {
        a.service.set_peer(
            format!("fake{i}|x.local."),
            Peer { id: id.clone(), name: "Fake".into(), addrs: vec![Ipv4Addr::LOCALHOST], port: closed_port() },
        );
    }
    assert_eq!(a.service.dial_plan(&id).len(), MAX_DIAL_ADDRS);
}

/// A port nothing listens on, so connecting is refused at once.
fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    l.local_addr().unwrap().port()
}

#[test]
fn explains_why_it_didnt_start() {
    let dir = std::env::temp_dir().join(format!("linklane-dev-start-{}", rand::random::<u32>()));
    std::fs::create_dir_all(dir.join(identity::STORE_FILE)).unwrap();
    // A folder where devices.json should be can't be read.
    let e = Service::build(dir.clone(), Arc::new(TestHooks::default()), true).err().unwrap();
    let text = start_error(&e);
    assert!(text.starts_with("Linked devices didn't start. "), "{text}");
    assert!(text.contains("devices.json"), "{text}");
    assert!(!text.contains("..") && !text.contains("os error"), "{text}");
    std::fs::remove_dir_all(&dir).ok();

    let other = io::Error::new(io::ErrorKind::PermissionDenied, "os error 5");
    assert_eq!(
        start_error(&other),
        "Linked devices didn't start. LinkLane isn't allowed to use its settings folder. Restart LinkLane to try again."
    );
}

#[test]
fn names_the_device_that_didnt_answer() {
    assert_eq!(name_the_device(NO_ANSWER.into(), "PC"), "Couldn't reach PC: it didn't answer in time.");
    assert_eq!(name_the_device("The code didn't match.".into(), "PC"), "The code didn't match.");
}

/// A device that takes the connection but never answers is named in the
/// error. (Takes the 8-second dial budget.)
#[tokio::test]
async fn names_a_device_that_doesnt_answer_when_linking() {
    let a = device("Mac").await;
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((tcp, _)) = silent.accept().await {
            open.push(tcp);
        }
    });
    a.service.set_peer(
        "quiet.test".into(),
        Peer { id: "quiet".into(), name: "Quiet PC".into(), addrs: vec![Ipv4Addr::LOCALHOST], port },
    );
    let err = a.service.start_link("quiet").await.unwrap_err();
    assert_eq!(err, "Couldn't reach Quiet PC: it didn't answer in time.");
    held.abort();
}

#[test]
fn turns_network_errors_into_sentences() {
    let said = io::Error::other(wire::PeerSaid("The code didn't match.".into()));
    assert_eq!(friendly(&said), "The code didn't match.");
    // Another device's words are shown on one line, without hidden
    // characters, and not at any length.
    let said = io::Error::other(wire::PeerSaid(format!("Bad\n\u{202E}news {}", "x".repeat(1000))));
    let shown = friendly(&said);
    assert!(shown.starts_with("Bad news x") && shown.len() <= MAX_PEER_TEXT_BYTES, "{shown}");
    assert_eq!(friendly(&io::Error::other(wire::PeerSaid("\u{200B}".into()))), "It reported an error.");
    assert_eq!(answer_from(Ok(Ok(Msg::Error { message: "No\r\nway".into() }))), Err("No way".to_string()));
    let wrong = io::Error::other(pairing::WrongCode);
    assert_eq!(friendly(&wrong), "The code didn't match.");
    // Not our own text for a system error.
    let denied = io::Error::new(io::ErrorKind::PermissionDenied, "os error 13");
    assert!(!friendly(&denied).contains("os error"));
    let pipe = io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe (os error 32)");
    assert_eq!(friendly(&pipe), "The connection was cut off.");
    let tls = io::Error::new(io::ErrorKind::InvalidData, rustls::Error::DecryptError);
    assert!(friendly(&tls).starts_with("The secure connection failed."));
}

/// (From several addresses, as one may only hold a few; macOS has no
/// 127.0.0.2 and up without setup.)
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn drops_connections_over_the_limit() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // Idle connections that never start TLS.
    let mut idle = Vec::new();
    for i in 0..MAX_CONNECTIONS {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        let from = 2 + (i / MAX_CONNECTIONS_PER_IP) as u8;
        socket.bind(SocketAddr::from(([127, 0, 0, from], 0))).unwrap();
        idle.push(socket.connect(SocketAddr::from(([127, 0, 0, 1], b.port))).await.unwrap());
    }
    assert!(eventually(|| b.service.handlers.available_permits() == 0).await);
    assert!(a.service.send_link(b.service.my_id(), "https://example.com").await.is_err());
    assert!(b.hooks.opened.lock().unwrap().is_empty());

    drop(idle);
    assert!(eventually(|| b.service.handlers.available_permits() == MAX_CONNECTIONS).await);
    a.service.send_link(b.service.my_id(), "https://example.com").await.unwrap();
}

#[tokio::test]
async fn a_running_listener_doesnt_keep_the_service_alive() {
    let d = device("Mac").await;
    let weak = Arc::downgrade(&d.service);
    drop(d);
    assert!(eventually(|| weak.strong_count() == 0).await);
}

/// `a` asks `b` to link and types a wrong code.
async fn try_wrong_code(a: &Device, b: &Device) {
    a.service.start_link(b.service.my_id()).await.unwrap();
    let code = b.hooks.code.lock().unwrap().clone().unwrap();
    let wrong = if code == "000000" { "111111" } else { "000000" };
    let before = failed_tries(b);
    let err = a.service.finish_link(wrong).await.unwrap_err();
    assert!(err.contains("didn't match"), "{err}");
    // b counts it once its side of the connection ended.
    assert!(eventually(|| failed_tries(b) == before + 1).await);
}

fn failed_tries(d: &Device) -> u32 {
    d.service.link_window.lock().unwrap().failed
}

fn showing_code(d: &Device) -> bool {
    d.service.link_window.lock().unwrap().incoming.is_some()
}

#[tokio::test]
async fn refuses_to_link_unless_linking_is_allowed() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    let err = a.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("PC isn't accepting links"), "{err}");
    assert!(b.hooks.code.lock().unwrap().is_none());

    // Only from the open Devices tab.
    b.service.set_devices_tab(false);
    assert!(b.service.allow_linking(true).is_err());
}

#[tokio::test]
async fn stops_linking_after_three_wrong_codes() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    b.service.allow_linking(true).unwrap();
    for _ in 0..MAX_WRONG_CODES {
        try_wrong_code(&a, &b).await;
    }
    let view = b.service.view();
    assert!(!view.allow_linking && view.linking_locked);
    let err = a.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("isn't accepting links"), "{err}");

    // Turning it on again starts over.
    b.service.allow_linking(true).unwrap();
    assert!(!b.service.view().linking_locked);
    link(&a, &b).await;
}

#[tokio::test]
async fn allow_linking_turns_itself_off() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    *b.service.link_window_length.lock().unwrap() = Duration::from_millis(200);
    b.service.allow_linking(true).unwrap();
    assert!(b.service.view().allow_linking);
    let changes = || b.hooks.changes.load(std::sync::atomic::Ordering::Relaxed);
    let before = changes();
    assert!(eventually(|| !b.service.view().allow_linking).await);
    // The tab is told, so the switch turns off.
    assert!(eventually(|| changes() > before).await);
    assert!(a.service.start_link(b.service.my_id()).await.is_err());
    assert!(!b.service.view().linking_locked);
}

#[tokio::test]
async fn closing_the_tab_stops_linking_and_drops_the_code() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    b.service.allow_linking(true).unwrap();
    a.service.start_link(b.service.my_id()).await.unwrap();
    b.service.set_devices_tab(false);
    let err = a.service.finish_link("123456").await.unwrap_err();
    assert!(err.contains("PC stopped linking"), "{err}");
    assert!(!b.service.view().allow_linking);
    assert!(b.service.view().linked.is_empty());
}

#[tokio::test]
async fn the_asked_device_can_cancel() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    b.service.allow_linking(true).unwrap();
    a.service.start_link(b.service.my_id()).await.unwrap();
    b.service.cancel_incoming();
    assert!(eventually(|| !showing_code(&b)).await);
    let err = a.service.finish_link("123456").await.unwrap_err();
    assert!(err.contains("stopped linking"), "{err}");
    // "I didn't ask for this": linking turns off, and it isn't a failed try.
    assert!(!b.service.view().allow_linking);
    assert_eq!(failed_tries(&b), 0);
    let err = a.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("isn't accepting links"), "{err}");
}

#[tokio::test]
async fn refuses_a_second_device_while_showing_a_code() {
    let (a, b, c) = (device("Mac").await, device("PC").await, device("Other").await);
    introduce(&a, &b);
    introduce(&c, &b);
    b.service.allow_linking(true).unwrap();
    a.service.start_link(b.service.my_id()).await.unwrap();
    let err = c.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("already linking"), "{err}");
    // a's code still works.
    let code = b.hooks.code.lock().unwrap().clone().unwrap();
    a.service.finish_link(&code).await.unwrap();
}

#[tokio::test]
async fn is_on_the_network_only_while_linked_or_the_tab_is_open() {
    let (a, b) = (device("Mac").await, device("PC").await);
    let listening = |d: &Device| d.service.listening_port.lock().unwrap().is_some();

    // Tab closed, nothing linked: offline.
    a.service.set_devices_tab(false);
    assert!(!a.service.running() && !listening(&a));
    a.service.set_devices_tab(true);
    assert!(eventually(|| listening(&a)).await);

    // Linked: stays on with the tab closed, on both sides.
    introduce(&a, &b);
    link(&a, &b).await;
    a.service.set_devices_tab(false);
    b.service.set_devices_tab(false);
    assert!(a.service.running() && b.service.running());
    a.service.send_link(b.service.my_id(), "https://example.com").await.unwrap();

    // Unlinked: both go offline.
    a.service.unlink(b.service.my_id()).await.unwrap();
    assert!(!a.service.running());
    assert!(eventually(|| !b.service.running()).await);
    assert!(!listening(&a) && !listening(&b));

    // A port change while offline doesn't start it.
    a.service.set_port(Some(closed_port())).unwrap();
    assert!(!a.service.running());
}

#[tokio::test]
async fn stays_offline_once_stopped_for_good() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    a.service.stop_for_good();
    assert!(!a.service.running());
    // Nothing brings it back while the app quits.
    a.service.set_devices_tab(true);
    a.service.set_port(Some(closed_port())).unwrap();
    a.service.update_running();
    assert!(!a.service.running());
    assert!(a.service.view().listening_port.is_none());
}

#[test]
fn waits_for_goodbyes_a_bounded_time() {
    let goodbyes = Arc::new(Goodbyes::default());
    let sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = sent.clone();
    goodbyes.send(move || {
        std::thread::sleep(Duration::from_millis(200));
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(goodbyes.pending());
    goodbyes.wait(Duration::from_secs(5));
    assert!(sent.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!goodbyes.pending());

    // One that hangs doesn't hold up quitting for long.
    goodbyes.send(|| std::thread::sleep(Duration::from_secs(3)));
    let started = Instant::now();
    goodbyes.wait(Duration::from_millis(100));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn starts_offline_with_nothing_linked() {
    let dir = std::env::temp_dir().join(format!("linklane-dev-offline-{}", rand::random::<u32>()));
    let service = Service::build(dir.clone(), Arc::new(TestHooks::default()), true).unwrap();
    service.start();
    assert!(!service.running());
    drop(service);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn factory_reset_keeps_links() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    a.service.reset_preferences().unwrap();
    let store = identity::Store::load(&a.dir).unwrap();
    assert_eq!((store.name, store.port), (None, None));
    assert_eq!(store.linked.len(), 1);
    assert!(a.service.running());
}

#[tokio::test]
async fn the_receiver_refuses_non_web_links_too() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // A sender without its own check.
    let (mut tls, _) = a.service.connect(b.service.my_id()).await.unwrap();
    send(&mut tls, &Msg::OpenLink { url: "file:///etc/passwd".into(), forwards: vec![] }).await.unwrap();
    match recv(&mut tls).await.unwrap() {
        Msg::Error { message } => assert!(message.contains("Only web links"), "{message}"),
        other => panic!("{other:?}"),
    }
    assert!(b.hooks.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn drops_connections_that_dont_come_from_the_local_network() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // In normal use a loopback connection isn't from a LAN adapter.
    b.service.allow_loopback.store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(a.service.send_link(b.service.my_id(), "https://example.com").await.is_err());
    assert!(b.hooks.opened.lock().unwrap().is_empty());
    b.service.allow_linking(true).unwrap();
    let c = device("Other").await;
    introduce(&c, &b);
    assert!(c.service.start_link(b.service.my_id()).await.is_err());
}

/// A connection that comes in on a local-network address but from another
/// network that isn't private (here 127.0.0.2, outside B's 127.0.0.1/32) is
/// dropped. (macOS has no 127.0.0.2.)
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn drops_connections_from_another_network() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // B's local network is only 127.0.0.1 itself.
    b.service.allow_loopback.store(false, std::sync::atomic::Ordering::Relaxed);
    *b.service.test_addrs.lock().unwrap() = Some(vec![loopback([127, 0, 0, 1], None, 32)]);
    a.service.send_link(b.service.my_id(), "https://example.com/1").await.unwrap();
    // A sends from 127.0.0.2: to B's address, but from another network.
    *a.service.test_addrs.lock().unwrap() = Some(vec![loopback([127, 0, 0, 2], None, 8)]);
    assert!(a.service.send_link(b.service.my_id(), "https://example.com/2").await.is_err());
    assert_eq!(*b.hooks.opened.lock().unwrap(), ["https://example.com/1"]);
}

#[tokio::test]
async fn one_address_cant_take_every_connection() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    link(&a, &b).await;
    // Connections that never say anything hold their slots.
    let mut held = Vec::new();
    for _ in 0..MAX_CONNECTIONS_PER_IP {
        held.push(TcpStream::connect((Ipv4Addr::LOCALHOST, b.port)).await.unwrap());
    }
    // The next one from that address is dropped at once.
    let mut extra = TcpStream::connect((Ipv4Addr::LOCALHOST, b.port)).await.unwrap();
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(2), tokio::io::AsyncReadExt::read(&mut extra, &mut byte)).await;
    assert!(matches!(read, Ok(Ok(0)) | Ok(Err(_))), "{read:?}");
    assert!(a.service.send_link(b.service.my_id(), "https://example.com").await.is_err());
    // Once they go, there is room again.
    drop(held);
    assert!(eventually(|| b.service.per_ip.lock().unwrap().is_empty()).await);
    a.service.send_link(b.service.my_id(), "https://example.com").await.unwrap();
}

#[tokio::test]
async fn a_request_given_up_counts_as_a_try() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    b.service.allow_linking(true).unwrap();
    for i in 1..=MAX_WRONG_CODES {
        // Asks, sees the code would be needed, and goes away.
        a.service.start_link(b.service.my_id()).await.unwrap();
        a.service.cancel_link();
        assert!(eventually(|| failed_tries(&b) == i).await);
    }
    assert!(b.service.view().linking_locked);
}

#[tokio::test]
async fn the_lockout_is_decided_before_the_next_request() {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    b.service.allow_linking(true).unwrap();
    b.service.link_window.lock().unwrap().failed = MAX_WRONG_CODES - 1;
    try_wrong_code(&a, &b).await;
    // When the code went away, the try was already counted and linking
    // locked: no request could get in between.
    assert_eq!(*b.hooks.at_code_done.lock().unwrap(), [(MAX_WRONG_CODES, true, false)]);
    assert!(b.service.view().linking_locked);
    let err = a.service.start_link(b.service.my_id()).await.unwrap_err();
    assert!(err.contains("isn't accepting links"), "{err}");
}

// ---- Forwarding ports with a link (forward.rs) ----

/// Stands in for a dev server or a CLI waiting for a login callback on the
/// sender: answers what it reads, prefixed.
async fn echo_server() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 64];
                while let Ok(n) = tcp.read(&mut buf).await {
                    if n == 0 || tcp.write_all(&[b"echo:", &buf[..n]].concat()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

/// Writes `msg` on `tcp` and reads the answer (empty when it closed).
async fn ask(tcp: &mut TcpStream, msg: &[u8]) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if tcp.write_all(msg).await.is_err() {
        return Vec::new();
    }
    let mut buf = vec![0u8; 64];
    let n = match timeout(Duration::from_secs(5), tcp.read(&mut buf)).await {
        Ok(Ok(n)) => n,
        _ => 0,
    };
    buf.truncate(n);
    buf
}

/// A new connection to the receiver's listener for a forwarded port.
async fn connect_forward(b: &Device, port: u16) -> TcpStream {
    let local = b.service.forward_local_port(port).expect("listening for the port");
    TcpStream::connect((Ipv4Addr::LOCALHOST, local)).await.unwrap()
}

/// Two devices that know and link each other (both ways, as forwarding dials
/// back to the sender).
async fn linked_pair() -> (Device, Device) {
    let (a, b) = (device("Mac").await, device("PC").await);
    introduce(&a, &b);
    introduce(&b, &a);
    link(&a, &b).await;
    (a, b)
}

fn grant_ids(d: &Device) -> Vec<String> {
    d.service.forwards.lock().unwrap().grants_for_tests()
}

#[tokio::test]
async fn forwards_a_dev_server_link() {
    let (a, b) = linked_pair().await;
    let port = echo_server().await;
    let url = format!("http://localhost:{port}/app");
    a.service.send_link(b.service.my_id(), &url).await.unwrap();
    assert_eq!(*b.hooks.opened.lock().unwrap(), [url]);

    let mut tcp = connect_forward(&b, port).await;
    assert_eq!(ask(&mut tcp, b"hi").await, b"echo:hi");
    assert_eq!(ask(&mut tcp, b"again").await, b"echo:again", "one connection carries more than one exchange");

    // Several at once, more than the sender takes handshakes from one address.
    let mut set = tokio::task::JoinSet::new();
    for i in 0..8u8 {
        let mut tcp = connect_forward(&b, port).await;
        set.spawn(async move { ask(&mut tcp, &[b'0' + i]).await == [b"echo:".as_slice(), &[b'0' + i]].concat() });
    }
    while let Some(ok) = set.join_next().await {
        assert!(ok.unwrap(), "every connection came through");
    }

    let (sent, got) = (a.service.view().forwards, b.service.view().forwards);
    assert_eq!((sent.len(), sent[0].port, sent[0].listening, sent[0].device.as_str()), (1, port, false, "PC"));
    assert_eq!((got.len(), got[0].port, got[0].listening, got[0].device.as_str()), (1, port, true, "Mac"));
    assert_eq!(got[0].kind, forward::Kind::DevServer);
}

#[tokio::test]
async fn forwards_a_login_callback_and_extra_ports() {
    let (a, b) = linked_pair().await;
    let (callback, extra) = (echo_server().await, echo_server().await);
    let url = format!("https://login.example.com/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A{callback}%2Fcb");
    a.service.send_link_with_ports(b.service.my_id(), &url, &[extra]).await.unwrap();
    for port in [callback, extra] {
        let mut tcp = connect_forward(&b, port).await;
        assert_eq!(ask(&mut tcp, b"code").await, b"echo:code");
    }
    assert!(b.service.view().forwards.iter().all(|f| f.kind == forward::Kind::Callback));
}

#[tokio::test]
async fn sending_the_same_port_again_renews_it() {
    let (a, b) = linked_pair().await;
    let port = echo_server().await;
    let url = format!("http://localhost:{port}/");
    a.service.send_link(b.service.my_id(), &url).await.unwrap();
    let local = b.service.forward_local_port(port);
    a.service.send_link(b.service.my_id(), &url).await.unwrap();
    assert_eq!(grant_ids(&a).len(), 1);
    assert_eq!(b.service.forward_local_port(port), local, "the same listener");
}

#[tokio::test]
async fn nothing_on_the_port_closes_only_that_connection() {
    let (a, b) = linked_pair().await;
    // Bound but not listening: refuses connections, and no other test can
    // take the port meanwhile.
    let reserved = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    reserved.bind(&SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into()).unwrap();
    let port = reserved.local_addr().unwrap().as_socket().unwrap().port();
    a.service.send_link(b.service.my_id(), &format!("http://localhost:{port}/")).await.unwrap();
    let mut tcp = connect_forward(&b, port).await;
    assert!(ask(&mut tcp, b"hi").await.is_empty());
    assert!(b.service.forward_local_port(port).is_some(), "the forward stays");
}

#[tokio::test]
async fn stopping_on_the_sender_cuts_connections_and_closes_the_listener() {
    let (a, b) = linked_pair().await;
    let port = echo_server().await;
    a.service.send_link(b.service.my_id(), &format!("http://localhost:{port}/")).await.unwrap();
    let mut open = connect_forward(&b, port).await;
    assert_eq!(ask(&mut open, b"hi").await, b"echo:hi");

    a.service.stop_forward(&format!("grant:{}", grant_ids(&a)[0]));
    assert!(ask(&mut open, b"more").await.is_empty(), "the open connection was cut");
    // b is told, so its listener closes without waiting for a connection.
    assert!(eventually(|| b.service.forward_local_port(port).is_none()).await);
}

#[tokio::test]
async fn stopping_on_the_receiver_closes_the_listener() {
    let (a, b) = linked_pair().await;
    let port = echo_server().await;
    a.service.send_link(b.service.my_id(), &format!("http://localhost:{port}/")).await.unwrap();
    let local = b.service.forward_local_port(port).unwrap();
    b.service.stop_forward(&format!("listen:{port}"));
    assert!(b.service.view().forwards.is_empty());
    // a is told, so it doesn't list the forward any more either.
    assert!(eventually(|| a.service.view().forwards.is_empty()).await);
    assert!(eventually(|| std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, local)).is_err()).await);
}

#[tokio::test]
async fn unlinking_ends_the_forwards_on_both_sides() {
    let (a, b) = linked_pair().await;
    let port = echo_server().await;
    a.service.send_link(b.service.my_id(), &format!("http://localhost:{port}/")).await.unwrap();
    a.service.unlink(b.service.my_id()).await.unwrap();
    assert!(grant_ids(&a).is_empty());
    assert!(eventually(|| b.service.forward_local_port(port).is_none()).await);
}

#[tokio::test]
async fn a_grant_works_only_for_its_device() {
    let (a, b) = linked_pair().await;
    let c = device("Other").await;
    introduce(&c, &a);
    introduce(&a, &c);
    link(&c, &a).await;
    let port = echo_server().await;
    a.service.send_link(b.service.my_id(), &format!("http://localhost:{port}/")).await.unwrap();

    // c is linked with a too, but the grant is b's.
    let (mut tls, _) = c.service.connect(a.service.my_id()).await.unwrap();
    send(&mut tls, &Msg::Forward { grant: grant_ids(&a)[0].clone() }).await.unwrap();
    assert_eq!(recv(&mut tls).await.unwrap(), Msg::ForwardEnded);
    // A made-up grant from b.
    let (mut tls, _) = b.service.connect(a.service.my_id()).await.unwrap();
    send(&mut tls, &Msg::Forward { grant: "0".repeat(32) }).await.unwrap();
    assert_eq!(recv(&mut tls).await.unwrap(), Msg::ForwardEnded);
}

#[tokio::test]
async fn a_port_forwarded_for_another_device_isnt_opened_again() {
    let (a, b) = linked_pair().await;
    let c = device("Other").await;
    introduce(&c, &b);
    introduce(&b, &c);
    link(&c, &b).await;
    let port = echo_server().await;
    let url = format!("http://localhost:{port}/");
    c.service.send_link(b.service.my_id(), &url).await.unwrap();

    let err = a.service.send_link(b.service.my_id(), &url).await.unwrap_err();
    assert!(err.contains(&format!("Port {port} is in use on PC")), "{err}");
    assert_eq!(b.hooks.opened.lock().unwrap().len(), 1, "a's link didn't open");
    assert!(grant_ids(&a).is_empty(), "a took its grant back");
}

#[tokio::test]
async fn refuses_offers_it_doesnt_understand() {
    let (a, b) = linked_pair().await;
    let offer = |port: u16, grant: &str| forward::Offer { port, grant: grant.into(), kind: forward::Kind::Callback };
    let good = "0".repeat(32);
    for forwards in [vec![offer(80, "short")], vec![offer(0, &good)], (1..=5).map(|p| offer(p, &good)).collect()] {
        let (mut tls, _) = a.service.connect(b.service.my_id()).await.unwrap();
        send(&mut tls, &Msg::OpenLink { url: "http://localhost/".into(), forwards }).await.unwrap();
        assert!(matches!(recv(&mut tls).await.unwrap(), Msg::Error { .. }));
    }
    assert!(b.hooks.opened.lock().unwrap().is_empty());
    let err = a.service.send_link_with_ports(b.service.my_id(), "http://localhost:1/", &[2, 3, 4, 5]).await.unwrap_err();
    assert!(err.contains("At most 4 ports"), "{err}");
}

#[tokio::test]
async fn open_forwards_dont_take_the_handshake_slots() {
    let (a, b) = linked_pair().await;
    let port = echo_server().await;
    a.service.send_link(b.service.my_id(), &format!("http://localhost:{port}/")).await.unwrap();
    // More open forwarded connections than a handles handshakes at once.
    let mut held = Vec::new();
    for _ in 0..MAX_CONNECTIONS + 4 {
        let mut tcp = connect_forward(&b, port).await;
        assert_eq!(ask(&mut tcp, b"x").await, b"echo:x");
        held.push(tcp);
    }
    // a still takes links.
    b.service.send_link(a.service.my_id(), "https://example.com/").await.unwrap();
    assert_eq!(*a.hooks.opened.lock().unwrap(), ["https://example.com/"]);
}
