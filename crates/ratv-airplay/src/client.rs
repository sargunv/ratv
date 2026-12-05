//! Active AirPlay 2 + Tunneled MRP client.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use plist::{Dictionary, Value as PlistValue};
use rand::{Rng, RngExt};
use ratv_hap::srp::PairVerifyState;
use ratv_hap::tlv8::{check_tlv_error, read_tlv};
use ratv_hap::{HapCredentials, HapStream};
use ratv_mrp::{Artwork, MrpCommand, MrpVolumeState, NowPlaying, NowPlayingTracker};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::rtsp::{
    AIRPLAY_PAIR_UA, RtspClient, decode_bplist, encode_data_reply, encode_mrp_data_frame,
    read_data_frame, read_wire_message, send_http_request,
};
use crate::{Error, Result};

const FEEDBACK_INTERVAL: Duration = Duration::from_secs(2);
/// A keepalive slower than this means the peer is gone.
const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(5);

enum OutboundMrp {
    /// Fire a message; `sent` resolves once its frame is written to the socket.
    Send {
        bytes: Vec<u8>,
        sent: oneshot::Sender<Result<()>>,
    },
    Request {
        identifier: String,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<Vec<u8>>>,
    },
}

/// Active AirPlay 2 + Tunneled MRP client.
///
/// Maintains the RTSP `/feedback` keepalive, the EventChannel responder, and the
/// encrypted DataStreamChannel decoding live MRP [`NowPlaying`], [`Artwork`],
/// and [`MrpVolumeState`] updates and sending playback commands.
pub struct AirPlayMrpClient {
    cmd_tx: mpsc::Sender<OutboundMrp>,
    now_playing_rx: watch::Receiver<NowPlaying>,
    artwork_rx: watch::Receiver<Option<Artwork>>,
    volume_rx: watch::Receiver<MrpVolumeState>,
    queue_location: Arc<AtomicU32>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl AirPlayMrpClient {
    /// Connect to `host:port` (typically 7000), run HAP Pair-Verify, establish
    /// the AirPlay 2 EventChannel and DataStreamChannel, and perform the MRP
    /// startup handshake (`DeviceInfo`, `SetConnectionState`,
    /// `ClientUpdatesConfig`, `GetKeyboardSession`).
    pub async fn connect(
        host: &str,
        port: u16,
        creds: &HapCredentials,
        client_name: &str,
    ) -> Result<Self> {
        let tcp = TcpStream::connect((host, port)).await?;
        let _ = tcp.set_nodelay(true);
        let mut control = HapStream::new(tcp);

        let verify_headers = vec![
            ("User-Agent", AIRPLAY_PAIR_UA.to_string()),
            ("Connection", "keep-alive".to_string()),
            ("X-Apple-HKP", "3".to_string()),
            ("Content-Type", "application/octet-stream".to_string()),
        ];

        // Pair-Verify M1 -> M2
        let mut verifier = PairVerifyState::new();
        let m1 = verifier.m1_tlv();
        let m2_resp = send_http_request(
            &mut control,
            "POST",
            "/pair-verify",
            "HTTP/1.1",
            &verify_headers,
            &m1,
        )
        .await?;
        let m2_status = m2_resp.status_code()?;
        if m2_status != 200 {
            return Err(Error::HttpStatus {
                method: "POST".into(),
                uri: "/pair-verify".into(),
                status: m2_status,
            });
        }
        let m3 = verifier.process_m2_build_m3(&m2_resp.body, creds)?;

        // Pair-Verify M3 -> M4
        let m4_resp = send_http_request(
            &mut control,
            "POST",
            "/pair-verify",
            "HTTP/1.1",
            &verify_headers,
            &m3,
        )
        .await?;
        let m4_status = m4_resp.status_code()?;
        if m4_status != 200 {
            return Err(Error::HttpStatus {
                method: "POST".into(),
                uri: "/pair-verify".into(),
                status: m4_status,
            });
        }
        let tlv4 = read_tlv(&m4_resp.body)?;
        check_tlv_error(&tlv4)?;

        // Enable HAP-IP encryption on the control socket.
        let (ctrl_out, ctrl_in) = verifier.derive_keys(
            b"Control-Salt",
            b"Control-Write-Encryption-Key",
            b"Control-Read-Encryption-Key",
        )?;
        control.enable_encryption(ctrl_out, ctrl_in);

        let mut rtsp = RtspClient::new(control);
        let peer_ip = rtsp.peer_ip();

        // Locally administered client MAC for AirPlay SETUP.
        let mut mac_bytes = [0u8; 6];
        rand::rng().fill_bytes(&mut mac_bytes);
        mac_bytes[0] = (mac_bytes[0] & 0xFE) | 0x02;
        let mac_str = format!(
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            mac_bytes[0], mac_bytes[1], mac_bytes[2], mac_bytes[3], mac_bytes[4], mac_bytes[5]
        );

        // 1. SETUP EventChannel
        let mut event_req = Dictionary::new();
        event_req.insert("isRemoteControlOnly".into(), PlistValue::Boolean(true));
        event_req.insert("osName".into(), PlistValue::String("iPhone OS".into()));
        event_req.insert("sourceVersion".into(), PlistValue::String("550.10".into()));
        event_req.insert("timingProtocol".into(), PlistValue::String("None".into()));
        event_req.insert("model".into(), PlistValue::String("iPhone14,2".into()));
        event_req.insert("deviceID".into(), PlistValue::String(mac_str.clone()));
        event_req.insert("osVersion".into(), PlistValue::String("17.0".into()));
        event_req.insert("osBuildVersion".into(), PlistValue::String("21A329".into()));
        event_req.insert("macAddress".into(), PlistValue::String(mac_str));
        event_req.insert(
            "sessionUUID".into(),
            PlistValue::String(Uuid::new_v4().to_string().to_uppercase()),
        );
        event_req.insert("name".into(), PlistValue::String(client_name.to_string()));

        let event_resp = rtsp.setup_plist(event_req).await?;
        let event_port = event_resp
            .get("eventPort")
            .and_then(PlistValue::as_unsigned_integer)
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| Error::Protocol("AirPlay SETUP response missing eventPort".into()))?;

        let event_tcp = TcpStream::connect((peer_ip.as_str(), event_port)).await?;
        let _ = event_tcp.set_nodelay(true);
        let mut event_stream = HapStream::new(event_tcp);
        // Events read/write keys are intentionally swapped (receiver initiates events).
        let (ev_out, ev_in) = verifier.derive_keys(
            b"Events-Salt",
            b"Events-Read-Encryption-Key",
            b"Events-Write-Encryption-Key",
        )?;
        event_stream.enable_encryption(ev_out, ev_in);

        // 2. RECORD
        rtsp.record().await?;

        // 3. SETUP DataStreamChannel (MRP tunnel)
        // Keep seed within i64::MAX so binary plist encodes it unambiguously as signed i64.
        let seed: u64 = rand::rng().random_range(1..=(i64::MAX as u64));
        let mut stream_entry = Dictionary::new();
        stream_entry.insert("controlType".into(), PlistValue::Integer(2.into()));
        stream_entry.insert(
            "channelID".into(),
            PlistValue::String(Uuid::new_v4().to_string().to_uppercase()),
        );
        stream_entry.insert("seed".into(), PlistValue::Integer(seed.into()));
        stream_entry.insert(
            "clientUUID".into(),
            PlistValue::String(Uuid::new_v4().to_string().to_uppercase()),
        );
        stream_entry.insert("type".into(), PlistValue::Integer(130.into()));
        stream_entry.insert("wantsDedicatedSocket".into(), PlistValue::Boolean(true));
        stream_entry.insert(
            "clientTypeUUID".into(),
            PlistValue::String("1910A70F-DBC0-4242-AF95-115DB30604E1".into()),
        );

        let mut data_req = Dictionary::new();
        data_req.insert(
            "streams".into(),
            PlistValue::Array(vec![PlistValue::Dictionary(stream_entry)]),
        );
        let data_resp = rtsp.setup_plist(data_req).await?;
        let data_port = data_resp
            .get("streams")
            .and_then(PlistValue::as_array)
            .and_then(|arr| arr.first())
            .and_then(PlistValue::as_dictionary)
            .and_then(|d| d.get("dataPort"))
            .and_then(PlistValue::as_unsigned_integer)
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| {
                Error::Protocol("AirPlay SETUP response missing streams[0].dataPort".into())
            })?;

        let data_tcp = TcpStream::connect((peer_ip.as_str(), data_port)).await?;
        let _ = data_tcp.set_nodelay(true);
        let mut data_stream = HapStream::new(data_tcp);
        let ds_salt = format!("DataStream-Salt{seed}");
        let (ds_out, ds_in) = verifier.derive_keys(
            ds_salt.as_bytes(),
            b"DataStream-Output-Encryption-Key",
            b"DataStream-Input-Encryption-Key",
        )?;
        data_stream.enable_encryption(ds_out, ds_in);

        info!(
            host,
            port, event_port, data_port, "AirPlay 2 + tunneled MRP channels established"
        );

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<OutboundMrp>(32);
        let (now_playing_tx, now_playing_rx) = watch::channel(NowPlaying::default());
        let (artwork_tx, artwork_rx) = watch::channel(None);
        let (volume_tx, volume_rx) = watch::channel(MrpVolumeState::default());
        let queue_location = Arc::new(AtomicU32::new(0));
        let queue_location_bg = queue_location.clone();

        // Background EventChannel task: reply 200 OK to any incoming event notifications.
        let event_task = tokio::spawn(async move {
            loop {
                match read_wire_message(&mut event_stream).await {
                    Ok(req) => {
                        let proto = req
                            .first_line
                            .split_whitespace()
                            .nth(2)
                            .unwrap_or("RTSP/1.0");
                        let mut resp =
                            format!("{proto} 200 OK\r\nContent-Length: 0\r\nAudio-Latency: 0\r\n");
                        if let Some(server) = req.header("server") {
                            resp.push_str(&format!("Server: {server}\r\n"));
                        }
                        if let Some(cseq) = req.header("cseq") {
                            resp.push_str(&format!("CSeq: {cseq}\r\n"));
                        }
                        resp.push_str("\r\n");
                        if let Err(err) = event_stream.write_all_encrypted(resp.as_bytes()).await {
                            debug!(error = %err, "AirPlay EventChannel write ended");
                            break;
                        }
                    }
                    Err(err) => {
                        debug!(error = %err, "AirPlay EventChannel closed");
                        break;
                    }
                }
            }
        });

        // Background RTSP /feedback keepalive task (every 2 seconds).
        // Dropping `keepalive_lost` when this task ends tells the data task to
        // shut down, so watchers see the session close instead of going quiet.
        let (keepalive_lost, mut keepalive_lost_rx) = oneshot::channel::<()>();
        let feedback_task = tokio::spawn(async move {
            let _keepalive_lost = keepalive_lost;
            let mut ticker = tokio::time::interval(FEEDBACK_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                match tokio::time::timeout(FEEDBACK_TIMEOUT, rtsp.feedback()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        warn!(error = %err, "AirPlay RTSP /feedback keepalive failed");
                        break;
                    }
                    Err(_) => {
                        warn!("AirPlay RTSP /feedback keepalive timed out");
                        break;
                    }
                }
            }
        });

        // Background DataStreamChannel task: MRP startup + NowPlaying/artwork/volume decode + outbound commands.
        let unique_id = creds.client_id_str();
        let client_name_owned = client_name.to_string();
        let data_task = tokio::spawn(async move {
            let mut seqno: u64 = rand::rng().random_range(0x1_0000_0000u64..=0x1_FFFF_FFFFu64);
            let mut tracker = NowPlayingTracker::default();
            let mut pending: HashMap<String, oneshot::Sender<Result<Vec<u8>>>> = HashMap::new();

            let startup_msgs = [
                ratv_mrp::encode_device_info(&client_name_owned, &unique_id),
                ratv_mrp::encode_set_connection_state(),
                ratv_mrp::encode_client_updates_config(),
                ratv_mrp::encode_get_keyboard_session(),
            ];
            for msg in &startup_msgs {
                match encode_mrp_data_frame(seqno, msg) {
                    Ok(frame) => {
                        seqno = seqno.wrapping_add(1);
                        if let Err(err) = data_stream.write_all_encrypted(&frame).await {
                            warn!(error = %err, "AirPlay DataStream MRP startup send failed");
                            return;
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "AirPlay DataStream MRP startup encode failed");
                        return;
                    }
                }
            }

            loop {
                tokio::select! {
                    _ = &mut keepalive_lost_rx => {
                        debug!("AirPlay keepalive ended; closing DataStream");
                        break;
                    }
                    frame_res = read_data_frame(&mut data_stream) => {
                        match frame_res {
                            Ok(frame) => {
                                if !frame.payload.is_empty() {
                                    if let Ok(PlistValue::Dictionary(root)) =
                                        decode_bplist(&frame.payload)
                                    {
                                        if let Some(PlistValue::Dictionary(params)) =
                                            root.get("params")
                                        {
                                            if let Some(PlistValue::Data(raw_mrp)) =
                                                params.get("data")
                                            {
                                                match ratv_mrp::unframe_mrp_messages(raw_mrp) {
                                                    Ok(msgs) => {
                                                        let mut np_changed = false;
                                                        let mut art_changed = false;
                                                        let mut vol_changed = false;
                                                        for m in msgs {
                                                            if let Some(id) = ratv_mrp::extract_message_identifier(m) {
                                                                if let Some(waiter) = pending.remove(&id) {
                                                                    let _ = waiter.send(Ok(m.to_vec()));
                                                                }
                                                            }
                                                            let upd = tracker.apply_message_detailed(m);
                                                            np_changed |= upd.now_playing_changed;
                                                            art_changed |= upd.artwork_changed;
                                                            vol_changed |= upd.volume_changed;
                                                        }
                                                        queue_location_bg.store(
                                                            tracker.active_queue_location(),
                                                            Ordering::Relaxed,
                                                        );
                                                        if np_changed {
                                                            let _ = now_playing_tx.send(tracker.current());
                                                        }
                                                        if art_changed {
                                                            let _ = artwork_tx.send(tracker.artwork());
                                                        }
                                                        if vol_changed {
                                                            let _ = volume_tx.send(tracker.volume());
                                                        }
                                                    }
                                                    Err(err) => {
                                                        debug!(error = %err, "ignoring unparseable MRP payload");
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if frame.msg_type.starts_with(b"sync") {
                                    let reply = encode_data_reply(frame.seqno);
                                    if let Err(err) = data_stream.write_all_encrypted(&reply).await {
                                        debug!(error = %err, "AirPlay DataStream reply failed");
                                        break;
                                    }
                                }
                            }
                            Err(err) => {
                                debug!(error = %err, "AirPlay DataStream read ended");
                                break;
                            }
                        }
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else {
                            break;
                        };
                        let (mrp_bytes, pending_id, sent) = match cmd {
                            OutboundMrp::Send { bytes, sent } => (bytes, None, Some(sent)),
                            OutboundMrp::Request {
                                identifier,
                                bytes,
                                reply,
                            } => {
                                pending.insert(identifier.clone(), reply);
                                (bytes, Some(identifier), None)
                            }
                        };
                        let fail = |pending: &mut HashMap<_, oneshot::Sender<Result<Vec<u8>>>>,
                                    sent: Option<oneshot::Sender<Result<()>>>,
                                    err: Error| {
                            if let Some(sent) = sent {
                                let _ = sent.send(Err(err));
                            } else if let Some(waiter) =
                                pending_id.as_ref().and_then(|id| pending.remove(id))
                            {
                                let _ = waiter.send(Err(err));
                            }
                        };
                        match encode_mrp_data_frame(seqno, &mrp_bytes) {
                            Ok(frame) => {
                                seqno = seqno.wrapping_add(1);
                                if let Err(err) = data_stream.write_all_encrypted(&frame).await {
                                    warn!(error = %err, "AirPlay DataStream command send failed");
                                    fail(&mut pending, sent, err.into());
                                    break;
                                }
                                if let Some(sent) = sent {
                                    let _ = sent.send(Ok(()));
                                }
                            }
                            Err(err) => {
                                warn!(error = %err, "AirPlay DataStream command encode failed");
                                fail(&mut pending, sent, err);
                            }
                        }
                    }
                }
            }
            for (_, waiter) in pending.drain() {
                let _ = waiter.send(Err(Error::SessionClosed));
            }
        });

        Ok(Self {
            cmd_tx,
            now_playing_rx,
            artwork_rx,
            volume_rx,
            queue_location,
            tasks: vec![event_task, feedback_task, data_task],
        })
    }

    /// Subscribe to live [`NowPlaying`] updates decoded from tunneled MRP.
    pub fn now_playing_watch(&self) -> watch::Receiver<NowPlaying> {
        self.now_playing_rx.clone()
    }

    /// Return the latest [`NowPlaying`] snapshot.
    pub fn now_playing(&self) -> NowPlaying {
        self.now_playing_rx.borrow().clone()
    }

    /// Subscribe to live cover [`Artwork`] updates decoded from tunneled MRP.
    pub fn artwork_watch(&self) -> watch::Receiver<Option<Artwork>> {
        self.artwork_rx.clone()
    }

    /// Return the latest cached cover [`Artwork`], if available.
    pub fn artwork(&self) -> Option<Artwork> {
        self.artwork_rx.borrow().clone()
    }

    /// Actively request cover [`Artwork`] for the current queue item via MRP
    /// `PLAYBACK_QUEUE_REQUEST_MESSAGE` (useful when tvOS omits inline artwork
    /// until requested with target dimensions, e.g. `600.0 x 600.0`).
    pub async fn fetch_artwork(&self, width: f64, height: f64) -> Result<Option<Artwork>> {
        let location = self.queue_location.load(Ordering::Relaxed);
        let (identifier, bytes) = ratv_mrp::encode_playback_queue_request(location, width, height)?;
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(OutboundMrp::Request {
                identifier,
                bytes,
                reply: reply_tx,
            })
            .await
            .map_err(|_| Error::SessionClosed)?;
        let resp = tokio::time::timeout(Duration::from_secs(5), reply_rx)
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::SessionClosed)??;
        let mut art = ratv_mrp::parse_artwork_from_message(&resp);
        if let Some(ref mut a) = art {
            if a.mime_type.is_none() {
                a.mime_type = self.now_playing_rx.borrow().artwork_mime_type.clone();
            }
        }
        Ok(art)
    }

    /// Subscribe to live MRP volume availability and level updates.
    pub fn volume_watch(&self) -> watch::Receiver<MrpVolumeState> {
        self.volume_rx.clone()
    }

    /// Return the latest MRP volume state.
    pub fn volume(&self) -> MrpVolumeState {
        self.volume_rx.borrow().clone()
    }

    /// Set the Apple TV / AirPlay output volume (`0.0..=1.0`) via MRP `SET_VOLUME_MESSAGE`.
    ///
    /// Rejects non-finite values and requires an observed `output_device_uid`.
    pub async fn set_volume(&self, level: f32) -> Result<()> {
        let uid = self
            .volume_rx
            .borrow()
            .output_device_uid
            .clone()
            .ok_or_else(|| Error::Protocol("MRP output device UID is not yet known".into()))?;
        let bytes = ratv_mrp::encode_set_volume(&uid, level)?;
        self.send_mrp(bytes).await
    }

    /// Send an MRP playback command (`Play`, `Pause`, `Stop`, `NextTrack`, `Seek`, etc.).
    ///
    /// Like [`set_volume`](Self::set_volume) and [`wake`](Self::wake), this
    /// returns once the command is written to the connection, so it is safe to
    /// disconnect or drop the client immediately afterwards.
    pub async fn send_command(&self, cmd: MrpCommand) -> Result<()> {
        match cmd {
            MrpCommand::SkipForward(s) | MrpCommand::SkipBackward(s) if !s.is_finite() => {
                return Err(Error::InvalidArgument(format!(
                    "MRP skip interval must be finite (got {s})"
                )));
            }
            MrpCommand::SeekToPosition(p) if !p.is_finite() => {
                return Err(Error::InvalidArgument(format!(
                    "MRP seek position must be finite (got {p})"
                )));
            }
            _ => {}
        }
        let bytes = ratv_mrp::encode_send_command(cmd);
        self.send_mrp(bytes).await
    }

    /// Send an MRP `WAKE_DEVICE_MESSAGE`.
    pub async fn wake(&self) -> Result<()> {
        let bytes = ratv_mrp::encode_wake_device();
        self.send_mrp(bytes).await
    }

    /// Queue an MRP message and wait until its frame is written to the
    /// DataStream socket, so dropping the client afterwards cannot lose it.
    async fn send_mrp(&self, bytes: Vec<u8>) -> Result<()> {
        let (sent, sent_rx) = oneshot::channel();
        self.cmd_tx
            .send(OutboundMrp::Send { bytes, sent })
            .await
            .map_err(|_| Error::SessionClosed)?;
        sent_rx.await.map_err(|_| Error::SessionClosed)?
    }

    /// Check whether the underlying MRP data channel is still alive.
    ///
    /// The session closes when the DataStream drops or a `/feedback` keepalive
    /// fails or goes unanswered for 5 seconds; the watch receivers then report
    /// the sender as closed.
    pub fn is_alive(&self) -> bool {
        !self.cmd_tx.is_closed() && self.tasks.iter().all(|t| !t.is_finished())
    }

    /// Stop all background AirPlay/MRP tasks immediately.
    pub fn disconnect(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Drop for AirPlayMrpClient {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
