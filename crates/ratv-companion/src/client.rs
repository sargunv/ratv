//! Live encrypted Apple TV Companion Link client (`_companion-link._tcp`).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use rand::RngExt;
use ratv_hap::srp::PairVerifyState;
use ratv_hap::{HapCipher, HapCredentials};
use ratv_opack::{self as opack, OpackValue};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use tokio::task::AbortHandle;
use tracing::{debug, info, warn};

use crate::decoders::{
    decode_companion_now_playing, decode_siri_remote_info, parse_app_list, parse_up_next_page,
};
use crate::frame::{FrameType, encrypt_frame, extract_pairing_tlv, read_frame, write_frame};
use crate::rti::{self, TextInputSession};
use crate::types::{
    AppInfo, CaptionSetting, CompanionEvent, CompanionNowPlaying, MediaControlCommand,
    MediaControlFlags, PowerState, RemoteButton, SiriRemoteInfo, SupportedActions, TouchAction,
    UpNextPage, UserAccount,
};
use crate::{Error, Result};

const MSG_EVENT: u64 = 1;
const MSG_REQUEST: u64 = 2;
const MSG_RESPONSE: u64 = 3;

const TOUCHPAD_MAX_COORD: u16 = 1000;
const TOUCHPAD_STEP_MS: u64 = 16;

const INTEREST_EVENTS: &[&str] = &[
    "_iMC",
    "MediaControlStatus",
    "TVSystemStatus",
    "SystemStatus",
    "NowPlayingInfo",
    "SupportedActions",
    "PushSiriRemoteInfo",
];

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<OpackValue>>>>>;

enum OutboundFrame {
    Request {
        identifier: String,
        content: OpackValue,
        reply: oneshot::Sender<Result<OpackValue>>,
    },
    Event {
        identifier: String,
        content: OpackValue,
    },
    Response {
        xid: u64,
        content: OpackValue,
    },
}

/// Live encrypted Companion Link client for remote buttons, touch/swipe,
/// RTI keyboard sessions, Siri audio streaming, volume/media controls,
/// power state, accounts, Up Next, and app launching.
#[derive(Clone)]
pub struct CompanionClient {
    tx: mpsc::Sender<OutboundFrame>,
    events_tx: broadcast::Sender<CompanionEvent>,
    started_at: Instant,
    text_input: Arc<StdMutex<Option<TextInputSession>>>,
    media_control_flags: Arc<StdMutex<MediaControlFlags>>,
    session_id: Arc<StdMutex<Option<u64>>>,
    io_tasks: Arc<IoTasks>,
}

/// The connection's reader and writer tasks. Stopped by [`CompanionClient::disconnect`], or when
/// the last client handle is dropped, such as when `connect` is cancelled during session setup.
/// Each task holds a handle to the other's channel, so neither ends on its own until the socket
/// fails.
struct IoTasks {
    reader: AbortHandle,
    writer: AbortHandle,
}

impl IoTasks {
    fn abort(&self) {
        self.reader.abort();
        self.writer.abort();
    }
}

impl Drop for IoTasks {
    fn drop(&mut self) {
        self.abort();
    }
}

impl fmt::Debug for CompanionClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompanionClient")
            .field("media_control_flags", &self.media_control_flags())
            .field("has_text_input", &self.current_text_input().is_some())
            .finish_non_exhaustive()
    }
}

impl CompanionClient {
    /// Connect, perform HAP Pair-Verify, initialize the tvOS Companion session,
    /// and spawn the background frame multiplexer.
    pub async fn connect(
        host: &str,
        port: u16,
        creds: &HapCredentials,
        client_name: &str,
    ) -> Result<Self> {
        let addr = format!("{host}:{port}");
        let mut stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to Companion at {addr}")))??;
        let _ = stream.set_nodelay(true);

        // 1. HAP Pair-Verify (PV_Start -> PV_Next -> PV_Next -> PV_Next)
        let mut pv = PairVerifyState::new();
        let pv1 = OpackValue::dict([
            ("_pd", OpackValue::from(pv.m1_tlv())),
            ("_auTy", OpackValue::from(4u64)),
        ]);
        write_frame(&mut stream, None, FrameType::PvStart, &opack::pack(&pv1)).await?;

        let (ft2, raw2) =
            tokio::time::timeout(Duration::from_secs(5), read_frame(&mut stream, None))
                .await
                .map_err(|_| Error::Timeout("waiting for Companion PV M2".into()))??;
        if ft2 != FrameType::PvNext.as_u8() {
            return Err(Error::Protocol(format!(
                "expected Companion PV_Next (6), got frame type {ft2}"
            )));
        }
        let (resp2, _) = opack::unpack(&raw2)?;
        let m2_tlv = extract_pairing_tlv(&resp2)?;

        let m3_tlv = pv.process_m2_build_m3(&m2_tlv, creds)?;
        let pv3 = OpackValue::dict([("_pd", OpackValue::from(m3_tlv))]);
        write_frame(&mut stream, None, FrameType::PvNext, &opack::pack(&pv3)).await?;

        let (_, raw4) = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut stream, None))
            .await
            .map_err(|_| Error::Timeout("waiting for Companion PV M4".into()))??;
        let (resp4, _) = opack::unpack(&raw4)?;
        let _ = extract_pairing_tlv(&resp4)?;

        // 2. Enable 12-byte nonce ChaCha20-Poly1305 encryption
        let (out_key, in_key) =
            pv.derive_keys(b"", b"ClientEncrypt-main", b"ServerEncrypt-main")?;

        let (tx, mut rx) = mpsc::channel::<OutboundFrame>(64);
        let (events_tx, _) = broadcast::channel(64);
        let events_bg = events_tx.clone();
        let text_input: Arc<StdMutex<Option<TextInputSession>>> = Arc::new(StdMutex::new(None));
        let media_control_flags: Arc<StdMutex<MediaControlFlags>> =
            Arc::new(StdMutex::new(MediaControlFlags::NO_CONTROLS));

        let (mut rd, mut wr) = stream.into_split();
        let mut out_cipher = HapCipher::new_12byte_nonce(out_key, in_key);
        let mut in_cipher = HapCipher::new_12byte_nonce(out_key, in_key);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));

        let pending_reader = pending.clone();
        let events_reader = events_bg.clone();
        let text_input_reader = text_input.clone();
        let mcf_reader = media_control_flags.clone();
        let tx_reader = tx.clone();
        let reader_task = tokio::spawn(async move {
            let err_msg: String = loop {
                let (frame_type, buf) = match read_frame(&mut rd, Some(&mut in_cipher)).await {
                    Ok(frame) => frame,
                    Err(e) => break e.to_string(),
                };
                if FrameType::is_opack(frame_type)
                    && let Ok((msg, _)) = opack::unpack(&buf)
                {
                    let msg_type = msg.get("_t").and_then(OpackValue::as_u64).unwrap_or(0);
                    match msg_type {
                        MSG_RESPONSE => {
                            if let Some(xid) = msg.get("_x").and_then(OpackValue::as_u64)
                                && let Some(waiter) = pending_reader.lock().await.remove(&xid)
                            {
                                if let Some(em) = msg.get("_em").and_then(OpackValue::as_str) {
                                    let code =
                                        msg.get("_ec").and_then(OpackValue::as_i64).unwrap_or(0);
                                    let domain = msg
                                        .get("_ed")
                                        .and_then(OpackValue::as_str)
                                        .unwrap_or_default()
                                        .to_string();
                                    let _ = waiter.send(Err(Error::RemoteError {
                                        code,
                                        domain,
                                        message: em.to_string(),
                                    }));
                                } else {
                                    let _ = waiter.send(Ok(msg));
                                }
                            }
                        }
                        MSG_REQUEST => {
                            let name = msg
                                .get("_i")
                                .and_then(OpackValue::as_str)
                                .unwrap_or_default()
                                .to_string();
                            debug!(request = %name, "Companion peer request received");
                            if name == "_siriEndpoint" {
                                let _ = events_reader.send(CompanionEvent::SiriEndpoint);
                            }
                            if let Some(xid) = msg.get("_x").and_then(OpackValue::as_u64) {
                                let _ = tx_reader.try_send(OutboundFrame::Response {
                                    xid,
                                    content: OpackValue::Dict(Vec::new()),
                                });
                            }
                        }
                        MSG_EVENT => {
                            let name = msg
                                .get("_i")
                                .and_then(OpackValue::as_str)
                                .unwrap_or_default()
                                .to_string();
                            debug!(event = %name, "Companion event received");
                            let content = msg.get("_c");
                            match name.as_str() {
                                "TVSystemStatus" | "SystemStatus" => {
                                    if let Some(st) = content
                                        .and_then(|c| c.get("state"))
                                        .and_then(OpackValue::as_u64)
                                    {
                                        let _ = events_reader.send(CompanionEvent::PowerState(
                                            PowerState::from_companion_state(st),
                                        ));
                                    } else {
                                        let _ = events_reader.send(CompanionEvent::Event { name });
                                    }
                                }
                                "_iMC" | "MediaControlStatus" => {
                                    let raw_flags = content.and_then(|c| {
                                        c.get("_mcF")
                                            .or_else(|| c.get("MediaControlFlags"))
                                            .and_then(OpackValue::as_u64)
                                    });
                                    if let Some(raw_flags) = raw_flags {
                                        let flags = MediaControlFlags::from_bits(raw_flags);
                                        *mcf_reader.lock().unwrap_or_else(|e| e.into_inner()) =
                                            flags;
                                        let _ = events_reader
                                            .send(CompanionEvent::MediaControlFlags(flags));
                                    } else {
                                        let _ = events_reader.send(CompanionEvent::Event { name });
                                    }
                                }
                                "NowPlayingInfo" => {
                                    if let Some(raw) = content
                                        .and_then(|c| c.get("NowPlayingInfoKey"))
                                        .and_then(OpackValue::as_bytes)
                                    {
                                        match decode_companion_now_playing(raw) {
                                            Ok(info) => {
                                                let _ = events_reader
                                                    .send(CompanionEvent::NowPlayingUpdated(info));
                                            }
                                            Err(err) => {
                                                debug!(error = %err, "failed to decode NowPlayingInfo");
                                            }
                                        }
                                    } else {
                                        let _ = events_reader.send(CompanionEvent::Event { name });
                                    }
                                }
                                "SupportedActions" => {
                                    let guide_supported = content
                                        .and_then(|c| c.get("GuideSupportedKey"))
                                        .map(|v| {
                                            v.as_bool()
                                                .or_else(|| v.as_u64().map(|n| n != 0))
                                                .unwrap_or(false)
                                        })
                                        .unwrap_or(false);
                                    let _ = events_reader.send(CompanionEvent::SupportedActions(
                                        SupportedActions { guide_supported },
                                    ));
                                }
                                "PushSiriRemoteInfo" => {
                                    if let Some(raw) = content
                                        .and_then(|c| c.get("SiriRemoteInfoKey"))
                                        .and_then(OpackValue::as_bytes)
                                    {
                                        match decode_siri_remote_info(raw) {
                                            Ok(info) => {
                                                let _ = events_reader.send(
                                                    CompanionEvent::SiriRemoteInfoUpdated(info),
                                                );
                                            }
                                            Err(err) => {
                                                debug!(error = %err, "failed to decode PushSiriRemoteInfo");
                                            }
                                        }
                                    } else {
                                        let _ = events_reader.send(CompanionEvent::Event { name });
                                    }
                                }
                                "_tiStarted" => {
                                    if let Some(ti_bytes) = content
                                        .and_then(|c| c.get("_tiD"))
                                        .and_then(OpackValue::as_bytes)
                                    {
                                        match rti::parse_rti_payload(ti_bytes) {
                                            Ok(payload) => {
                                                let session = {
                                                    let mut slot = text_input_reader
                                                        .lock()
                                                        .unwrap_or_else(|e| e.into_inner());
                                                    let merged = payload.merge_into(slot.as_ref());
                                                    if let Some(ref s) = merged {
                                                        *slot = Some(s.clone());
                                                    }
                                                    merged
                                                };
                                                if let Some(s) = session {
                                                    let _ = events_reader
                                                        .send(CompanionEvent::TextInputStarted(s));
                                                }
                                            }
                                            Err(err) => {
                                                debug!(error = %err, "failed to parse _tiStarted _tiD");
                                            }
                                        }
                                    } else {
                                        let _ = events_reader.send(CompanionEvent::Event { name });
                                    }
                                }
                                "_tiC" => {
                                    if let Some(ti_bytes) = content
                                        .and_then(|c| c.get("_tiD"))
                                        .and_then(OpackValue::as_bytes)
                                    {
                                        match rti::parse_rti_payload(ti_bytes) {
                                            Ok(payload) => {
                                                let session = {
                                                    let mut slot = text_input_reader
                                                        .lock()
                                                        .unwrap_or_else(|e| e.into_inner());
                                                    let merged = payload.merge_into(slot.as_ref());
                                                    if let Some(ref s) = merged {
                                                        *slot = Some(s.clone());
                                                    }
                                                    merged
                                                };
                                                if let Some(s) = session {
                                                    let _ = events_reader
                                                        .send(CompanionEvent::TextInputUpdated(s));
                                                }
                                            }
                                            Err(err) => {
                                                debug!(error = %err, "failed to parse _tiC _tiD");
                                            }
                                        }
                                    } else {
                                        let _ = events_reader.send(CompanionEvent::Event { name });
                                    }
                                }
                                "_tiStopped" => {
                                    *text_input_reader.lock().unwrap_or_else(|e| e.into_inner()) =
                                        None;
                                    let _ = events_reader.send(CompanionEvent::TextInputStopped);
                                }
                                "_siriEndpoint" => {
                                    let _ = events_reader.send(CompanionEvent::SiriEndpoint);
                                }
                                _ => {
                                    let _ = events_reader.send(CompanionEvent::Event { name });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            };
            warn!(error = %err_msg, "Companion reader disconnected");
            let mut map = pending_reader.lock().await;
            for (_, waiter) in map.drain() {
                let _ = waiter.send(Err(Error::Closed(err_msg.clone())));
            }
            let _ = events_reader.send(CompanionEvent::Disconnected(err_msg));
        });

        let pending_writer = pending.clone();
        let reader = reader_task.abort_handle();
        let stop_reader = reader.clone();
        let writer_task = tokio::spawn(async move {
            let mut xid: u64 = u64::from(rand::rng().random_range(1u16..=60000));
            while let Some(frame) = rx.recv().await {
                let (msg, pending_entry) = match frame {
                    OutboundFrame::Request {
                        identifier,
                        content,
                        reply,
                    } => {
                        let cur_xid = xid;
                        xid = xid.wrapping_add(1).max(1);
                        let msg = OpackValue::dict([
                            ("_i", OpackValue::from(identifier)),
                            ("_t", OpackValue::from(MSG_REQUEST)),
                            ("_c", content),
                            ("_x", OpackValue::from(cur_xid)),
                        ]);
                        (msg, Some((cur_xid, reply)))
                    }
                    OutboundFrame::Event {
                        identifier,
                        content,
                    } => {
                        let cur_xid = xid;
                        xid = xid.wrapping_add(1).max(1);
                        let msg = OpackValue::dict([
                            ("_i", OpackValue::from(identifier)),
                            ("_t", OpackValue::from(MSG_EVENT)),
                            ("_c", content),
                            ("_x", OpackValue::from(cur_xid)),
                        ]);
                        (msg, None)
                    }
                    OutboundFrame::Response {
                        xid: resp_xid,
                        content,
                    } => {
                        let msg = OpackValue::dict([
                            ("_t", OpackValue::from(MSG_RESPONSE)),
                            ("_c", content),
                            ("_x", OpackValue::from(resp_xid)),
                        ]);
                        (msg, None)
                    }
                };
                let raw = opack::pack(&msg);

                let registered_xid = if let Some((cur_xid, reply)) = pending_entry {
                    pending_writer.lock().await.insert(cur_xid, reply);
                    Some(cur_xid)
                } else {
                    None
                };

                let write_res: Result<()> =
                    match encrypt_frame(&mut out_cipher, FrameType::EncryptedOpack, &raw) {
                        Ok(packet) => wr.write_all(&packet).await.map_err(Error::from),
                        Err(e) => Err(e),
                    };
                if let Err(err) = write_res {
                    if let Some(cur_xid) = registered_xid
                        && let Some(waiter) = pending_writer.lock().await.remove(&cur_xid)
                    {
                        let _ = waiter.send(Err(err));
                    }
                    break;
                }
            }
            stop_reader.abort();
        });

        let client = Self {
            tx,
            events_tx,
            started_at: Instant::now(),
            text_input,
            media_control_flags,
            session_id: Arc::new(StdMutex::new(None)),
            io_tasks: Arc::new(IoTasks {
                reader,
                writer: writer_task.abort_handle(),
            }),
        };

        // 3. Companion Link session setup (exact tvOS 17–26+ sequence)
        let client_id = creds.client_id_str();
        let rp_id = client_id
            .replace('-', "")
            .chars()
            .take(12)
            .collect::<String>();
        client
            .request(
                "_systemInfo",
                OpackValue::dict([
                    ("_bf", OpackValue::from(0u64)),
                    ("_cf", OpackValue::from(512u64)),
                    ("_clFl", OpackValue::from(128u64)),
                    ("_i", OpackValue::from(rp_id)),
                    ("_idsID", OpackValue::from(creds.client_id.clone())),
                    ("_pubID", OpackValue::from("AA:BB:CC:DD:EE:FF")),
                    ("_sf", OpackValue::from(256u64)),
                    ("_sv", OpackValue::from("170.18")),
                    ("model", OpackValue::from("iPhone14,2")),
                    ("name", OpackValue::from(client_name)),
                ]),
            )
            .await?;

        let _ = client
            .request(
                "_touchStart",
                OpackValue::dict([
                    ("_height", OpackValue::from(f64::from(TOUCHPAD_MAX_COORD))),
                    ("_tFl", OpackValue::from(0u64)),
                    ("_width", OpackValue::from(f64::from(TOUCHPAD_MAX_COORD))),
                ]),
            )
            .await;

        let local_sid: u32 = rand::rng().random();
        if let Ok(resp) = client
            .request(
                "_sessionStart",
                OpackValue::dict([
                    ("_srvT", OpackValue::from("com.apple.tvremoteservices")),
                    ("_sid", OpackValue::from(u64::from(local_sid))),
                ]),
            )
            .await
            && let Some(remote_sid) = resp
                .get("_c")
                .and_then(|c| c.get("_sid"))
                .and_then(OpackValue::as_u64)
        {
            let combined_sid = (remote_sid << 32) | u64::from(local_sid);
            *client.session_id.lock().unwrap_or_else(|e| e.into_inner()) = Some(combined_sid);
        }

        // Required on tvOS 17+ before FetchAttentionState responds.
        let _ = client
            .request(
                "TVRCSessionStart",
                OpackValue::dict([("ProtocolVersionKey", OpackValue::from("1.2"))]),
            )
            .await;

        // Subscribe to Remote Text Input sessions and parse any already-focused field.
        if let Ok(resp) = client
            .request("_tiStart", OpackValue::Dict(Vec::new()))
            .await
            && let Some(ti_bytes) = resp
                .get("_c")
                .and_then(|c| c.get("_tiD"))
                .and_then(OpackValue::as_bytes)
            && let Ok(session) = rti::parse_text_input_session(ti_bytes)
        {
            *client.text_input.lock().unwrap_or_else(|e| e.into_inner()) = Some(session.clone());
            let _ = client
                .events_tx
                .send(CompanionEvent::TextInputStarted(session));
        }

        let _ = client
            .send_event(
                "_interest",
                OpackValue::dict([(
                    "_regEvents",
                    OpackValue::Array(
                        INTEREST_EVENTS
                            .iter()
                            .copied()
                            .map(OpackValue::from)
                            .collect(),
                    ),
                )]),
            )
            .await;

        info!(host, port, "connected to Apple TV Companion Link");
        Ok(client)
    }

    /// Subscribe to asynchronous push events from this Companion Link session.
    pub fn subscribe(&self) -> broadcast::Receiver<CompanionEvent> {
        self.events_tx.subscribe()
    }

    /// Return the currently active RTI keyboard session, if a text field is focused.
    pub fn current_text_input(&self) -> Option<TextInputSession> {
        self.text_input
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Return the most recently observed Companion media control capability flags (`_iMC`).
    pub fn media_control_flags(&self) -> MediaControlFlags {
        *self
            .media_control_flags
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Gracefully tear down the Companion session (`_interest`, `_sessionStop`,
    /// `_touchStop`, `_tiStop`) and stop the background I/O tasks.
    pub async fn disconnect(&self) -> Result<()> {
        let _ = self
            .send_event(
                "_interest",
                OpackValue::dict([(
                    "_deregEvents",
                    OpackValue::Array(
                        INTEREST_EVENTS
                            .iter()
                            .copied()
                            .map(OpackValue::from)
                            .collect(),
                    ),
                )]),
            )
            .await;

        let sid = *self.session_id.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sid) = sid {
            let _ = self
                .request(
                    "_sessionStop",
                    OpackValue::dict([
                        ("_srvT", OpackValue::from("com.apple.tvremoteservices")),
                        ("_sid", OpackValue::from(sid)),
                    ]),
                )
                .await;
        }
        let _ = self
            .request(
                "_touchStop",
                OpackValue::dict([("_i", OpackValue::from(1u64))]),
            )
            .await;
        let _ = self.request("_tiStop", OpackValue::Dict(Vec::new())).await;

        self.io_tasks.abort();
        Ok(())
    }

    async fn request(&self, identifier: &str, content: OpackValue) -> Result<OpackValue> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(OutboundFrame::Request {
                identifier: identifier.to_string(),
                content,
                reply: reply_tx,
            })
            .await
            .map_err(|_| Error::Closed("Companion client disconnected".into()))?;
        tokio::time::timeout(Duration::from_secs(5), reply_rx)
            .await
            .map_err(|_| Error::Timeout(format!("Companion request '{identifier}'")))?
            .map_err(|_| Error::Closed(format!("Companion dropped response for '{identifier}'")))?
    }

    async fn send_event(&self, identifier: &str, content: OpackValue) -> Result<()> {
        self.tx
            .send(OutboundFrame::Event {
                identifier: identifier.to_string(),
                content,
            })
            .await
            .map_err(|_| Error::Closed("Companion client disconnected".into()))
    }

    // -----------------------------------------------------------------------
    // Remote HID buttons & touchpad gestures
    // -----------------------------------------------------------------------

    /// Press and release a remote control HID button (30 ms hold).
    pub async fn press_button(&self, button: RemoteButton) -> Result<()> {
        self.press_button_with_duration(button, 30).await
    }

    /// Press a remote control HID button, hold it for `hold_ms`, and release it.
    pub async fn press_button_with_duration(
        &self,
        button: RemoteButton,
        hold_ms: u64,
    ) -> Result<()> {
        self.hid_command(true, button).await?;
        if hold_ms > 0 {
            tokio::time::sleep(Duration::from_millis(hold_ms)).await;
        }
        self.hid_command(false, button).await
    }

    /// Send an explicit HID button down (`true`) or up (`false`) command.
    pub async fn hid_command(&self, down: bool, button: RemoteButton) -> Result<()> {
        self.request(
            "_hidC",
            OpackValue::dict([
                ("_hBtS", OpackValue::from(if down { 1u64 } else { 2u64 })),
                ("_hidC", OpackValue::from(button as u64)),
            ]),
        )
        .await?;
        Ok(())
    }

    /// Send a touchpad gesture coordinate (`x`, `y` in `0..=1000`) using the
    /// client's monotonic clock for `_ns`.
    pub async fn touch(&self, x: u16, y: u16, action: TouchAction) -> Result<()> {
        let ns = self.started_at.elapsed().as_nanos() as u64;
        self.touch_at(x, y, action, ns).await
    }

    /// Send a touchpad gesture coordinate (`x`, `y` in `0..=1000`) with an
    /// explicit monotonic timestamp in nanoseconds (`_ns`), matching iOS
    /// `RPHIDTouchSession` so tvOS `rapportd` preserves exact inter-frame
    /// gesture timing even across async queues or network jitter.
    pub async fn touch_at(
        &self,
        x: u16,
        y: u16,
        action: TouchAction,
        timestamp_ns: u64,
    ) -> Result<()> {
        self.send_event("_hidT", touch_event_content(x, y, action, timestamp_ns))
            .await
    }

    /// Perform an interpolated touchpad swipe from `(start_x, start_y)` to
    /// `(end_x, end_y)` (clamped to `0..=1000`) over `duration_ms` milliseconds.
    pub async fn swipe(
        &self,
        start_x: u16,
        start_y: u16,
        end_x: u16,
        end_y: u16,
        duration_ms: u64,
    ) -> Result<()> {
        let sx = f64::from(start_x.min(TOUCHPAD_MAX_COORD));
        let sy = f64::from(start_y.min(TOUCHPAD_MAX_COORD));
        let ex = f64::from(end_x.min(TOUCHPAD_MAX_COORD));
        let ey = f64::from(end_y.min(TOUCHPAD_MAX_COORD));

        self.touch(sx as u16, sy as u16, TouchAction::Press).await?;

        if duration_ms > 0 {
            let steps = (duration_ms / TOUCHPAD_STEP_MS).max(1);
            let step_delay = Duration::from_millis(duration_ms / steps);
            for step in 1..steps {
                tokio::time::sleep(step_delay).await;
                let t = (step as f64) / (steps as f64);
                let cx = (sx + (ex - sx) * t).clamp(0.0, f64::from(TOUCHPAD_MAX_COORD)) as u16;
                let cy = (sy + (ey - sy) * t).clamp(0.0, f64::from(TOUCHPAD_MAX_COORD)) as u16;
                self.touch(cx, cy, TouchAction::Hold).await?;
            }
            tokio::time::sleep(step_delay).await;
        }

        self.touch(ex as u16, ey as u16, TouchAction::Release).await
    }

    /// Send a touchpad click (Select down/up + [`TouchAction::Click`]).
    pub async fn click(&self) -> Result<()> {
        self.hid_command(true, RemoteButton::Select).await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.hid_command(false, RemoteButton::Select).await?;
        self.touch(TOUCHPAD_MAX_COORD, TOUCHPAD_MAX_COORD, TouchAction::Click)
            .await
    }

    // -----------------------------------------------------------------------
    // Companion RTI Keyboard (`_tiStart`, `_tiStop`, `_tiC`)
    // -----------------------------------------------------------------------

    /// Resync the RTI keyboard session (`_tiStop` + `_tiStart`) and return the
    /// current [`TextInputSession`], if a text field is focused on the Apple TV.
    pub async fn text_input_refresh(&self) -> Result<Option<TextInputSession>> {
        let _ = self.request("_tiStop", OpackValue::Dict(Vec::new())).await;
        let resp = self
            .request("_tiStart", OpackValue::Dict(Vec::new()))
            .await?;

        let maybe_session = match resp
            .get("_c")
            .and_then(|c| c.get("_tiD"))
            .and_then(OpackValue::as_bytes)
        {
            Some(ti_bytes) => Some(rti::parse_text_input_session(ti_bytes)?),
            None => None,
        };

        let had_session = {
            let mut slot = self.text_input.lock().unwrap_or_else(|e| e.into_inner());
            let prev = slot.is_some();
            *slot = maybe_session.clone();
            prev
        };

        match (&maybe_session, had_session) {
            (Some(s), false) => {
                let _ = self
                    .events_tx
                    .send(CompanionEvent::TextInputStarted(s.clone()));
            }
            (Some(s), true) => {
                let _ = self
                    .events_tx
                    .send(CompanionEvent::TextInputUpdated(s.clone()));
            }
            (None, true) => {
                let _ = self.events_tx.send(CompanionEvent::TextInputStopped);
            }
            (None, false) => {}
        }

        Ok(maybe_session)
    }

    async fn active_rti_uuid(&self) -> Result<Vec<u8>> {
        if let Some(session) = self.current_text_input() {
            return Ok(session.session_uuid);
        }
        if let Some(session) = self.text_input_refresh().await? {
            return Ok(session.session_uuid);
        }
        Err(Error::Rti("no active Apple TV text input session".into()))
    }

    async fn send_rti_operations(&self, rti_data: Vec<u8>) -> Result<()> {
        self.send_event(
            "_tiC",
            OpackValue::dict([
                ("_tiV", OpackValue::from(1u64)),
                ("_tiD", OpackValue::from(rti_data)),
            ]),
        )
        .await
    }

    /// Insert `text` into the currently focused Apple TV text field via RTI `_tiC`.
    pub async fn text_input_insert(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let uuid = self.active_rti_uuid().await?;
        let payload = rti::encode_rti_insert(&uuid, text)?;
        self.send_rti_operations(payload).await?;
        if let Some(ref mut session) = *self.text_input.lock().unwrap_or_else(|e| e.into_inner()) {
            session.text.push_str(text);
        }
        Ok(())
    }

    /// Delete `count` characters backward in the currently focused Apple TV text field.
    pub async fn text_input_delete_backward(&self, count: usize) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let uuid = self.active_rti_uuid().await?;
        let payload = rti::encode_rti_delete_backward(&uuid, count)?;
        self.send_rti_operations(payload).await?;
        if let Some(ref mut session) = *self.text_input.lock().unwrap_or_else(|e| e.into_inner()) {
            for _ in 0..count {
                if session.text.pop().is_none() {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Clear all text in the currently focused Apple TV text field (`textToAssert = ""`).
    pub async fn text_input_clear(&self) -> Result<()> {
        let uuid = self.active_rti_uuid().await?;
        let payload = rti::encode_rti_clear(&uuid)?;
        self.send_rti_operations(payload).await?;
        if let Some(ref mut session) = *self.text_input.lock().unwrap_or_else(|e| e.into_inner()) {
            session.text.clear();
        }
        Ok(())
    }

    /// Replace the contents of the currently focused Apple TV text field with `text`.
    /// Resyncs the RTI session first (matching `pyatv`), clears existing text, and
    /// inserts `text` if non-empty.
    pub async fn text_input_set(&self, text: &str) -> Result<()> {
        let session = self
            .text_input_refresh()
            .await?
            .ok_or_else(|| Error::Rti("no active Apple TV text input session".into()))?;
        let clear_payload = rti::encode_rti_clear(&session.session_uuid)?;
        self.send_rti_operations(clear_payload).await?;
        if !text.is_empty() {
            let insert_payload = rti::encode_rti_insert(&session.session_uuid, text)?;
            self.send_rti_operations(insert_payload).await?;
        }
        if let Some(ref mut cached) = *self.text_input.lock().unwrap_or_else(|e| e.into_inner()) {
            cached.text = text.to_string();
        }
        Ok(())
    }

    /// Submit the currently focused Apple TV text field (inserts `"\n"` via RTI `_tiC`).
    pub async fn text_input_submit(&self) -> Result<()> {
        let uuid = self.active_rti_uuid().await?;
        let payload = rti::encode_rti_submit(&uuid)?;
        self.send_rti_operations(payload).await
    }

    // -----------------------------------------------------------------------
    // Media control, volume, captions, power, apps, and user accounts
    // -----------------------------------------------------------------------

    /// Send a Companion media control command (`_mcc`).
    pub async fn media_control(&self, cmd: MediaControlCommand) -> Result<()> {
        self.request(
            "_mcc",
            OpackValue::dict([("_mcc", OpackValue::from(cmd as u64))]),
        )
        .await?;
        Ok(())
    }

    /// Query the current volume level (`0.0..=1.0`) via Companion `_mcc` (`GetVolume`).
    pub async fn get_volume(&self) -> Result<f32> {
        let resp = self
            .request(
                "_mcc",
                OpackValue::dict([(
                    "_mcc",
                    OpackValue::from(MediaControlCommand::GetVolume as u64),
                )]),
            )
            .await?;
        let vol = resp
            .get("_c")
            .and_then(|c| c.get("_vol"))
            .and_then(OpackValue::as_f64)
            .ok_or_else(|| Error::Protocol("Companion GetVolume response missing `_vol`".into()))?;
        if !vol.is_finite() {
            return Err(Error::Protocol(
                "Companion GetVolume returned non-finite volume".into(),
            ));
        }
        Ok((vol as f32).clamp(0.0, 1.0))
    }

    /// Set the volume level (`0.0..=1.0`) via Companion `_mcc` (`SetVolume`).
    /// Rejects non-finite (`NaN` / `±Inf`) values.
    pub async fn set_volume(&self, level: f32) -> Result<()> {
        if !level.is_finite() {
            return Err(Error::InvalidArgument(format!(
                "volume level must be finite (got {level})"
            )));
        }
        let clamped = f64::from(level).clamp(0.0, 1.0);
        self.request(
            "_mcc",
            OpackValue::dict([
                (
                    "_mcc",
                    OpackValue::from(MediaControlCommand::SetVolume as u64),
                ),
                ("_vol", OpackValue::Float(clamped)),
            ]),
        )
        .await?;
        Ok(())
    }

    /// Skip playback forward (positive) or backward (negative) by `seconds` via
    /// Companion `_mcc` (`SkipBy`). Rejects non-finite values.
    pub async fn skip_by(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            return Err(Error::InvalidArgument(format!(
                "skip interval must be finite (got {seconds})"
            )));
        }
        self.request(
            "_mcc",
            OpackValue::dict([
                ("_mcc", OpackValue::from(MediaControlCommand::SkipBy as u64)),
                ("_skpS", OpackValue::Float(seconds)),
            ]),
        )
        .await?;
        Ok(())
    }

    /// Query caption/subtitle settings via Companion `_mcc` (`GetCaptionSettings`).
    pub async fn get_caption_settings(&self) -> Result<OpackValue> {
        let resp = self
            .request(
                "_mcc",
                OpackValue::dict([(
                    "_mcc",
                    OpackValue::from(MediaControlCommand::GetCaptionSettings as u64),
                )]),
            )
            .await?;
        Ok(resp
            .get("_c")
            .cloned()
            .unwrap_or_else(|| OpackValue::Dict(Vec::new())))
    }

    /// Update caption/subtitle settings via Companion `_mcc` (`SetCaptionSettings`).
    /// `settings` must be an [`OpackValue::Dict`] of caption parameters.
    pub async fn set_caption_settings(&self, settings: OpackValue) -> Result<()> {
        let OpackValue::Dict(mut entries) = settings else {
            return Err(Error::InvalidArgument(
                "caption settings must be an OPACK dictionary".into(),
            ));
        };
        entries.insert(
            0,
            (
                OpackValue::from("_mcc"),
                OpackValue::from(MediaControlCommand::SetCaptionSettings as u64),
            ),
        );
        self.request("_mcc", OpackValue::Dict(entries)).await?;
        Ok(())
    }

    /// Toggle closed captions/subtitles on modern tvOS (tvOS 17+) via
    /// Companion `ToggleCaptions` (`CaptionsEnabled = "YES" | "NO"`).
    pub async fn toggle_captions(&self, enabled: bool) -> Result<()> {
        self.request(
            "ToggleCaptions",
            OpackValue::dict([(
                "CaptionsEnabled",
                OpackValue::from(if enabled { "YES" } else { "NO" }),
            )]),
        )
        .await?;
        Ok(())
    }

    /// Query the active closed-caption setting via modern `MediaControlCommand`
    /// (`MediaControlCommand = 12` -> `MediaCaptionSetting`), falling back to
    /// legacy `_mcc` (`_mcs`) for older tvOS releases.
    pub async fn get_caption_setting(&self) -> Result<CaptionSetting> {
        let modern = self
            .request(
                "MediaControlCommand",
                OpackValue::dict([(
                    "MediaControlCommand",
                    OpackValue::from(MediaControlCommand::GetCaptionSettings as u64),
                )]),
            )
            .await;
        if let Ok(resp) = modern
            && let Some(raw) = resp
                .get("_c")
                .and_then(|c| c.get("MediaCaptionSetting"))
                .and_then(OpackValue::as_u64)
            && let Some(setting) = CaptionSetting::from_raw(raw)
        {
            return Ok(setting);
        }

        let legacy = self.get_caption_settings().await?;
        let raw = legacy
            .get("_mcs")
            .or_else(|| legacy.get("MediaCaptionSetting"))
            .and_then(OpackValue::as_u64)
            .ok_or_else(|| {
                Error::Protocol("Companion caption query missing setting value".into())
            })?;
        CaptionSetting::from_raw(raw).ok_or_else(|| {
            Error::Protocol(format!("unknown Companion caption setting value: {raw}"))
        })
    }

    /// Update the closed-caption setting via modern `MediaControlCommand`
    /// (`MediaControlCommand = 13`, `MediaCaptionSetting`), falling back to
    /// legacy `_mcc` (`_mcs`) if unsupported.
    pub async fn set_caption_setting(&self, setting: CaptionSetting) -> Result<()> {
        let modern = self
            .request(
                "MediaControlCommand",
                OpackValue::dict([
                    (
                        "MediaControlCommand",
                        OpackValue::from(MediaControlCommand::SetCaptionSettings as u64),
                    ),
                    ("MediaCaptionSetting", OpackValue::from(setting as u64)),
                ]),
            )
            .await;
        if modern.is_ok() {
            return Ok(());
        }
        self.set_caption_settings(OpackValue::dict([(
            "_mcs",
            OpackValue::from(setting as u64),
        )]))
        .await
    }

    /// Toggle Apple TV's "Reduce Loud Sounds" audio setting via Companion
    /// `ToggleReduceLoudSounds` (`ReduceLoundSoundsEnabled = "YES" | "NO"` —
    /// preserving Apple's literal key spelling in `TVRemoteCore`).
    pub async fn toggle_reduce_loud_sounds(&self, enabled: bool) -> Result<()> {
        self.request(
            "ToggleReduceLoudSounds",
            reduce_loud_sounds_content(enabled),
        )
        .await?;
        Ok(())
    }

    /// Switch Apple TV's system appearance between Light (`true`) and Dark
    /// (`false`) via Companion `ToggleSystemAppearance` (`SystemAppearanceLight`).
    pub async fn toggle_system_appearance(&self, light: bool) -> Result<()> {
        self.request("ToggleSystemAppearance", system_appearance_content(light))
            .await?;
        Ok(())
    }

    /// Fetch the current Companion-native Now Playing snapshot
    /// (`FetchCurrentNowPlayingInfoEvent` -> `NowPlayingInfoKey`).
    pub async fn fetch_now_playing_info(&self) -> Result<Option<CompanionNowPlaying>> {
        let resp = self
            .request(
                "FetchCurrentNowPlayingInfoEvent",
                OpackValue::Dict(Vec::new()),
            )
            .await?;
        let Some(raw) = resp
            .get("_c")
            .and_then(|c| c.get("NowPlayingInfoKey"))
            .and_then(OpackValue::as_bytes)
        else {
            return Ok(None);
        };
        decode_companion_now_playing(raw).map(Some)
    }

    /// Fetch dynamic supported action capabilities (`FetchSupportedActionsEvent`,
    /// e.g. whether the current app supports Live TV Guide / channel controls).
    pub async fn fetch_supported_actions(&self) -> Result<SupportedActions> {
        let resp = self
            .request("FetchSupportedActionsEvent", OpackValue::Dict(Vec::new()))
            .await?;
        let guide_supported = resp
            .get("_c")
            .and_then(|c| c.get("GuideSupportedKey"))
            .map(|v| {
                v.as_bool()
                    .or_else(|| v.as_u64().map(|n| n != 0))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        Ok(SupportedActions { guide_supported })
    }

    /// Query modern media control capability flags (`FetchMediaControlStatus`).
    pub async fn fetch_media_control_status(&self) -> Result<MediaControlFlags> {
        let resp = self
            .request("FetchMediaControlStatus", OpackValue::Dict(Vec::new()))
            .await?;
        let raw = resp
            .get("_c")
            .and_then(|c| c.get("MediaControlFlags").or_else(|| c.get("_mcF")))
            .and_then(OpackValue::as_u64)
            .unwrap_or(0);
        let flags = MediaControlFlags::from_bits(raw);
        *self
            .media_control_flags
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = flags;
        Ok(flags)
    }

    /// Fetch the Apple TV "Up Next" / Continue Watching queue (`FetchUpNextInfoEvent`).
    pub async fn fetch_up_next(&self, pagination_token: Option<&str>) -> Result<UpNextPage> {
        let token_val = match pagination_token {
            Some(tok) if !tok.is_empty() => OpackValue::from(tok),
            _ => OpackValue::Null,
        };
        let resp = self
            .request(
                "FetchUpNextInfoEvent",
                OpackValue::dict([("PaginationTokenKey", token_val)]),
            )
            .await?;
        Ok(parse_up_next_page(resp.get("_c")))
    }

    /// Start playing an item on Apple TV (`PlayMediaEvent`), either by media
    /// `identifier` + `kind` (`TVRCMediaInfoKind`) or by deep-link `url`.
    pub async fn play_media(
        &self,
        identifier: Option<&str>,
        kind: Option<u64>,
        url: Option<&str>,
    ) -> Result<()> {
        let content = play_media_content(identifier, kind, url)?;
        self.request("PlayMediaEvent", content).await?;
        Ok(())
    }

    /// Mark an Up Next media item as watched (`MarkAsWatchedEvent`).
    pub async fn mark_as_watched(&self, media_identifier: &str) -> Result<()> {
        if media_identifier.is_empty() {
            return Err(Error::InvalidArgument(
                "media_identifier must not be empty".into(),
            ));
        }
        self.request(
            "MarkAsWatchedEvent",
            OpackValue::dict([("IdentifierKey", OpackValue::from(media_identifier))]),
        )
        .await?;
        Ok(())
    }

    /// Add a media item to Apple TV Up Next (`AddToUpNextEvent`).
    pub async fn add_to_up_next(&self, media_identifier: &str) -> Result<()> {
        if media_identifier.is_empty() {
            return Err(Error::InvalidArgument(
                "media_identifier must not be empty".into(),
            ));
        }
        self.request(
            "AddToUpNextEvent",
            OpackValue::dict([("IdentifierKey", OpackValue::from(media_identifier))]),
        )
        .await?;
        Ok(())
    }

    /// Remove a media item from Apple TV Up Next (`RemoveFromUpNextEvent`).
    pub async fn remove_from_up_next(&self, media_identifier: &str) -> Result<()> {
        if media_identifier.is_empty() {
            return Err(Error::InvalidArgument(
                "media_identifier must not be empty".into(),
            ));
        }
        self.request(
            "RemoveFromUpNextEvent",
            OpackValue::dict([("IdentifierKey", OpackValue::from(media_identifier))]),
        )
        .await?;
        Ok(())
    }

    /// Fetch metadata for the paired physical Siri Remote (`FetchSiriRemoteInfo`).
    pub async fn fetch_siri_remote_info(&self) -> Result<Option<SiriRemoteInfo>> {
        let resp = self
            .request("FetchSiriRemoteInfo", OpackValue::Dict(Vec::new()))
            .await?;
        let Some(raw) = resp
            .get("_c")
            .and_then(|c| c.get("SiriRemoteInfoKey"))
            .and_then(OpackValue::as_bytes)
        else {
            return Ok(None);
        };
        decode_siri_remote_info(raw).map(Some)
    }

    /// Toggle Fast Find My BLE advertising on the paired Siri Remote (`ToggleFindingMode`).
    pub async fn toggle_finding_mode(&self, enabled: bool) -> Result<()> {
        self.request(
            "ToggleFindingMode",
            OpackValue::dict([(
                "FindingModeEnabledKey",
                OpackValue::from(if enabled { "YES" } else { "NO" }),
            )]),
        )
        .await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Siri Push-to-Talk Audio Streaming (`_siriStart`, `_siA`, `_siriStop`)
    // -----------------------------------------------------------------------

    /// Begin a Companion Siri audio streaming session (`_siriStart`).
    /// Typically paired with `hid_command(true, RemoteButton::Siri)`.
    pub async fn siri_start(&self) -> Result<()> {
        self.request("_siriStart", OpackValue::Dict(Vec::new()))
            .await?;
        Ok(())
    }

    /// Stream one or more 16 kHz mono 20 ms Opus packets to Apple TV Siri
    /// (`_siA`), matching Apple `RPSiriSession`'s integer-keyed OPACK payload.
    ///
    /// - `opus_data`: raw concatenated Opus packet bytes.
    /// - `gain`: linear RMS amplitude (`0.0..=1.0`, must be finite).
    /// - `packet_sizes`: byte length of each Opus packet within `opus_data`.
    pub async fn siri_audio(
        &self,
        opus_data: Vec<u8>,
        gain: f32,
        packet_sizes: &[u32],
    ) -> Result<()> {
        let content = siri_audio_content(opus_data, gain, packet_sizes)?;
        self.send_event("_siA", content).await
    }

    /// End the active Companion Siri audio streaming session (`_siriStop`).
    /// Typically paired with `hid_command(false, RemoteButton::Siri)`.
    pub async fn siri_stop(&self) -> Result<()> {
        self.request("_siriStop", OpackValue::Dict(Vec::new()))
            .await?;
        Ok(())
    }

    /// Wake the Apple TV.
    pub async fn wake(&self) -> Result<()> {
        self.press_button(RemoteButton::Wake).await
    }

    /// Put the Apple TV to sleep.
    pub async fn sleep(&self) -> Result<()> {
        self.press_button(RemoteButton::Sleep).await
    }

    /// Query current tvOS attention / power state (`Awake`, `Asleep`, `Screensaver`).
    pub async fn power_state(&self) -> Result<PowerState> {
        let resp = self
            .request("FetchAttentionState", OpackValue::Dict(Vec::new()))
            .await?;
        let state = resp
            .get("_c")
            .and_then(|c| c.get("state"))
            .and_then(OpackValue::as_u64)
            .unwrap_or(0);
        Ok(PowerState::from_companion_state(state))
    }

    /// List launchable applications installed on the Apple TV, requesting rich
    /// metadata (`IncludeAppMetadataKey = true`) including native app icon bytes
    /// when supported by tvOS, with automatic fallback to `{bundleId: name}` maps.
    pub async fn app_list(&self) -> Result<Vec<AppInfo>> {
        let resp = match self
            .request(
                "FetchLaunchableApplicationsEvent",
                OpackValue::dict([("IncludeAppMetadataKey", OpackValue::Bool(true))]),
            )
            .await
        {
            Ok(resp) => resp,
            Err(_) => {
                self.request(
                    "FetchLaunchableApplicationsEvent",
                    OpackValue::Dict(Vec::new()),
                )
                .await?
            }
        };
        Ok(parse_app_list(resp.get("_c")))
    }

    /// Launch an app by bundle ID (e.g. `com.netflix.Netflix`) or URL scheme.
    pub async fn launch_app(&self, bundle_id_or_url: &str) -> Result<()> {
        let key = if bundle_id_or_url.contains("://") {
            "_urlS"
        } else {
            "_bundleID"
        };
        self.request(
            "_launchApp",
            OpackValue::dict([(key, OpackValue::from(bundle_id_or_url))]),
        )
        .await?;
        Ok(())
    }

    /// List user accounts / profiles available on the Apple TV.
    pub async fn account_list(&self) -> Result<Vec<UserAccount>> {
        let resp = self
            .request("FetchUserAccountsEvent", OpackValue::Dict(Vec::new()))
            .await?;
        let mut accounts = Vec::new();
        if let Some(map) = resp.get("_c").and_then(OpackValue::as_string_map) {
            for (account_id, name) in map {
                accounts.push(UserAccount { account_id, name });
            }
        }
        Ok(accounts)
    }

    /// Switch the active Apple TV user profile by `account_id`.
    pub async fn switch_account(&self, account_id: &str) -> Result<()> {
        self.request(
            "SwitchUserAccountEvent",
            OpackValue::dict([("SwitchAccountID", OpackValue::from(account_id))]),
        )
        .await?;
        Ok(())
    }
}

fn touch_event_content(x: u16, y: u16, action: TouchAction, timestamp_ns: u64) -> OpackValue {
    OpackValue::dict([
        ("_ns", OpackValue::from(timestamp_ns)),
        ("_tFg", OpackValue::from(1u64)),
        (
            "_cx",
            OpackValue::from(u64::from(x.min(TOUCHPAD_MAX_COORD))),
        ),
        ("_tPh", OpackValue::from(action as u64)),
        (
            "_cy",
            OpackValue::from(u64::from(y.min(TOUCHPAD_MAX_COORD))),
        ),
    ])
}

fn siri_audio_content(opus_data: Vec<u8>, gain: f32, packet_sizes: &[u32]) -> Result<OpackValue> {
    if !gain.is_finite() {
        return Err(Error::InvalidArgument(format!(
            "Siri audio gain must be finite (got {gain})"
        )));
    }
    let mut descriptors = Vec::with_capacity(packet_sizes.len());
    let mut offset: u64 = 0;
    for &size in packet_sizes {
        descriptors.push(OpackValue::Dict(vec![
            (OpackValue::from(1u64), OpackValue::from(u64::from(size))),
            (OpackValue::from(2u64), OpackValue::from(offset)),
        ]));
        offset = offset
            .checked_add(u64::from(size))
            .ok_or_else(|| Error::InvalidArgument("Siri packet offset overflow".into()))?;
    }
    if offset > opus_data.len() as u64 {
        return Err(Error::InvalidArgument(format!(
            "Siri packet sizes sum ({offset}) exceeds opus_data length ({})",
            opus_data.len()
        )));
    }
    Ok(OpackValue::Dict(vec![
        (OpackValue::from(3u64), OpackValue::Bytes(opus_data)),
        (
            OpackValue::from(4u64),
            OpackValue::Float(f64::from(gain.clamp(0.0, 1.0))),
        ),
        (OpackValue::from(5u64), OpackValue::Array(descriptors)),
    ]))
}

fn reduce_loud_sounds_content(enabled: bool) -> OpackValue {
    OpackValue::dict([(
        // Apple's literal key spelling in TVRemoteCore / TVRemoteIntentExtension.
        "ReduceLoundSoundsEnabled",
        OpackValue::from(if enabled { "YES" } else { "NO" }),
    )])
}

fn system_appearance_content(light: bool) -> OpackValue {
    OpackValue::dict([(
        "SystemAppearanceLight",
        OpackValue::from(if light { "YES" } else { "NO" }),
    )])
}

fn play_media_content(
    identifier: Option<&str>,
    kind: Option<u64>,
    url: Option<&str>,
) -> Result<OpackValue> {
    if let (Some(id), Some(k)) = (identifier.filter(|s| !s.is_empty()), kind) {
        return Ok(OpackValue::dict([
            ("IdentifierKey", OpackValue::from(id)),
            ("KindKey", OpackValue::from(k)),
        ]));
    }
    if let Some(u) = url.filter(|s| !s.is_empty()) {
        return Ok(OpackValue::dict([("TVRCURLKey", OpackValue::from(u))]));
    }
    Err(Error::InvalidArgument(
        "PlayMediaEvent requires either (identifier + kind) or url".into(),
    ))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn dropping_io_tasks_stops_both_tasks() {
        use std::future::pending;

        let reader = tokio::spawn(pending::<()>());
        let writer = tokio::spawn(pending::<()>());
        let tasks = super::IoTasks {
            reader: reader.abort_handle(),
            writer: writer.abort_handle(),
        };
        drop(tasks);
        assert!(reader.await.unwrap_err().is_cancelled());
        assert!(writer.await.unwrap_err().is_cancelled());
    }

    use super::*;

    #[test]
    fn touch_event_content_clamps_and_roundtrips_opack() {
        let content = touch_event_content(1500, 420, TouchAction::Hold, 15_000_000_000);
        let packed = opack::pack(&content);
        let (unpacked, rest) = opack::unpack(&packed).unwrap();
        assert!(rest.is_empty());
        assert_eq!(
            unpacked.get("_ns").and_then(OpackValue::as_u64),
            Some(15_000_000_000)
        );
        assert_eq!(unpacked.get("_tFg").and_then(OpackValue::as_u64), Some(1));
        assert_eq!(unpacked.get("_cx").and_then(OpackValue::as_u64), Some(1000));
        assert_eq!(unpacked.get("_cy").and_then(OpackValue::as_u64), Some(420));
        assert_eq!(unpacked.get("_tPh").and_then(OpackValue::as_u64), Some(3));
    }

    #[test]
    fn siri_audio_content_encodes_integer_keys_and_validates() {
        let payload = siri_audio_content(vec![1, 2, 3, 4, 5], 0.42, &[3, 2]).unwrap();
        let packed = opack::pack(&payload);
        let (unpacked, rest) = opack::unpack(&packed).unwrap();
        assert!(rest.is_empty());
        assert_eq!(unpacked, payload);

        assert!(siri_audio_content(vec![1, 2], f32::NAN, &[2]).is_err());
        assert!(siri_audio_content(vec![1, 2], 0.5, &[3]).is_err());
    }

    #[test]
    fn toggle_and_play_media_payloads() {
        assert_eq!(
            reduce_loud_sounds_content(true)
                .get("ReduceLoundSoundsEnabled")
                .and_then(OpackValue::as_str),
            Some("YES")
        );
        assert_eq!(
            system_appearance_content(false)
                .get("SystemAppearanceLight")
                .and_then(OpackValue::as_str),
            Some("NO")
        );
        assert!(play_media_content(None, None, None).is_err());
        assert_eq!(
            play_media_content(Some("umc.cmc.123"), Some(2), None)
                .unwrap()
                .get("KindKey")
                .and_then(OpackValue::as_u64),
            Some(2)
        );
    }
}
