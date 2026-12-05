//! Minimal HTTP/RTSP framing and 32-byte AirPlay 2 DataStream codec over [`HapStream`].

use std::collections::HashMap;
use std::io::Cursor;

use plist::{Dictionary, Value as PlistValue};
use rand::RngExt;
use ratv_hap::HapStream;

use crate::{Error, Result};

pub(crate) const AIRPLAY_PAIR_UA: &str = "AirPlay/320.20";
const AIRPLAY_RTSP_UA: &str = "AirPlay/550.10";
const BPLIST_CONTENT_TYPE: &str = "application/x-apple-binary-plist";
const DATA_HEADER_LEN: usize = 32;
const MAX_HTTP_HEADER: usize = 64 * 1024;
const MAX_HTTP_BODY: usize = 4 * 1024 * 1024;
const MAX_DATA_FRAME: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct WireMessage {
    pub first_line: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl WireMessage {
    pub fn status_code(&self) -> Result<u16> {
        let mut parts = self.first_line.split_whitespace();
        let _proto = parts.next();
        let code = parts.next().ok_or_else(|| {
            Error::Protocol(format!(
                "malformed HTTP/RTSP status line: {}",
                self.first_line
            ))
        })?;
        code.parse::<u16>()
            .map_err(|_| Error::Protocol(format!("invalid HTTP/RTSP status code: {code}")))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers.get(&lower).map(String::as_str)
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub(crate) async fn read_wire_message(stream: &mut HapStream) -> Result<WireMessage> {
    let header_end = loop {
        if let Some(pos) = find_header_end(stream.buffer()) {
            break pos;
        }
        if stream.buffer().len() > MAX_HTTP_HEADER {
            return Err(Error::Protocol("HTTP/RTSP header exceeded 64 KiB".into()));
        }
        stream.read_more().await?;
    };

    let header_bytes = stream.drain_prefix(header_end + 4);
    let header_str = String::from_utf8_lossy(&header_bytes[..header_end]);
    let mut lines = header_str.split("\r\n");
    let first_line = lines.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY {
        return Err(Error::Protocol(format!(
            "HTTP/RTSP body too large: {content_len}"
        )));
    }

    while stream.buffer().len() < content_len {
        stream.read_more().await?;
    }
    let body = if content_len > 0 {
        stream.drain_prefix(content_len)
    } else {
        Vec::new()
    };

    Ok(WireMessage {
        first_line,
        headers,
        body,
    })
}

pub(crate) async fn send_http_request(
    stream: &mut HapStream,
    method: &str,
    uri: &str,
    protocol: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> Result<WireMessage> {
    let mut req = format!("{method} {uri} {protocol}\r\n");
    for (k, v) in headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");

    let mut raw = req.into_bytes();
    raw.extend_from_slice(body);
    stream.write_all_encrypted(&raw).await?;
    read_wire_message(stream).await
}

pub(crate) fn encode_bplist(val: &PlistValue) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    val.to_writer_binary(&mut buf)?;
    Ok(buf)
}

pub(crate) fn decode_bplist(bytes: &[u8]) -> Result<PlistValue> {
    Ok(plist::from_reader(Cursor::new(bytes))?)
}

pub(crate) struct RtspClient {
    stream: HapStream,
    cseq: u32,
    session_id: u32,
    dacp_id: String,
    active_remote: u32,
}

impl RtspClient {
    pub fn new(stream: HapStream) -> Self {
        let mut rng = rand::rng();
        let session_id: u32 = rng.random();
        let dacp_raw: u64 = rng.random();
        let active_remote: u32 = rng.random();
        Self {
            stream,
            cseq: 0,
            session_id,
            dacp_id: format!("{dacp_raw:016X}"),
            active_remote,
        }
    }

    fn uri(&self) -> String {
        format!("rtsp://{}/{}", self.stream.local_ip(), self.session_id)
    }

    pub fn peer_ip(&self) -> String {
        self.stream.peer_ip()
    }

    async fn exchange(
        &mut self,
        method: &str,
        uri: Option<&str>,
        bplist_body: Option<&PlistValue>,
    ) -> Result<WireMessage> {
        let cseq = self.cseq;
        self.cseq = self.cseq.wrapping_add(1);
        let target_uri = uri.map(str::to_string).unwrap_or_else(|| self.uri());

        let mut headers = vec![
            ("User-Agent", AIRPLAY_RTSP_UA.to_string()),
            ("CSeq", cseq.to_string()),
            ("DACP-ID", self.dacp_id.clone()),
            ("Active-Remote", self.active_remote.to_string()),
            ("Client-Instance", self.dacp_id.clone()),
        ];

        let body = if let Some(val) = bplist_body {
            headers.push(("Content-Type", BPLIST_CONTENT_TYPE.to_string()));
            encode_bplist(val)?
        } else {
            Vec::new()
        };

        let resp = send_http_request(
            &mut self.stream,
            method,
            &target_uri,
            "RTSP/1.0",
            &headers,
            &body,
        )
        .await?;
        let status = resp.status_code()?;
        if status != 200 {
            return Err(Error::HttpStatus {
                method: method.to_string(),
                uri: target_uri,
                status,
            });
        }
        Ok(resp)
    }

    pub async fn setup_plist(&mut self, dict: Dictionary) -> Result<Dictionary> {
        let resp = self
            .exchange("SETUP", None, Some(&PlistValue::Dictionary(dict)))
            .await?;
        let val = decode_bplist(&resp.body)?;
        val.into_dictionary()
            .ok_or_else(|| Error::Protocol("RTSP SETUP response was not a plist dictionary".into()))
    }

    pub async fn record(&mut self) -> Result<()> {
        self.exchange("RECORD", None, None).await?;
        Ok(())
    }

    pub async fn feedback(&mut self) -> Result<()> {
        self.exchange("POST", Some("/feedback"), None).await?;
        Ok(())
    }
}

/// Encode a 32-byte big-endian AirPlay 2 DataStream frame (`DataHeader` + payload).
pub(crate) fn encode_data_frame(
    msg_type: &[u8; 12],
    command: &[u8; 4],
    seqno: u64,
    payload: &[u8],
) -> Vec<u8> {
    let total_size = (DATA_HEADER_LEN + payload.len()) as u32;
    let mut out = Vec::with_capacity(DATA_HEADER_LEN + payload.len());
    out.extend_from_slice(&total_size.to_be_bytes());
    out.extend_from_slice(msg_type);
    out.extend_from_slice(command);
    out.extend_from_slice(&seqno.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub(crate) fn encode_data_reply(seqno: u64) -> Vec<u8> {
    encode_data_frame(b"rply\0\0\0\0\0\0\0\0", b"\0\0\0\0", seqno, &[])
}

pub(crate) fn encode_mrp_data_frame(seqno: u64, mrp_msg: &[u8]) -> Result<Vec<u8>> {
    let framed = ratv_mrp::frame_mrp_messages(&[mrp_msg.to_vec()]);
    let mut params = Dictionary::new();
    params.insert("data".to_string(), PlistValue::Data(framed));
    let mut root = Dictionary::new();
    root.insert("params".to_string(), PlistValue::Dictionary(params));
    let payload = encode_bplist(&PlistValue::Dictionary(root))?;
    Ok(encode_data_frame(
        b"sync\0\0\0\0\0\0\0\0",
        b"comm",
        seqno,
        &payload,
    ))
}

#[derive(Debug)]
pub(crate) struct DataFrame {
    pub msg_type: [u8; 12],
    pub seqno: u64,
    pub payload: Vec<u8>,
}

pub(crate) async fn read_data_frame(stream: &mut HapStream) -> Result<DataFrame> {
    while stream.buffer().len() < DATA_HEADER_LEN {
        stream.read_more().await?;
    }
    let header = &stream.buffer()[..DATA_HEADER_LEN];
    let total_size = u32::from_be_bytes(header[0..4].try_into().unwrap()) as usize;
    if !(DATA_HEADER_LEN..=MAX_DATA_FRAME).contains(&total_size) {
        return Err(Error::Protocol(format!(
            "invalid AirPlay DataStream frame size: {total_size}"
        )));
    }
    while stream.buffer().len() < total_size {
        stream.read_more().await?;
    }
    let frame = stream.drain_prefix(total_size);
    let mut msg_type = [0u8; 12];
    msg_type.copy_from_slice(&frame[4..16]);
    let seqno = u64::from_be_bytes(frame[20..28].try_into().unwrap());
    let payload = frame[DATA_HEADER_LEN..].to_vec();
    Ok(DataFrame {
        msg_type,
        seqno,
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratv_mrp::MrpCommand;

    #[test]
    fn encodes_32_byte_data_stream_header_big_endian() {
        let frame = encode_data_reply(0x0102_0304_0506_0708);
        assert_eq!(frame.len(), 32);
        assert_eq!(&frame[0..4], &32u32.to_be_bytes());
        assert_eq!(&frame[4..8], b"rply");
        assert_eq!(&frame[20..28], &0x0102_0304_0506_0708u64.to_be_bytes());
        assert_eq!(&frame[28..32], &0u32.to_be_bytes());
    }

    #[test]
    fn encodes_mrp_data_frame_as_bplist_params_data() {
        let msg = ratv_mrp::encode_send_command(MrpCommand::Pause);
        let frame = encode_mrp_data_frame(42, &msg).unwrap();
        assert_eq!(
            u32::from_be_bytes(frame[0..4].try_into().unwrap()) as usize,
            frame.len()
        );
        assert_eq!(&frame[4..8], b"sync");
        assert_eq!(&frame[16..20], b"comm");
        let plist = decode_bplist(&frame[32..]).unwrap();
        let data = plist
            .as_dictionary()
            .and_then(|d| d.get("params"))
            .and_then(PlistValue::as_dictionary)
            .and_then(|d| d.get("data"))
            .and_then(PlistValue::as_data)
            .unwrap();
        let unframed = ratv_mrp::unframe_mrp_messages(data).unwrap();
        assert_eq!(unframed, vec![msg.as_slice()]);
    }
}
