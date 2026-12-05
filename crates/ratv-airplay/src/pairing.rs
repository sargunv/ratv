//! AirPlay 2 HAP Pair-Setup (on-screen PIN) handshake.

use ratv_hap::srp::PairSetupState;
use ratv_hap::tlv8::{check_tlv_error, read_tlv};
use ratv_hap::{HapCredentials, HapStream};
use tokio::net::TcpStream;

use crate::rtsp::{AIRPLAY_PAIR_UA, send_http_request};
use crate::{Error, Result};

fn pair_headers() -> Vec<(&'static str, String)> {
    vec![
        ("User-Agent", AIRPLAY_PAIR_UA.to_string()),
        ("Connection", "keep-alive".to_string()),
        ("X-Apple-HKP", "3".to_string()),
        ("Content-Type", "application/octet-stream".to_string()),
    ]
}

/// Active AirPlay 2 HAP Pair-Setup session waiting for the 4-digit TV PIN.
pub struct AirPlayPairing {
    stream: HapStream,
    state: PairSetupState,
    m2_body: Vec<u8>,
}

impl AirPlayPairing {
    /// Start AirPlay 2 Pair-Setup against `host:port` (typically TCP port 7000).
    ///
    /// Causes the Apple TV to display a 4-digit pairing PIN on screen.
    pub async fn start(host: &str, port: u16) -> Result<Self> {
        let tcp = TcpStream::connect((host, port)).await?;
        let _ = tcp.set_nodelay(true);
        let mut stream = HapStream::new(tcp);
        let headers = pair_headers();

        // Trigger on-screen PIN display.
        let pin_resp = send_http_request(
            &mut stream,
            "POST",
            "/pair-pin-start",
            "HTTP/1.1",
            &headers,
            &[],
        )
        .await?;
        let pin_status = pin_resp.status_code()?;
        if pin_status != 200 {
            return Err(Error::HttpStatus {
                method: "POST".into(),
                uri: "/pair-pin-start".into(),
                status: pin_status,
            });
        }

        // M1 -> M2
        let state = PairSetupState::new();
        let m1 = state.m1_tlv();
        let m2_resp = send_http_request(
            &mut stream,
            "POST",
            "/pair-setup",
            "HTTP/1.1",
            &headers,
            &m1,
        )
        .await?;
        let m2_status = m2_resp.status_code()?;
        if m2_status != 200 {
            return Err(Error::HttpStatus {
                method: "POST".into(),
                uri: "/pair-setup".into(),
                status: m2_status,
            });
        }
        let tlv = read_tlv(&m2_resp.body)?;
        check_tlv_error(&tlv)?;

        Ok(Self {
            stream,
            state,
            m2_body: m2_resp.body,
        })
    }

    /// Finish AirPlay 2 Pair-Setup with the 4-digit PIN shown on screen.
    pub async fn finish(mut self, pin: &str) -> Result<HapCredentials> {
        let headers = pair_headers();

        // M3 -> M4
        let (m3, expected_m2) = self.state.process_m2_build_m3(&self.m2_body, pin)?;
        let m4_resp = send_http_request(
            &mut self.stream,
            "POST",
            "/pair-setup",
            "HTTP/1.1",
            &headers,
            &m3,
        )
        .await?;
        let m4_status = m4_resp.status_code()?;
        if m4_status != 200 {
            return Err(Error::HttpStatus {
                method: "POST".into(),
                uri: "/pair-setup".into(),
                status: m4_status,
            });
        }

        // M5 -> M6
        let m5 = self
            .state
            .process_m4_build_m5(&m4_resp.body, &expected_m2, None)?;
        let m6_resp = send_http_request(
            &mut self.stream,
            "POST",
            "/pair-setup",
            "HTTP/1.1",
            &headers,
            &m5,
        )
        .await?;
        let m6_status = m6_resp.status_code()?;
        if m6_status != 200 {
            return Err(Error::HttpStatus {
                method: "POST".into(),
                uri: "/pair-setup".into(),
                status: m6_status,
            });
        }
        Ok(self.state.process_m6(&m6_resp.body)?)
    }
}
