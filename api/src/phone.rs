//! Paired phone terminal, only behind the user's private Tailscale Serve proxy.
//! No bearer token, session enumeration or REST routes live on this listener.
//! A phone signs a fresh challenge on the socket that will carry that session.

use crate::daemon::Identity;
use crate::error::HttpError;
use crate::routes::{self, AppState};
use crate::streams::{self, Socket};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_ASN1};
use serde::Deserialize;
use session_core::api::{AttachRequest, Role};
use session_core::client::AttachStream;
use session_core::ids::SessionId;
use session_core::model::{SessionStatus, SessionView};
use session_core::paths::Layout;
use session_core::remote::{generate_token, RemoteConfig};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub port: u16,
    authority: String,
    root: PathBuf,
}

// Read the public parts of the account service's local identity and pairing
// files, never the account credential or a device list supplied by the cloud.
#[derive(Deserialize)]
struct Machine {
    version: u8,
    id: String,
}

#[derive(Deserialize)]
struct Devices {
    version: u8,
    devices: Vec<Device>,
}

#[derive(Deserialize)]
struct Device {
    key_id: String,
    format: String,
    public_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    device: String,
    session: String,
    signature: String,
}

impl Endpoint {
    pub fn load(layout: &Layout) -> Option<Self> {
        let config = RemoteConfig::load(layout).ok()??.terminal?;
        Some(Self {
            port: config.port,
            authority: config.authority()?,
            root: layout.home.join("sensagent"),
        })
    }

    fn paired(&self, id: &str) -> Option<(String, String)> {
        let read = |name: &str| std::fs::read(self.root.join(name)).ok();
        let machine: Machine = serde_json::from_slice(&read("machine.json")?).ok()?;
        let devices: Devices = serde_json::from_slice(&read("paired-devices.json")?).ok()?;
        if machine.version != 1 || devices.version != 1 || !valid_id(&machine.id) {
            return None;
        }
        let device = devices
            .devices
            .into_iter()
            .find(|d| d.key_id == id && d.format == "p256")?;
        Some((machine.id, device.public_key))
    }

    fn verify(&self, proof: &Proof, nonce: &str) -> Option<(String, String)> {
        if !valid_id(&proof.session) {
            return None;
        }
        let (machine, key) = self.paired(&proof.device)?;
        let message = format!(
            "rakumux-terminal-v1\n{}\n{machine}\n{}\n{nonce}",
            self.authority, proof.session
        );
        let point = URL_SAFE_NO_PAD.decode(&key).ok()?;
        let signature = URL_SAFE_NO_PAD.decode(&proof.signature).ok()?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
            .verify(message.as_bytes(), &signature)
            .ok()?;
        Some((machine, key))
    }
}

fn valid_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|c| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&c))
}

fn allowed(session: &SessionView) -> Result<(), HttpError> {
    if session.private || session.machine.is_some() || session.status != SessionStatus::Live {
        return Err(HttpError::forbidden("terminal unavailable"));
    }
    Ok(())
}

async fn proof(socket: &mut Socket, nonce: &str) -> Option<Proof> {
    let challenge = serde_json::json!({"type":"challenge","nonce":nonce});
    socket
        .send(Message::Text(challenge.to_string()))
        .await
        .ok()?;
    let Message::Text(text) = socket.next().await?.ok()? else {
        return None;
    };
    if text.len() > 2048 {
        return None;
    }
    serde_json::from_str(&text).ok()
}

async fn refuse(socket: &mut Socket, code: &'static str) {
    let error = serde_json::json!({"type":"error","code":code});
    let _ = socket.send(Message::Text(error.to_string())).await;
    let _ = socket.close(None).await;
}

async fn open(state: &Arc<AppState>, id: SessionId) -> Result<AttachStream, HttpError> {
    routes::call(state, Identity::User, move |api| {
        allowed(&api.get(&id)?)?;
        let stream = api.attach(AttachRequest {
            id,
            role: Role::Observer,
            cols: 0,
            rows: 0,
            scrollback: true,
        })?;
        allowed(&stream.attached.session)?;
        Ok(stream)
    })
    .await
}

pub(crate) async fn connect(
    state: Arc<AppState>,
    endpoint: Endpoint,
    mut socket: Socket,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(nonce) = generate_token() else { return };
    let signed = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(45), proof(&mut socket, &nonce)) => result.ok().flatten(),
        _ = shutdown.changed() => return,
    };
    let Some(signed) = signed else {
        return refuse(&mut socket, "unauthorized").await;
    };
    let id = SessionId::from_string(&signed.session);
    let check = endpoint.clone();
    let Ok(Some((device, pairing))) = tokio::task::spawn_blocking(move || {
        check
            .verify(&signed, &nonce)
            .map(|key| (signed.device, key))
    })
    .await
    else {
        return refuse(&mut socket, "unauthorized").await;
    };
    let Ok(stream) = open(&state, id.clone()).await else {
        return refuse(&mut socket, "unavailable").await;
    };
    // A device can be unpaired, or a session made private, from a TUI while
    // this screen remains open. Dropping run_attach also detaches its pump.
    let revoked = async {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let (endpoint, device, pairing, id) = (
                endpoint.clone(),
                device.clone(),
                pairing.clone(),
                id.clone(),
            );
            let result = routes::call(&state, Identity::User, move |api| {
                if endpoint.paired(&device) != Some(pairing) {
                    return Err(HttpError::forbidden("phone no longer paired"));
                }
                allowed(&api.get(&id)?)
            })
            .await;
            if result.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        _ = streams::run_attach(socket, stream, shutdown) => (),
        _ = revoked => (),
    }
}
