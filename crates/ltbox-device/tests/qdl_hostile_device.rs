//! Vendored qdl against a device that misbehaves on purpose.

use std::io::{self, BufRead, Read, Write};

use qdl::types::{FirehoseConfiguration, QdlBackend, QdlChan};

/// Replays `reply` forever and records every byte the host sends.
struct LoopingChannel {
    reply: Vec<u8>,
    cursor: usize,
    writes: Vec<u8>,
    config: FirehoseConfiguration,
}

impl LoopingChannel {
    fn new(reply: &[u8]) -> Self {
        Self {
            reply: reply.to_vec(),
            cursor: 0,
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
