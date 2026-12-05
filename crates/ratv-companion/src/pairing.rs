//! Interactive HAP Pair-Setup (4-digit PIN) for Apple TV Companion Link.

use std::fmt;
use std::time::Duration;

use ratv_hap::HapCredentials;
use ratv_hap::srp::PairSetupState;
use ratv_opack::{self as opack, OpackValue};
use tokio::net::TcpStream;

use crate::frame::{FrameType, extract_pairing_tlv, read_frame, write_frame};
use crate::{Error, Result};

/// Interactive HAP Pair-Setup session for Companion Link.
///
/// Call [`CompanionPairing::start`] to trigger the 4-digit PIN overlay on the
/// Apple TV, then call [`CompanionPairing::finish`] with the displayed PIN and
/// a client display name to obtain persistent [`HapCredentials`].
pub struct CompanionPairing {
    stream: TcpStream,
    state: PairSetupState,
    m2_tlv: Vec<u8>,
}

impl fmt::Debug for CompanionPairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompanionPairing")
            .field("peer", &self.stream.peer_addr().ok())
            .finish_non_exhaustive()
    }
}

impl CompanionPairing {
    /// Connect to Companion Link and trigger the 4-digit PIN overlay on the TV.
    pub async fn start(host: &str, port: u16) -> Result<Self> {
        let addr = format!("{host}:{port}");
        let mut stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to Companion at {addr}")))??;
        let _ = stream.set_nodelay(true);

        let state = PairSetupState::new();
        let m1_msg = OpackValue::dict([
            ("_pd", OpackValue::from(state.m1_tlv())),
            ("_pwTy", OpackValue::from(1u64)),
        ]);
        write_frame(&mut stream, None, FrameType::PsStart, &opack::pack(&m1_msg)).await?;

        let (ft, raw) =
            tokio::time::timeout(Duration::from_secs(10), read_frame(&mut stream, None))
                .await
                .map_err(|_| Error::Timeout("waiting for Companion PS_Next (M2)".into()))??;
        if ft != FrameType::PsNext.as_u8() {
            return Err(Error::Protocol(format!(
                "expected Companion PS_Next (4), got frame type {ft}"
            )));
        }
        let (resp, _) = opack::unpack(&raw)?;
        let m2_tlv = extract_pairing_tlv(&resp)?;

        Ok(Self {
            stream,
            state,
            m2_tlv,
        })
    }

    /// Complete pairing using the 4-digit PIN shown on screen and return persistent [`HapCredentials`].
    pub async fn finish(mut self, pin: &str, display_name: &str) -> Result<HapCredentials> {
        let (m3_tlv, expected_m2) = self.state.process_m2_build_m3(&self.m2_tlv, pin)?;
        let m3_msg = OpackValue::dict([
            ("_pd", OpackValue::from(m3_tlv)),
            ("_pwTy", OpackValue::from(1u64)),
        ]);
        write_frame(
            &mut self.stream,
            None,
            FrameType::PsNext,
            &opack::pack(&m3_msg),
        )
        .await?;

        let (_, raw_m4) =
            tokio::time::timeout(Duration::from_secs(10), read_frame(&mut self.stream, None))
                .await
                .map_err(|_| Error::Timeout("waiting for Companion M4".into()))??;
        let (resp_m4, _) = opack::unpack(&raw_m4)?;
        let m4_tlv = extract_pairing_tlv(&resp_m4)?;

        let name_opack = opack::pack(&OpackValue::dict([("name", display_name)]));
        let m5_tlv =
            self.state
                .process_m4_build_m5(&m4_tlv, &expected_m2, Some(name_opack.as_slice()))?;
        let m5_msg = OpackValue::dict([
            ("_pd", OpackValue::from(m5_tlv)),
            ("_pwTy", OpackValue::from(1u64)),
        ]);
        write_frame(
            &mut self.stream,
            None,
            FrameType::PsNext,
            &opack::pack(&m5_msg),
        )
        .await?;

        let (_, raw_m6) =
            tokio::time::timeout(Duration::from_secs(10), read_frame(&mut self.stream, None))
                .await
                .map_err(|_| Error::Timeout("waiting for Companion M6".into()))??;
        let (resp_m6, _) = opack::unpack(&raw_m6)?;
        let m6_tlv = extract_pairing_tlv(&resp_m6)?;
        Ok(self.state.process_m6(&m6_tlv)?)
    }
}
