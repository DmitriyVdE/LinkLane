//! Linking two devices with a 6-digit code.
//!
//! The device that is asked shows the code; the user types it on the device
//! that asked. Both run SPAKE2 with the code, so it is never sent and can't be
//! guessed offline from the traffic. Then each side proves it has the same key
//! with an HMAC over both certificate ids as it sees them in TLS. A man in the
//! middle shows each side a different certificate, so the proofs don't match.

use std::io;

use hmac::{Hmac, Mac};
use rand::Rng;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use tokio::io::{AsyncRead, AsyncWrite};

use super::wire::{recv, send, Msg};

pub fn new_code() -> String {
    format!("{:06}", rand::thread_rng().gen_range(0..1_000_000))
}

fn spake_ids() -> (Identity, Identity) {
    (Identity::new(b"linklane-a"), Identity::new(b"linklane-b"))
}

/// Proof of the shared key by one side (`role` "a" asks, "b" shows the code),
/// bound to both device ids.
fn confirm_mac(key: &[u8], role: &str, a_id: &str, b_id: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    for part in ["linklane-link-v1", role, a_id, b_id] {
        mac.update(&(part.len() as u32).to_be_bytes());
        mac.update(part.as_bytes());
    }
    mac
}

fn make_mac(key: &[u8], role: &str, a_id: &str, b_id: &str) -> String {
    hex::encode(confirm_mac(key, role, a_id, b_id).finalize().into_bytes())
}

fn mac_matches(key: &[u8], role: &str, a_id: &str, b_id: &str, mac_hex: &str) -> bool {
    let Ok(mac) = hex::decode(mac_hex) else {
        return false;
    };
    confirm_mac(key, role, a_id, b_id).verify_slice(&mac).is_ok()
}

/// The code typed on the other device didn't match.
#[derive(Debug)]
pub struct WrongCode;

impl std::fmt::Display for WrongCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The code didn't match.")
    }
}

impl std::error::Error for WrongCode {}

fn wrong_code() -> io::Error {
    io::Error::other(WrongCode)
}

fn unexpected(msg: Msg) -> io::Error {
    match msg {
        Msg::Error { message } => io::Error::other(super::wire::PeerSaid(message)),
        other => io::Error::new(io::ErrorKind::InvalidData, format!("unexpected {other:?}")),
    }
}

async fn recv_spake<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Vec<u8>> {
    match recv(stream).await? {
        Msg::PairSpake { msg } => hex::decode(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        other => Err(unexpected(other)),
    }
}

/// The asking side, after the other device showed the code.
pub async fn initiate<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, code: &str, my_id: &str, peer_id: &str) -> io::Result<()> {
    let (id_a, id_b) = spake_ids();
    let (state, outbound) = Spake2::<Ed25519Group>::start_a(&Password::new(code.trim().as_bytes()), &id_a, &id_b);
    send(stream, &Msg::PairSpake { msg: hex::encode(outbound) }).await?;
    let inbound = recv_spake(stream).await?;
    let key = state.finish(&inbound).map_err(|_| wrong_code())?;

    send(stream, &Msg::PairConfirm { mac: make_mac(&key, "a", my_id, peer_id) }).await?;
    match recv(stream).await? {
        Msg::PairConfirm { mac } if mac_matches(&key, "b", my_id, peer_id, &mac) => Ok(()),
        Msg::PairConfirm { .. } => Err(wrong_code()),
        other => Err(unexpected(other)),
    }
}

/// The side that showed `code`.
pub async fn respond<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, code: &str, my_id: &str, peer_id: &str) -> io::Result<()> {
    let inbound = recv_spake(stream).await?;
    let (id_a, id_b) = spake_ids();
    let (state, outbound) = Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &id_a, &id_b);
    send(stream, &Msg::PairSpake { msg: hex::encode(outbound) }).await?;
    let key = state.finish(&inbound).map_err(|_| wrong_code())?;

    match recv(stream).await? {
        Msg::PairConfirm { mac } if mac_matches(&key, "a", peer_id, my_id, &mac) => {}
        Msg::PairConfirm { .. } => {
            send(stream, &Msg::Error { message: WrongCode.to_string() }).await.ok();
            return Err(wrong_code());
        }
        other => return Err(unexpected(other)),
    }
    send(stream, &Msg::PairConfirm { mac: make_mac(&key, "b", peer_id, my_id) }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn run(code_a: &str, code_b: &str, a_sees_b: &str, b_sees_a: &str) -> (io::Result<()>, io::Result<()>) {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let (code_a, code_b) = (code_a.to_string(), code_b.to_string());
        let (a_sees_b, b_sees_a) = (a_sees_b.to_string(), b_sees_a.to_string());
        let ta = tokio::spawn(async move { initiate(&mut a, &code_a, "id-a", &a_sees_b).await });
        let tb = tokio::spawn(async move { respond(&mut b, &code_b, "id-b", &b_sees_a).await });
        (ta.await.unwrap(), tb.await.unwrap())
    }

    #[tokio::test]
    async fn links_with_the_right_code() {
        let (a, b) = run("123456", "123456", "id-b", "id-a").await;
        assert!(a.is_ok() && b.is_ok());
    }

    #[tokio::test]
    async fn fails_with_a_wrong_code() {
        let (a, b) = run("123456", "654321", "id-b", "id-a").await;
        assert!(a.is_err() && b.is_err());
    }

    #[tokio::test]
    async fn fails_when_someone_sits_in_between() {
        // Each side saw a different certificate than the other one has.
        let (a, b) = run("123456", "123456", "id-mitm-1", "id-mitm-2").await;
        assert!(a.is_err() && b.is_err());
    }

    /// A responder that knows the code but answers the confirmation with
    /// `reply(key, initiator's mac)` instead of its own proof.
    async fn fake_responder<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, code: &str, reply: fn(&[u8], String) -> String) {
        let inbound = recv_spake(stream).await.unwrap();
        let (id_a, id_b) = spake_ids();
        let (state, outbound) = Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &id_a, &id_b);
        send(stream, &Msg::PairSpake { msg: hex::encode(outbound) }).await.unwrap();
        let key = state.finish(&inbound).unwrap();
        let Msg::PairConfirm { mac } = recv(stream).await.unwrap() else {
            panic!("expected a confirmation");
        };
        send(stream, &Msg::PairConfirm { mac: reply(&key, mac) }).await.unwrap();
    }

    async fn initiate_against(reply: fn(&[u8], String) -> String) -> io::Result<()> {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let responder = tokio::spawn(async move { fake_responder(&mut b, "123456", reply).await });
        let result = initiate(&mut a, "123456", "id-a", "id-b").await;
        responder.await.unwrap();
        result
    }

    #[tokio::test]
    async fn initiator_accepts_the_right_proof() {
        assert!(initiate_against(|key, _| make_mac(key, "b", "id-a", "id-b")).await.is_ok());
    }

    #[tokio::test]
    async fn initiator_checks_the_proof() {
        assert!(initiate_against(|_, _| "00".repeat(32)).await.is_err());
    }

    #[tokio::test]
    async fn initiator_refuses_its_own_proof_sent_back() {
        // Without the role in the MAC, both sides' proofs would be equal.
        assert!(initiate_against(|_, theirs| theirs).await.is_err());
    }

    #[test]
    fn codes_have_six_digits() {
        for _ in 0..100 {
            let code = new_code();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| c.is_ascii_digit()));
        }
    }
}
