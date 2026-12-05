//! Mirror video (TCP), real-time audio (RTP/UDP) and NTP timing requests.

use super::Media;
use super::pairing::{aes_ctr, sha512_16};
use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit, StreamCipher};
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, UdpSocket};

const START: [u8; 4] = [0, 0, 0, 1];

/// 4-byte big-endian length-prefixed NAL units -> Annex-B. None if malformed
/// (which is also how a wrong key shows up).
pub fn avcc_to_annexb(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let mut pos = 0;
    while pos < data.len() {
        let size = u32::from_be_bytes(data.get(pos..pos + 4)?.try_into().ok()?) as usize;
        let nal = data.get(pos + 4..pos + 4 + size)?;
        if size == 0 || nal[0] & 0x80 != 0 {
            return None;
        }
        out.extend_from_slice(&START);
        out.extend_from_slice(nal);
        pos += 4 + size;
    }
    Some(out)
}

/// Parameter sets from a type-1 packet as Annex-B, and whether the stream is H.265.
pub fn codec_config(payload: &[u8]) -> Option<(bool, Vec<u8>)> {
    let be16 =
        |at: usize| Some(u16::from_be_bytes(payload.get(at..at + 2)?.try_into().ok()?) as usize);
    let mut out = Vec::new();
    if payload.get(4..8) == Some(b"hvc1") {
        // hvcC arrays (VPS, SPS, PPS) start at 0x75: [type|0x80][count=1][len][nal]
        let mut pos = 0x75;
        for marker in [0xA0, 0xA1, 0xA2] {
            if payload.get(pos..pos + 3)? != [marker, 0x00, 0x01] {
                return None;
            }
            let len = be16(pos + 3)?;
            out.extend_from_slice(&START);
            out.extend_from_slice(payload.get(pos + 5..pos + 5 + len)?);
            pos += 5 + len;
        }
        return Some((true, out));
    }
    // avcC: SPS length at 6, then numPPS byte, PPS length, PPS
    let sps_len = be16(6)?;
    let pps_len = be16(9 + sps_len)?;
    out.extend_from_slice(&START);
    out.extend_from_slice(payload.get(8..8 + sps_len)?);
    out.extend_from_slice(&START);
    out.extend_from_slice(payload.get(11 + sps_len..11 + sps_len + pps_len)?);
    Some((false, out))
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Accept one mirror connection on `listener` and forward decrypted access units.
pub async fn mirror(listener: TcpListener, aeskey: [u8; 16], stream_id: u64, tx: Sender<Media>) {
    let Ok((mut sock, peer)) = listener.accept().await else {
        return;
    };
    drop(listener);
    tracing::info!("mirror stream from {peer}");
    let key = sha512_16(&[format!("AirPlayStreamKey{stream_id}").as_bytes(), &aeskey]);
    let iv = sha512_16(&[format!("AirPlayStreamIV{stream_id}").as_bytes(), &aeskey]);
    let mut cipher = aes_ctr(&key, &iv);
    let mut hdr = [0u8; 128];
    let mut checked = false;
    loop {
        if sock.read_exact(&mut hdr).await.is_err() {
            break;
        }
        let size = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
        if size > 32 * 1024 * 1024 {
            tracing::error!("mirror packet of {size} bytes, dropping stream");
            break;
        }
        let mut payload = vec![0u8; size];
        if sock.read_exact(&mut payload).await.is_err() {
            break;
        }
        match hdr[4] {
            0 => {
                cipher.apply_keystream(&mut payload);
                match avcc_to_annexb(&payload) {
                    Some(au) => {
                        if !checked {
                            checked = true;
                            tracing::info!("video decryption OK");
                        }
                        let _ = tx.send(Media::Video(au));
                    }
                    None if !checked => {
                        checked = true;
                        tracing::error!(
                            "first video packet is not valid H.264/H.265 after decryption (key mismatch?)"
                        );
                    }
                    None => {}
                }
            }
            1 => {
                let (w, h) = (f32_at(&hdr, 56) as u32, f32_at(&hdr, 60) as u32);
                if matches!(hdr[6], 0x56 | 0x5E) {
                    let _ = tx.send(Media::Paused);
                    continue;
                }
                match codec_config(&payload) {
                    Some((hevc, params)) => {
                        tracing::info!(
                            "video {}x{} {}",
                            w,
                            h,
                            if hevc { "H.265" } else { "H.264" }
                        );
                        let _ = tx.send(Media::VideoFormat {
                            hevc,
                            params,
                            width: w,
                            height: h,
                        });
                    }
                    None if payload.is_empty() => {
                        tracing::error!(
                            "empty codec config: the device wants H.265; set hevc = true"
                        )
                    }
                    None => tracing::error!("unparsable codec config"),
                }
            }
            _ => {} // 2 = heartbeat, 5 = streaming report
        }
    }
    tracing::info!("mirror stream closed");
    let _ = tx.send(Media::Stopped);
}

/// AES-128-CBC over whole blocks; a trailing partial block stays clear.
pub fn cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &mut [u8]) {
    let cipher = Aes128::new_from_slice(key).unwrap();
    let mut prev = *iv;
    for chunk in data.chunks_exact_mut(16) {
        let ct: [u8; 16] = chunk.try_into().unwrap();
        let mut block = aes::Block::from(ct);
        cipher.decrypt_block(&mut block);
        for (i, b) in chunk.iter_mut().enumerate() {
            *b = block[i] ^ prev[i];
        }
        prev = ct;
    }
}

/// RTP audio on `data`; retransmissions arrive wrapped on `control`.
pub async fn audio(
    data: UdpSocket,
    control: UdpSocket,
    key: [u8; 16],
    iv: [u8; 16],
    tx: Sender<Media>,
) {
    let mut last_seq: Option<u16> = None;
    let mut buf = [0u8; 4096];
    let mut cbuf = [0u8; 4096];
    loop {
        let pkt = tokio::select! {
            r = data.recv(&mut buf) => match r { Ok(n) => &mut buf[..n], Err(_) => break },
            r = control.recv(&mut cbuf) => match r {
                Ok(n) if n > 4 && cbuf[1] & 0x7F == 0x56 => &mut cbuf[4..n],
                Ok(_) => continue,
                Err(_) => break,
            },
        };
        if pkt.len() < 12 {
            continue;
        }
        let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
        if let Some(last) = last_seq {
            let diff = seq.wrapping_sub(last);
            if diff == 0 || diff > 0x8000 {
                continue; // duplicate or late
            }
        }
        last_seq = Some(seq);
        let payload = &mut pkt[12..];
        cbc_decrypt(&key, &iv, payload);
        let _ = tx.send(Media::Audio(payload.to_vec()));
    }
}

/// Send NTP timing requests to the client like an Apple TV; replies are not needed.
pub async fn timing(sock: UdpSocket, peer: std::net::SocketAddr) {
    const NTP_EPOCH: u64 = 2_208_988_800;
    loop {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let sec = (now.as_secs() + NTP_EPOCH) as u32;
        let frac = ((u64::from(now.subsec_nanos()) << 32) / 1_000_000_000) as u32;
        let mut pkt = [0u8; 32];
        pkt[..4].copy_from_slice(&[0x80, 0xD2, 0x00, 0x07]);
        pkt[24..28].copy_from_slice(&sec.to_be_bytes());
        pkt[28..].copy_from_slice(&frac.to_be_bytes());
        let _ = sock.send_to(&pkt, peer).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockCipherEncrypt;

    #[test]
    fn annexb_conversion() {
        assert_eq!(
            avcc_to_annexb(&[0, 0, 0, 2, 0x65, 1, 0, 0, 0, 1, 0x41]).unwrap(),
            [0, 0, 0, 1, 0x65, 1, 0, 0, 0, 1, 0x41]
        );
        assert!(avcc_to_annexb(&[0, 0, 0, 5, 0x65]).is_none()); // truncated
        assert!(avcc_to_annexb(&[0, 0, 0, 1, 0x80]).is_none()); // forbidden bit
    }

    #[test]
    fn h264_config() {
        let mut p = vec![
            1, 0x64, 0, 0x28, 0xFF, 0xE1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 9,
        ];
        let (hevc, ps) = codec_config(&p).unwrap();
        assert!(!hevc);
        assert_eq!(ps, [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 9]);
        p.truncate(14);
        assert!(codec_config(&p).is_none());
    }

    #[test]
    fn h265_config() {
        let mut p = vec![0u8; 0x75];
        p[4..8].copy_from_slice(b"hvc1");
        for (m, nal) in [
            (0xA0u8, &[0x40u8, 1][..]),
            (0xA1, &[0x42, 1, 2]),
            (0xA2, &[0x44]),
        ] {
            p.extend_from_slice(&[m, 0, 1, 0, nal.len() as u8]);
            p.extend_from_slice(nal);
        }
        let (hevc, ps) = codec_config(&p).unwrap();
        assert!(hevc);
        assert_eq!(
            ps,
            [
                0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x42, 1, 2, 0, 0, 0, 1, 0x44
            ]
        );
    }

    #[test]
    fn cbc_roundtrip_keeps_tail() {
        let (key, iv) = ([1u8; 16], [2u8; 16]);
        let plain: Vec<u8> = (0..37).collect();
        // encrypt two blocks by hand
        let c = Aes128::new_from_slice(&key).unwrap();
        let mut data = plain.clone();
        let mut prev = iv;
        for chunk in data[..32].chunks_exact_mut(16) {
            let mut b = aes::Block::from(<[u8; 16]>::try_from(&*chunk).unwrap());
            for i in 0..16 {
                b[i] ^= prev[i];
            }
            c.encrypt_block(&mut b);
            chunk.copy_from_slice(&b);
            prev = b.into();
        }
        cbc_decrypt(&key, &iv, &mut data);
        assert_eq!(data, plain);
    }
}
