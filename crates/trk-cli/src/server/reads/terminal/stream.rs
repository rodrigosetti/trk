//! rex.data.terminal.v1: little-endian Ghostty records up to FINISH,
//! followed by VT interleaved with nonce-specific APCs. Never parse VT as UTF-8.
use axum::body::Bytes;
use axum::extract::ws::Message;
use serde::Deserialize;
use serde_json::json;

use super::{End, Result};

pub(super) const MAX_SNAPSHOT: usize = 16 * 1024 * 1024;
const MAX_APC: usize = 16384;
const HEADER: &[u8] = b"GHOSTSNP\x01\x00";

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Notice {
    Resize {
        cols: u16,
        rows: u16,
        #[serde(default)]
        cell_width_px: u32,
        #[serde(default)]
        cell_height_px: u32,
        owner: Option<String>,
    },
    Theme {
        foreground: Option<String>,
        background: Option<String>,
        cursor: Option<String>,
        palette: Option<Vec<String>>,
        scheme: Option<String>,
    },
    ChildExited {
        exit_code: i64,
    },
}

pub(super) struct TerminalDemux {
    marker: Vec<u8>,
    client: String,
    pending: Vec<u8>,
    record: Option<usize>,
    exited: bool,
}

impl TerminalDemux {
    pub(super) fn new(nonce: u64, client: String) -> Self {
        Self {
            marker: format!("\x1b_rex1;{nonce};").into_bytes(),
            client,
            pending: Vec::new(),
            record: Some(HEADER.len()),
            exited: false,
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.record.is_none()
    }
    pub(super) fn exited(&self) -> bool {
        self.exited
    }

    fn snapshot(&mut self, mut offset: usize, frames: &mut Vec<Message>) -> Result<Option<Bytes>> {
        let n = HEADER.len().min(self.pending.len());
        if self.pending[..n] != HEADER[..n] {
            return Err(End::Incompatible);
        }
        // Keep a cursor: rescanning history on each chunk is quadratic.
        while let Some(header) = self.pending.get(offset..offset + 10) {
            let tag = u16::from_le_bytes([header[0], header[1]]);
            let len = u32::from_le_bytes([header[2], header[3], header[4], header[5]]);
            let len = usize::try_from(len).map_err(|_| End::Incompatible)?;
            let end = (offset + 10).checked_add(len).ok_or(End::Incompatible)?;
            if end > MAX_SNAPSHOT {
                return Err(End::Incompatible);
            }
            if end > self.pending.len() {
                break;
            }
            if tag == 6 {
                let rest = self.pending.split_off(end);
                frames.push(Message::Binary(std::mem::take(&mut self.pending).into()));
                self.record = None;
                return Ok(Some(rest.into()));
            }
            offset = end;
        }
        self.record = Some(offset);
        Ok(None)
    }

    fn notice(&mut self, bytes: &[u8]) -> Result<Message> {
        let notice = serde_json::from_slice(bytes).map_err(|_| End::Incompatible)?;
        let value = match notice {
            Notice::Resize {
                cols,
                rows,
                cell_width_px,
                cell_height_px,
                owner,
            } => {
                if cols == 0 || rows == 0 {
                    return Err(End::Incompatible);
                }
                json!({"size":[cols,rows,cell_width_px,cell_height_px],"mine":owner.as_ref()==Some(&self.client)})
            }
            Notice::Theme {
                foreground,
                background,
                cursor,
                palette,
                scheme,
            } => json!({"theme":{
                "foreground":foreground,"background":background,"cursor":cursor,"palette":palette,"scheme":scheme
            }}),
            Notice::ChildExited { exit_code } => {
                self.exited = true;
                json!({"exit":exit_code})
            }
        };
        Ok(Message::Text(value.to_string().into()))
    }

    pub(super) fn push(&mut self, mut bytes: Bytes) -> Result<Vec<Message>> {
        let mut frames = Vec::new();
        if !self.ready() || !self.pending.is_empty() {
            self.pending.extend_from_slice(&bytes);
            if let Some(offset) = self.record {
                let Some(rest) = self.snapshot(offset, &mut frames)? else {
                    return Ok(frames);
                };
                bytes = rest;
            } else {
                bytes = std::mem::take(&mut self.pending).into();
            }
        }
        let mut start = 0;
        let mut scan = 0;
        while let Some(i) = bytes[scan..].iter().position(|b| *b == 0x1b) {
            let at = scan + i;
            let tail = &bytes[at..];
            if tail.len() < self.marker.len() && self.marker.starts_with(tail) {
                self.pending.extend_from_slice(tail);
                break;
            }
            if !tail.starts_with(&self.marker) {
                scan = at + 1;
                continue;
            }
            let body = &tail[self.marker.len()..];
            let Some(len) = body.windows(2).position(|w| w == b"\x1b\\") else {
                if body.len() > MAX_APC {
                    return Err(End::Incompatible);
                }
                self.pending.extend_from_slice(tail);
                break;
            };
            if len > MAX_APC || frames.len() >= 128 {
                return Err(End::Incompatible);
            }
            if at > start {
                frames.push(Message::Binary(bytes.slice(start..at)));
            }
            frames.push(self.notice(&body[..len])?);
            if self.exited {
                return Ok(frames);
            }
            start = at + self.marker.len() + len + 2;
            scan = start;
        }
        let end = bytes.len() - self.pending.len();
        if start < end {
            frames.push(Message::Binary(bytes.slice(start..end)));
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SNAP: &[u8] = b"GHOSTSNP\x01\0\x06\0\0\0\0\0\0\0\0\0";

    #[test]
    fn split_records_and_notices_keep_order_and_foreign_apcs_are_vt() {
        let vt = b"\xff\x1b_rex1;77;{}\x1b\\";
        let data = [SNAP, vt, b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":95,\"rows\":30,\"owner\":\"mine\"}\x1b\\\x1b_rex1;7;{\"type\":\"theme\",\"foreground\":\"#ffaa00\"}\x1b\\Z\x1b_rex1;7;{\"type\":\"child_exited\",\"exit_code\":5}\x1b\\"].concat();
        for n in [1, 7, 31, data.len()] {
            let mut decoder = TerminalDemux::new(7, "mine".into());
            let mut output = Vec::new();
            let mut notices = Vec::new();
            let mut first = true;
            for chunk in data.chunks(n) {
                for frame in decoder.push(Bytes::copy_from_slice(chunk)).unwrap() {
                    match frame {
                        Message::Binary(data) if first => {
                            assert_eq!(data.as_ref(), SNAP);
                            first = false;
                        }
                        Message::Binary(data) => output.extend_from_slice(&data),
                        Message::Text(t) => notices.push((
                            output.len(),
                            serde_json::from_str::<serde_json::Value>(&t).unwrap(),
                        )),
                        _ => panic!(),
                    }
                }
            }
            assert_eq!(output, [vt.as_slice(), b"Z"].concat());
            assert_eq!(
                notices[0],
                (vt.len(), json!({"size":[95,30,0,0],"mine":true}))
            );
            assert_eq!(notices[1].1["theme"]["foreground"], "#ffaa00");
            assert_eq!(notices[2], (vt.len() + 1, json!({"exit":5})));
            assert!(decoder.exited());
        }
    }

    #[test]
    fn incompatible_or_oversize_stream_never_becomes_output() {
        for bytes in [
            b"VT".as_slice(),
            b"GHOSTSNP\x02\0",
            b"GHOSTSNP\x01\0\x01\0\xff\xff\xff\xff\0\0\0\0",
        ] {
            assert_eq!(
                TerminalDemux::new(1, String::new())
                    .push(Bytes::from_static(bytes))
                    .unwrap_err(),
                End::Incompatible
            );
        }
        let mut decoder = TerminalDemux::new(1, String::new());
        decoder.push(Bytes::from_static(SNAP)).unwrap();
        assert_eq!(
            decoder
                .push(Bytes::from_static(b"\x1b_rex1;1;{}\x1b\\"))
                .unwrap_err(),
            End::Incompatible
        );
    }
}
