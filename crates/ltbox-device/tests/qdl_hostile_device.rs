//! Vendored qdl against a device that misbehaves on purpose.

use std::io::{self, BufRead, Read, Write};

use qdl::types::{FirehoseConfiguration, QdlBackend, QdlChan};

/// Replays `reply` forever and records every byte the host sends.
struct LoopingChannel {
    reply: Vec<u8>,
    cursor: usize,
    timeout_at: Option<usize>,
    split_at: usize,
    writes: Vec<u8>,
    config: FirehoseConfiguration,
}

impl LoopingChannel {
    fn new(reply: &[u8]) -> Self {
        Self {
            reply: reply.to_vec(),
            cursor: 0,
            timeout_at: None,
            split_at: reply.len(),
            writes: Vec::new(),
            config: FirehoseConfiguration {
                backend: QdlBackend::Serial,
                ..FirehoseConfiguration::default()
            },
        }
    }
}

impl Read for LoopingChannel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let count = available.len().min(buf.len());
        buf[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl BufRead for LoopingChannel {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.cursor >= self.reply.len() {
            self.cursor = 0;
        }
        if self.timeout_at == Some(self.cursor) {
            self.timeout_at = None;
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.cursor < self.split_at {
            return Ok(&self.reply[self.cursor..self.split_at]);
        }
        Ok(&self.reply[self.cursor..])
    }

    fn consume(&mut self, amount: usize) {
        self.cursor = (self.cursor + amount).min(self.reply.len());
    }
}

impl Write for LoopingChannel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl QdlChan for LoopingChannel {
    fn fh_config(&self) -> &FirehoseConfiguration {
        &self.config
    }

    fn mut_fh_config(&mut self) -> &mut FirehoseConfiguration {
        &mut self.config
    }
}

fn power_requests(writes: &[u8]) -> usize {
    String::from_utf8_lossy(writes).matches("<power").count()
}

/// A NAKed reset must not retry recursively: unbounded retries overflow the
/// stack and abort the process.
#[test]
fn reset_that_is_always_nakked_fails_after_one_nested_attempt() {
    let mut channel = LoopingChannel::new(b"<data><response value=\"NAK\"/></data>");
    let result = qdl::firehose_reset(&mut channel, &qdl::types::FirehoseResetMode::Reset, 0);
    assert!(result.is_err());
    assert_eq!(power_requests(&channel.writes), 1);
}

#[test]
fn reset_answered_with_attempt_restart_does_not_recurse() {
    let mut channel =
        LoopingChannel::new(b"<data><response value=\"NAK\" AttemptRestart=\"1\"/></data>");
    let result = qdl::firehose_reset(&mut channel, &qdl::types::FirehoseResetMode::Reset, 0);
    assert!(result.is_err());
    assert_eq!(power_requests(&channel.writes), 1);
}

/// A memory-debug request while LTBox is uploading a programmer must not
/// start a ramdump: the dump table names host files.
#[test]
fn unsolicited_memory_debug_request_is_refused_before_any_reply() {
    let mut packet = Vec::new();
    packet.extend_from_slice(&0x10u32.to_le_bytes()); // SaharaMemDebug64
    packet.extend_from_slice(&0x18u32.to_le_bytes());
    packet.extend_from_slice(&0x1000u64.to_le_bytes());
    packet.extend_from_slice(&0x18u64.to_le_bytes());
    let mut channel = LoopingChannel::new(&packet);
    let error = qdl::sahara::sahara_run(
        &mut channel,
        qdl::sahara::SaharaMode::WaitingForImage,
        None,
        &mut [],
        Vec::new(),
        false,
    )
    .unwrap_err();
    assert!(error.to_string().contains("unsolicited"), "{error:#}");
    assert!(channel.writes.is_empty());
}

/// An execute response nobody asked for must not size a host buffer
/// (here 4 GiB) or be answered.
#[test]
fn unsolicited_execute_response_is_refused_before_any_reply() {
    let mut packet = Vec::new();
    packet.extend_from_slice(&0x0eu32.to_le_bytes()); // SaharaExecuteResp
    packet.extend_from_slice(&0x10u32.to_le_bytes());
    packet.extend_from_slice(&0x02u32.to_le_bytes()); // ReadHwId
    packet.extend_from_slice(&u32::MAX.to_le_bytes());
    let mut channel = LoopingChannel::new(&packet);
    let error = qdl::sahara::sahara_run(
        &mut channel,
        qdl::sahara::SaharaMode::WaitingForImage,
        None,
        &mut [],
        Vec::new(),
        false,
    )
    .unwrap_err();
    assert!(error.to_string().contains("Unsolicited"), "{error:#}");
    assert!(channel.writes.is_empty());
}

/// In command mode, a response that arrives before COMMAND_READY (so before
/// EXECUTE was sent) must not be answered with EXECUTE_DATA.
#[test]
fn execute_response_before_execute_is_refused() {
    let mut packet = Vec::new();
    packet.extend_from_slice(&0x0eu32.to_le_bytes()); // SaharaExecuteResp
    packet.extend_from_slice(&0x10u32.to_le_bytes());
    packet.extend_from_slice(&0x02u32.to_le_bytes()); // ReadHwId
    packet.extend_from_slice(&0x40u32.to_le_bytes());
    let mut channel = LoopingChannel::new(&packet);
    let error = qdl::sahara::sahara_run(
        &mut channel,
        qdl::sahara::SaharaMode::Command,
        Some(qdl::sahara::SaharaCmdModeCmd::ReadHwId),
        &mut [],
        Vec::new(),
        false,
    )
    .unwrap_err();
    assert!(error.to_string().contains("Unsolicited"), "{error:#}");
    assert!(channel.writes.is_empty());
}

/// An oversized memory-debug table is refused before it is requested.
#[test]
fn oversized_memory_debug_table_is_refused_before_any_request() {
    let mut packet = Vec::new();
    packet.extend_from_slice(&0x10u32.to_le_bytes()); // SaharaMemDebug64
    packet.extend_from_slice(&0x18u32.to_le_bytes());
    packet.extend_from_slice(&0x1000u64.to_le_bytes());
    packet.extend_from_slice(&(64u64 * 1024 + 64).to_le_bytes());
    let mut channel = LoopingChannel::new(&packet);
    let error = qdl::sahara::sahara_run(
        &mut channel,
        qdl::sahara::SaharaMode::MemoryDebug,
        None,
        &mut [],
        Vec::new(),
        false,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("memory-debug table"),
        "{error:#}"
    );
    assert!(channel.writes.is_empty());
}

#[test]
fn failed_end_of_image_keeps_image_id_and_status() {
    // Packet reported in #130. Do not infer a HELLO version from its length.
    let mut channel = LoopingChannel::new(&[4, 0, 0, 0, 16, 0, 0, 0, 13, 0, 0, 0, 1, 0, 0, 0]);
    let error = qdl::sahara::sahara_run(
        &mut channel,
        qdl::sahara::SaharaMode::WaitingForImage,
        None,
        &mut [],
        Vec::new(),
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("image=13") && error.contains("status=1"),
        "{error}"
    );
    assert!(channel.writes.is_empty());
}

const ACK: &[u8] = br#"<data><response value="ACK"/></data>"#;

#[test]
fn erase_retries_transport_timeout() {
    let mut ch = LoopingChannel::new(ACK);
    ch.timeout_at = Some(0);
    qdl::firehose_write_getack(
        &mut ch,
        &mut b"<data><erase /></data>".to_owned(),
        "erase".into(),
    )
    .unwrap();
}

#[test]
fn program_waits_for_late_final_ack() {
    let mut ch = LoopingChannel::new(&ACK.repeat(2));
    ch.timeout_at = Some(ACK.len());
    qdl::firehose_program_storage(&mut ch, &mut &[0u8; 512][..], "test", 1, 0, 0, "0").unwrap();
    assert!(!ch.config.raw_mode_broken);
}

#[test]
fn raw_read_retries_transport_timeout() {
    let mut ch = LoopingChannel::new(&[ACK, &[7; 512], ACK].concat());
    ch.timeout_at = Some(ACK.len());
    let mut out = Vec::new();
    qdl::firehose_read_storage(&mut ch, &mut out, 1, 0, 0, 0).unwrap();
    assert_eq!(out, [7; 512]);
}

#[test]
fn usb_discards_only_same_transfer_xml_padding() {
    let header = [ACK, b"\r\n \t"].concat();
    let mut ch = LoopingChannel::new(&[&header[..], &[10; 512], ACK].concat());
    ch.config.backend = QdlBackend::Usb;
    ch.split_at = header.len();
    let mut out = Vec::new();
    qdl::firehose_read_storage(&mut ch, &mut out, 1, 0, 0, 0).unwrap();
    assert_eq!(out, [10; 512]);
}

#[test]
fn serial_skips_leading_xml_space_but_preserves_raw_newline() {
    let mut ch = LoopingChannel::new(
        &[
            b"\n <?xml version=\"1.0\"?>".as_slice(),
            ACK,
            &[10; 512],
            ACK,
        ]
        .concat(),
    );
    let mut out = Vec::new();
    qdl::firehose_read_storage(&mut ch, &mut out, 1, 0, 0, 0).unwrap();
    assert_eq!(out, [10; 512]);
}

fn configure_reply(status: &str, size: usize, supported: Option<usize>) -> String {
    let extra = supported
        .map(|n| format!(r#" MaxPayloadSizeToTargetInBytesSupported="{n}""#))
        .unwrap_or_default();
    format!(
        r#"<data><response value="{status}" Version="1" MinVersionSupported="1" MaxPayloadSizeToTargetInBytes="{size}"{extra} MaxXMLSizeInBytes="4096"/></data>"#
    )
}

#[test]
fn sahara_rejects_running_firehose_without_reply() {
    let mut ch = LoopingChannel::new(br#"<?xml version="1.0"?><data/>"#);
    ch.split_at = 3;
    let err = qdl::sahara::sahara_run(
        &mut ch,
        qdl::sahara::SaharaMode::WaitingForImage,
        None,
        &mut [],
        vec![],
        false,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("already in Firehose mode"),
        "{err}"
    );
    assert!(ch.writes.is_empty());
}

#[test]
fn storage_info_rejects_nak() {
    let mut ch = LoopingChannel::new(br#"<data><response value="NAK"/></data>"#);
    assert!(qdl::firehose_get_storage_info(&mut ch, 0).is_err());
}

#[test]
fn invalid_configure_payload_resets_to_edl() {
    let invalid_ack = configure_reply("ACK", 1, Some(4096));
    for reply in [
        configure_reply("NAK", 0, None),
        invalid_ack.clone(),
        configure_reply("NAK", 4096, None) + &invalid_ack,
        configure_reply("NAK", 1, None).replace(r#"Bytes="1""#, r#"Bytes="bad""#),
        configure_reply("ACK", 4096, Some(1)).replace(r#"Supported="1""#, r#"Supported="bad""#),
    ] {
        let mut ch =
            LoopingChannel::new((reply + r#"<data><response value="ACK"/></data>"#).as_bytes());
        qdl::firehose_configure(&mut ch, false).unwrap();
        let result = qdl::firehose_read(&mut ch, qdl::parsers::firehose_parser_configure_response);
        assert!(result.is_err());
        assert_eq!(power_requests(&ch.writes), 1);
        assert!(String::from_utf8_lossy(&ch.writes).contains("reset_to_edl"));
    }
}

#[test]
fn configure_confirms_nak_proposal_without_supported() {
    for skip in [false, true] {
        let mut ch = LoopingChannel::new(
            format!(
                r#"<data><response value="NAK" MaxPayloadSizeToTargetInBytes="4096"/></data>{}"#,
                configure_reply("ACK", 4096, Some(4096))
            )
            .as_bytes(),
        );
        qdl::firehose_configure(&mut ch, skip).unwrap();
        assert_eq!(
            qdl::firehose_read(&mut ch, qdl::parsers::firehose_parser_configure_response).unwrap(),
            qdl::types::FirehoseStatus::Ack
        );
        let writes = String::from_utf8(ch.writes).unwrap();
        assert_eq!(
            writes
                .matches(&format!("SkipStorageInit=\"{}\"", u8::from(skip)))
                .count(),
            2
        );
        assert!(writes.contains("MaxPayloadSizeToTargetInBytes=\"4096\""));
        assert_eq!(ch.config.send_buffer_size, 4096);
    }
}

#[test]
fn configure_uses_second_accepted_size() {
    let replies = configure_reply("ACK", 65536, Some(1048576))
        + &configure_reply("ACK", 131072, Some(131072));
    let mut ch = LoopingChannel::new(replies.as_bytes());
    qdl::firehose_configure(&mut ch, false).unwrap();
    qdl::firehose_read(&mut ch, qdl::parsers::firehose_parser_configure_response).unwrap();
    assert_eq!(ch.config.send_buffer_size, 131072);
}

#[test]
fn reset_stops_before_exhausting_non_nul_stream() {
    let mut ch = LoopingChannel::new(&[ACK, &vec![b'x'; 2 * 1024 * 1024], &[0]].concat());
    qdl::firehose_reset(&mut ch, &qdl::types::FirehoseResetMode::Reset, 0).unwrap();
    assert!(ch.cursor < ch.reply.len() - 1);
}

#[test]
fn configure_raises_supported_up_to_payload_cap() {
    for mib in [4, 32] {
        let target = mib.min(16) * 1024 * 1024;
        let replies = configure_reply("ACK", 1048576, Some(mib * 1024 * 1024))
            + &configure_reply("ACK", target, Some(target));
        let mut ch = LoopingChannel::new(replies.as_bytes());
        qdl::firehose_configure(&mut ch, false).unwrap();
        qdl::firehose_read(&mut ch, qdl::parsers::firehose_parser_configure_response).unwrap();
        assert_eq!(ch.config.send_buffer_size, target);
        assert!(
            String::from_utf8(ch.writes)
                .unwrap()
                .contains(&format!("MaxPayloadSizeToTargetInBytes=\"{target}\""))
        );
    }
}

#[test]
fn configure_ignores_unusable_supported() {
    for supported in [0, 511] {
        let mut ch = LoopingChannel::new(configure_reply("ACK", 65536, Some(supported)).as_bytes());
        qdl::firehose_configure(&mut ch, false).unwrap();
        qdl::firehose_read(&mut ch, qdl::parsers::firehose_parser_configure_response).unwrap();
        assert_eq!(ch.config.send_buffer_size, 65536);
        assert_eq!(
            String::from_utf8(ch.writes)
                .unwrap()
                .matches("<configure")
                .count(),
            1
        );
    }
}

#[test]
fn retry_nak_resets_to_edl() {
    let replies = configure_reply("NAK", 4096, None) + &configure_reply("NAK", 4096, None);
    let mut ch = LoopingChannel::new(&[replies.as_bytes(), ACK, &[0]].concat());
    qdl::firehose_configure(&mut ch, false).unwrap();
    assert!(qdl::firehose_read(&mut ch, qdl::parsers::firehose_parser_configure_response).is_err());
    assert_eq!(power_requests(&ch.writes), 1);
    assert!(
        String::from_utf8(ch.writes)
            .unwrap()
            .contains("reset_to_edl")
    );
}

#[test]
fn usb_rawmode_preserves_same_transfer_whitespace() {
    let header = br#"<data><response value="ACK" rawmode="true"/></data>"#;
    let raw = b"\t\n\r ".repeat(128);
    let mut ch = LoopingChannel::new(&[header.as_slice(), &raw, ACK].concat());
    ch.config.backend = QdlBackend::Usb;
    let mut out = Vec::new();
    qdl::firehose_read_storage(&mut ch, &mut out, 1, 0, 0, 0).unwrap();
    assert_eq!(out, raw);
}
