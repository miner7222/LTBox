// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.
use anstream::println;
use anyhow::Context;
use anyhow::Result;
use indexmap::{Equivalent, IndexMap};
use owo_colors::OwoColorize;
use parsers::firehose_parser_ack_nak;
use std::cmp::min;
use std::fs;
use std::time::Duration;

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::str::{self, FromStr};
use types::FirehoseResetMode;
use types::FirehoseStatus;
use types::FirehoseStorageType;
use types::QdlBackend;
use types::QdlChan;
use types::QdlReadWrite;

use anyhow::bail;
use xmltree::{self, Element, XMLNode};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const XML_TIMEOUT: Duration = Duration::from_secs(10);
// linux-msm/qdl eff21f2 firehose.c:689,1292,1401,1527,1795 (milliseconds).
const ERASE_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRAM_ACK_TIMEOUT: Duration = Duration::from_secs(120);
const RAW_READ_TIMEOUT: Duration = Duration::from_secs(30);
const CHECKSUM_TIMEOUT: Duration = Duration::from_secs(30);
const RESET_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

pub mod operation_log;
pub mod parsers;
pub mod sahara;
#[cfg(feature = "serial")]
pub mod serial;
pub mod types;
#[cfg(feature = "usb")]
pub mod usb;
mod wire;

pub const SAHARA_ID_EHOSTDL_IMG: usize = 13;

pub fn get_path_from_device(dir: &Path, name: &str) -> Result<PathBuf> {
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) => Ok(dir.join(part)),
        _ => bail!("Refusing unsafe output file name {name:?}"),
    }
}

const CPIO_MAGIC: &[u8; 6] = b"070701";

#[repr(C)]
#[derive(Debug)]
struct CpioNewcHeader {
    c_magic: [u8; 6],
    c_ino: [u8; 8],
    c_mode: [u8; 8],
    c_uid: [u8; 8],
    c_gid: [u8; 8],
    c_nlink: [u8; 8],
    c_mtime: [u8; 8],
    c_filesize: [u8; 8],
    c_devmajor: [u8; 8],
    c_devminor: [u8; 8],
    c_rdevmajor: [u8; 8],
    c_rdevminor: [u8; 8],
    c_namesize: [u8; 8],
    c_check: [u8; 8],
}

impl CpioNewcHeader {
    /// Decode the fixed 110-byte header; fails if `buf` is shorter.
    fn from_bytes(buf: &[u8]) -> Result<Self> {
        let mut r = wire::Reader::new(buf);
        Ok(Self {
            c_magic: r.array()?,
            c_ino: r.array()?,
            c_mode: r.array()?,
            c_uid: r.array()?,
            c_gid: r.array()?,
            c_nlink: r.array()?,
            c_mtime: r.array()?,
            c_filesize: r.array()?,
            c_devmajor: r.array()?,
            c_devminor: r.array()?,
            c_rdevmajor: r.array()?,
            c_rdevminor: r.array()?,
            c_namesize: r.array()?,
            c_check: r.array()?,
        })
    }
}

fn align_up_4(n: usize) -> usize {
    (n + 3) & !3
}

fn parse_ascii_hex_u32(field: &[u8]) -> Result<u32> {
    let s = std::str::from_utf8(field)?;
    if s.len() != 8 {
        bail!("invalid cpio header field size");
    }

    u32::from_str_radix(s, 16).map_err(|_| anyhow::anyhow!("invalid hex field \"{}\"", s))
}

fn decode_programmer_archive(blob: &[u8], images: &mut Vec<Option<Vec<u8>>>) -> Result<bool> {
    if blob.len() < size_of::<CpioNewcHeader>() || &blob[..6] != CPIO_MAGIC {
        return Ok(false);
    }

    let mut ptr = 0usize;

    loop {
        if ptr + size_of::<CpioNewcHeader>() > blob.len() {
            bail!("programmer archive is truncated");
        }

        let hdr = CpioNewcHeader::from_bytes(&blob[ptr..ptr + size_of::<CpioNewcHeader>()])?;
        if !hdr.c_magic.equivalent(CPIO_MAGIC) {
            bail!("expected cpio header in programmer archive");
        }

        let filesize = parse_ascii_hex_u32(&hdr.c_filesize)? as usize;
        let namesize = parse_ascii_hex_u32(&hdr.c_namesize)? as usize;

        ptr += size_of::<CpioNewcHeader>();
        if ptr + namesize > blob.len() {
            bail!("programmer archive is truncated");
        }

        if namesize == 0 {
            bail!("missing filename in programmer archive entry");
        }

        let name_raw = &blob[ptr..ptr + namesize];
        let name_end = name_raw
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(name_raw.len());
        let name = std::str::from_utf8(&name_raw[..name_end])
            .map_err(|_| anyhow::anyhow!("invalid utf8 in programmer archive filename"))?;

        if name == "TRAILER!!!" {
            break;
        }

        let id_str = name.split(':').next().unwrap_or("");
        if id_str.is_empty() {
            bail!("missing image id in programmer archive entry");
        }

        let id = id_str
            .parse::<u32>()
            .map_err(|_| anyhow::anyhow!("invalid decimal image id \"{}\"", id_str))?;
        if id == 0 {
            bail!("invalid image id \"{}\" in programmer archive", id_str);
        }

        ptr += namesize;
        ptr = align_up_4(ptr);
        if ptr + filesize > blob.len() {
            bail!("programmer archive is truncated");
        }

        let file_data = &blob[ptr..ptr + filesize];
        if id as usize >= images.len() {
            images.resize(id as usize + 1, None);
        }
        images[id as usize] = Some(file_data.to_vec());

        ptr += filesize;
        ptr = align_up_4(ptr);
    }

    Ok(true)
}

/// Load Sahara programmer image(s) from disk.
///
/// If `path` points to a CPIO `newc` archive, this decodes entries named like
/// `<id>:<name>` (or just `<id>`) and stores each file in its Sahara image slot.
/// Otherwise, the file is returned as a single-slot image list, preserving
/// legacy single-image Sahara behavior.
pub fn load_programmer_images(path: impl AsRef<Path>) -> Result<Vec<Option<Vec<u8>>>> {
    let blob = fs::read(path.as_ref())
        .with_context(|| format!("Couldn't read programmer image {}", path.as_ref().display()))?;
    let mut images: Vec<Option<Vec<u8>>> = Vec::new();

    if decode_programmer_archive(&blob, &mut images)? {
        return Ok(images);
    }

    Ok(vec![Some(blob)])
}

pub fn setup_target_device(
    backend: QdlBackend,
    _serial_no: Option<String>,
    _port: Option<String>,
) -> Result<Box<dyn QdlReadWrite>> {
    match backend {
        #[cfg(feature = "serial")]
        QdlBackend::Serial => match serial::setup_serial_device(_port) {
            Ok(d) => Ok(Box::new(d)),
            Err(e) => Err(e),
        },
        #[cfg(feature = "usb")]
        QdlBackend::Usb => match usb::setup_usb_device(_serial_no) {
            Ok(d) => Ok(Box::new(d)),
            Err(e) => Err(e),
        },
        // If all back-ends are compiled in, this throws a warning
        #[allow(unreachable_patterns)]
        _ => bail!("The {:?} backend is not supported in this build", backend),
    }
}

/// Wrapper for easily creating Firehose-y XML packets
fn firehose_xml_setup(op: &str, kvps: &[(&str, &str)]) -> anyhow::Result<Vec<u8>> {
    let mut xml = Element::new("data");
    let mut op_node = Element::new(op);
    for kvp in kvps.iter() {
        op_node
            .attributes
            .insert(kvp.0.to_owned(), kvp.1.to_owned());
    }

    xml.children.push(XMLNode::Element(op_node));

    // TODO: define a more verbose level
    // println!("SEND: {}", format!("{:?}", xml).bright_cyan());

    let mut buf = Vec::<u8>::new();
    xml.write(&mut buf)?;

    Ok(buf)
}

/// Read a complete Firehose response. Logs and partial XML are not an ACK.
pub fn firehose_read<T: QdlChan>(
    channel: &mut T,
    response_parser: fn(&mut T, &IndexMap<String, String>) -> Result<FirehoseStatus, anyhow::Error>,
) -> Result<FirehoseStatus, anyhow::Error> {
    firehose_read_response(channel, response_parser, false, XML_TIMEOUT)
}

/// Drain the loader's startup greeting before sending configure. Some loaders
/// end complete greeting logs with a timeout instead of an explicit ACK.
/// Never use this relaxed termination rule for a command response.
pub fn firehose_read_greeting<T: QdlChan>(channel: &mut T) -> anyhow::Result<FirehoseStatus> {
    firehose_read_response(channel, firehose_parser_ack_nak, true, XML_TIMEOUT)
}

fn firehose_read_response<T: QdlChan>(
    channel: &mut T,
    response_parser: fn(&mut T, &IndexMap<String, String>) -> Result<FirehoseStatus, anyhow::Error>,
    greeting: bool,
    timeout: Duration,
) -> Result<FirehoseStatus, anyhow::Error> {
    let started = channel.firehose_now();
    let mut received_log = false;
    let mut pending: Vec<u8> = Vec::new();
    let usb = channel.fh_config().backend == QdlBackend::Usb;
    let mut empty_packet = false;

    loop {
        if channel.firehose_now().duration_since(started) >= RESPONSE_TIMEOUT {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Firehose response deadline exceeded",
            )
            .into());
        }
        // Use BufRead to peek at available data
        let available = match channel.fill_buf() {
            Ok(buf) => buf,
            Err(e) => match e.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::TimedOut
                    if greeting
                        && received_log
                        && pending
                            .iter()
                            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')) =>
                {
                    return Ok(FirehoseStatus::Ack);
                }
                // Like firehose.c:326-331, check the operation deadline only
                // on silence. Continuous logs still hit the absolute cap above.
                std::io::ErrorKind::TimedOut
                    if channel.firehose_now().duration_since(started) < timeout =>
                {
                    continue;
                }
                _ => return Err(e.into()),
            },
        };

        if available.is_empty() {
            // USB can deliver a transfer-terminating ZLP between packets.
            // Consecutive empty packets cannot supply a response; do not spin.
            if usb && !empty_packet {
                empty_packet = true;
                continue;
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Firehose response ended before a complete reply",
            )
            .into());
        }
        empty_packet = false;

        // When channel is a non-packetized BufRead (e.g. serial) XML documents
        // are not separated from each other, or from rawmode data. Search for
        // </data> in the BufRead stream to find the end of the current
        // message.
        let data_end_marker = b"</data>";

        let pending_length = pending.len();
        let take = available.len().min(MAX_RESPONSE_BYTES - pending_length);
        pending.extend_from_slice(&available[..take]);
        let search_from = pending_length.saturating_sub(data_end_marker.len() - 1);

        if pending.starts_with(b"<data/>") {
            bail!("Empty Firehose data packet");
        }
        // Search for the end marker in the pending data
        let end_pos = pending[search_from..]
            .windows(data_end_marker.len())
            .position(|window| window == data_end_marker);

        if let Some(pos) = end_pos {
            let xml_end = search_from + pos + data_end_marker.len();

            let mut consumed = xml_end - pending_length;
            let xml_chunk = pending[..xml_end].trim_ascii_start();
            let xml = match xmltree::Element::parse(xml_chunk) {
                Ok(x) => x,
                Err(e) => {
                    channel.consume(consumed);
                    bail!("Failed to parse XML: {}", e);
                }
            };

            // A rawmode ACK can share a transfer with arbitrary binary data.
            // Only trim XML padding in this USB fill, never on serial.
            let rawmode = xml
                .get_child("response")
                .and_then(|node| node.attributes.get("rawmode"))
                .is_some_and(|value| value.eq_ignore_ascii_case("true"));
            if usb && !rawmode {
                consumed += available[consumed..]
                    .iter()
                    .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                    .count();
            }
            channel.consume(consumed);

            // The current message might have started in "pending", so clear it
            // now. No need to do this if we're bailing above, as it's a local
            // resource.
            pending.clear();

            if xml.name != "data" {
                // TODO: define a more verbose level
                if channel.fh_config().verbose_firehose {
                    println!("{:?}", xml);
                }
                bail!("Got a firehose packet without a data tag");
            }

            // The spec expects there's always a single node only
            if let Some(XMLNode::Element(e)) = xml.children.first() {
                // Check for a 'log' node and print out the message
                if e.name == "log" {
                    received_log = true;
                    // The last message within the initial logspam should be this
                    // Try to match on it to not pay the USB xfer timeout penalty each time
                    if greeting
                        && let Some(val) = e.attributes.get_key_value("value")
                        && val.1.starts_with("INFO: End of supported functions")
                    {
                        return Ok(FirehoseStatus::Ack);
                    }
                    if channel.fh_config().skip_firehose_log {
                        continue;
                    }

                    println!(
                        "LOG: {}",
                        e.attributes
                            .get("value")
                            .to_owned()
                            .unwrap_or(&String::from("<garbage log data>"))
                            .bright_black()
                    );

                    continue;
                }

                // DEBUG: "print out incoming packets"
                // TODO: define a more verbose level
                if channel.fh_config().verbose_firehose {
                    println!("RECV: {}", format!("{e:?}").magenta());
                }

                // TODO: Use std::intrinsics::unlikely after it exits nightly
                if e.attributes.get("AttemptRetry").is_some() {
                    // Restart the outer loop instead of recursing to avoid stack overflow
                    received_log = false;
                    continue;
                } else if e.attributes.get("AttemptRestart").is_some() {
                    // TODO: handle this automagically
                    firehose_reset(channel, &FirehoseResetMode::ResetToEdl, 0)?;
                    bail!("Firehose requested a restart. Run the program again.");
                }

                // Pass other nodes to specialized parsers
                return response_parser(channel, &e.attributes);
            }
            bail!("Empty Firehose data packet");
        } else {
            // Didn't find the tail of the XML document in "pending" +
            // "available", consume the data into "pending" to let fill_buf()
            // read more data from the underlying Read.
            if pending.len() == MAX_RESPONSE_BYTES {
                bail!("Firehose response exceeds 1 MiB");
            }
            channel.consume(take);
        }
    }
}

/// Largest payload chunk the transfer loops accept.
pub(crate) const MAX_PAYLOAD: usize = 16 * 1024 * 1024;

pub(crate) fn validate_payload(size: usize, sector: usize) -> Result<()> {
    if sector == 0 || size < sector || size > MAX_PAYLOAD || !size.is_multiple_of(sector) {
        bail!("Invalid Firehose payload size {size} for sector size {sector}");
    }
    Ok(())
}

/// Send a Firehose packet
pub fn firehose_write<T: QdlChan>(channel: &mut T, buf: &mut [u8]) -> anyhow::Result<()> {
    if channel.fh_config().raw_mode_pending || channel.fh_config().raw_mode_broken {
        bail!(
            "Firehose raw transfer out of sync. Manually power cycle the device before retrying."
        );
    }
    let mut b = buf.to_vec();

    // XML can't be n * 512 bytes long by fh spec
    if !buf.is_empty() && buf.len().is_multiple_of(512) {
        println!("{}", "INFO: Appending '\n' to outgoing XML".bright_black());
        b.push(b'\n');
    }

    channel
        .write_all(&b)
        .context("Error sending Firehose packet")
}

/// Send a Firehose packet and check for ack/nak
pub fn firehose_write_getack<T: QdlChan>(
    channel: &mut T,
    buf: &mut [u8],
    couldnt_what: String,
) -> anyhow::Result<()> {
    // LTBox sends caller-built erase XML through this generic entry point.
    let timeout = if buf.windows(7).any(|tag| {
        tag.starts_with(b"<erase") && matches!(tag[6], b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>')
    }) {
        ERASE_TIMEOUT
    } else {
        XML_TIMEOUT
    };
    firehose_write(channel, buf)?;

    match firehose_read_response(channel, firehose_parser_ack_nak, false, timeout) {
        Ok(FirehoseStatus::Ack) => Ok(()),
        Ok(FirehoseStatus::Nak) => {
            // Assume FH will hang after NAK..
            firehose_reset(channel, &FirehoseResetMode::ResetToEdl, 0)?;
            Err(anyhow::Error::msg(format!("Couldn't {couldnt_what}")))
        }
        Err(e) => Err(e),
    }
}

/// Test performance without sample data
pub fn firehose_benchmark<T: QdlChan>(
    channel: &mut T,
    trials: u32,
    test_write_perf: bool,
) -> anyhow::Result<()> {
    let mut xml = firehose_xml_setup(
        "benchmark",
        &[
            ("trials", &trials.to_string()),
            (
                "TestWritePerformance",
                &(test_write_perf as u32).to_string(),
            ),
            (
                "TestReadPerformance",
                &(!test_write_perf as u32).to_string(),
            ),
        ],
    )?;

    firehose_write_getack(channel, &mut xml, "issue a NOP".to_owned())
}

/// Send a "Hello"-type packet to the Device
pub fn firehose_configure<T: QdlChan>(
    channel: &mut T,
    skip_storage_init: bool,
) -> anyhow::Result<()> {
    let config = channel.fh_config();
    validate_payload(config.send_buffer_size, config.storage_sector_size)?;
    validate_payload(config.recv_buffer_size, config.storage_sector_size)?;
    let mut xml = firehose_xml_setup(
        "configure",
        &[
            ("AckRawDataEveryNumPackets", "0"), // TODO: (low prio)
            (
                "SkipWrite",
                &(channel.fh_config().bypass_storage as u32).to_string(),
            ),
            ("SkipStorageInit", &(skip_storage_init as u32).to_string()),
            ("MemoryName", &config.storage_type.to_string()),
            ("AlwaysValidate", &(config.hash_packets as u32).to_string()),
            ("Verbose", &(config.verbose_firehose as u32).to_string()),
            ("MaxDigestTableSizeInBytes", "8192"), // TODO: (low prio)
            (
                "MaxPayloadSizeToTargetInBytes",
                &config.send_buffer_size.to_string(),
            ),
            // Zero-length-packet aware host
            ("ZLPAwareHost", "1"),
        ],
    )?;

    firehose_write(channel, &mut xml)?;
    channel.mut_fh_config().skip_storage_init = skip_storage_init;
    Ok(())
}

/// Do nothing, hopefully succesfully
pub fn firehose_nop<T: QdlChan>(channel: &mut T) -> anyhow::Result<()> {
    let mut xml = firehose_xml_setup("nop", &[("value", "ping")])?;

    firehose_write_getack(channel, &mut xml, "issue a NOP".to_owned())
}

/// Get information about the physical partition of a storage medium (e.g. LUN)
/// Prints to \<log\> only
pub fn firehose_get_storage_info<T: QdlChan>(
    channel: &mut T,
    phys_part_idx: u8,
) -> anyhow::Result<()> {
    let mut xml = firehose_xml_setup(
        "getstorageinfo",
        &[("physical_partition_number", &phys_part_idx.to_string())],
    )?;

    firehose_write(channel, &mut xml)?;
    if firehose_read(channel, firehose_parser_ack_nak)? == FirehoseStatus::Nak {
        bail!("Firehose <getstorageinfo> was NAKed");
    }
    Ok(())
}

/// Alter Device (TODO: or Host) storage
pub fn firehose_patch<T: QdlChan>(
    channel: &mut T,
    byte_off: u64,
    slot: u8,
    phys_part_idx: u8,
    size: u64,
    start_sector: &str,
    val: &str,
) -> anyhow::Result<()> {
    let mut xml: Vec<u8> = firehose_xml_setup(
        "patch",
        &[
            (
                "SECTOR_SIZE_IN_BYTES",
                &channel.fh_config().storage_sector_size.to_string(),
            ),
            ("byte_offset", &byte_off.to_string()),
            ("filename", "DISK"), // DISK means "patch device's storage"
            ("slot", &slot.to_string()),
            ("physical_partition_number", &phys_part_idx.to_string()),
            ("size_in_bytes", &size.to_string()),
            ("start_sector", start_sector),
            ("value", val),
        ],
    )?;

    firehose_write_getack(channel, &mut xml, "patch".to_string())
}

/// Peek at memory
/// Prints to \<log\> only
pub fn firehose_peek<T: QdlChan>(
    channel: &mut T,
    addr: u64,
    byte_count: u64,
) -> anyhow::Result<()> {
    if channel.fh_config().skip_firehose_log {
        println!(
            "{}",
            "Warning: firehose <peek> only prints to <log>, remove --skip-firehose-log"
                .bright_red()
        );
    }

    let mut xml: Vec<u8> = firehose_xml_setup(
        "peek",
        &[
            ("address64", &addr.to_string()),
            ("size_in_bytes", &byte_count.to_string()),
        ],
    )?;

    firehose_write_getack(channel, &mut xml, format!("peek @ {addr:#x}"))
}

/// Poke at memory
/// This can lead to lock-ups and resets
// TODO:x
pub fn firehose_poke<T: QdlChan>(
    channel: &mut T,
    addr: u64,
    // TODO: byte count is 1..=8
    byte_count: u8,
    val: u64,
) -> anyhow::Result<()> {
    let mut xml: Vec<u8> = firehose_xml_setup(
        "poke",
        &[
            ("address64", &addr.to_string()),
            ("size_in_bytes", &byte_count.to_string()),
            ("value", &val.to_string()),
        ],
    )?;

    firehose_write_getack(channel, &mut xml, format!("poke @ {addr:#x}"))
}

/// Write to Device storage
pub fn firehose_program_storage<T: QdlChan>(
    channel: &mut T,
    data: &mut impl Read,
    label: &str,
    num_sectors: usize,
    slot: u8,
    phys_part_idx: u8,
    start_sector: &str,
) -> anyhow::Result<()> {
    firehose_program_storage_with_progress(
        channel,
        data,
        label,
        num_sectors,
        slot,
        phys_part_idx,
        start_sector,
        |_, _| {},
    )
}

/// Write to Device storage, reporting byte progress to `on_progress`.
///
/// `on_progress` receives `(completed_bytes, total_bytes)`. It is invoked with
/// `0` after the device accepts the `<program>` command, then again after each
/// successful chunk write. Terminal `pbr` output is unchanged.
pub fn firehose_program_storage_with_progress<T, F>(
    channel: &mut T,
    data: &mut impl Read,
    label: &str,
    num_sectors: usize,
    slot: u8,
    phys_part_idx: u8,
    start_sector: &str,
    on_progress: F,
) -> anyhow::Result<()>
where
    T: QdlChan,
    F: FnMut(u64, u64),
{
    firehose_program_storage_with_callbacks(
        channel,
        data,
        label,
        num_sectors,
        slot,
        phys_part_idx,
        start_sector,
        on_progress,
        || {},
    )
}

/// Write to Device storage with progress and write-entry notifications.
///
/// `on_write_start` runs once after constructing the program XML, immediately
/// before attempting to send it. It therefore also reports an initial transport
/// write that fails. Progress follows [`firehose_program_storage_with_progress`].
pub fn firehose_program_storage_with_callbacks<T, F, S>(
    channel: &mut T,
    data: &mut impl Read,
    label: &str,
    num_sectors: usize,
    slot: u8,
    phys_part_idx: u8,
    start_sector: &str,
    on_progress: F,
    on_write_start: S,
) -> anyhow::Result<()>
where
    T: QdlChan,
    F: FnMut(u64, u64),
    S: FnMut(),
{
    firehose_program_storage_planned(
        channel,
        data,
        None,
        label,
        num_sectors,
        slot,
        phys_part_idx,
        start_sector,
        on_progress,
        on_write_start,
    )
}

// Guard even the first response: if its ACK is lost the loader may already
// expect raw bytes. Only an explicit initial NAK or a final ACK is safe.
fn raw_transfer<T: QdlChan>(
    channel: &mut T,
    xml: &mut [u8],
    final_timeout: Duration,
    rejected: &str,
    incomplete: &str,
    transfer: impl FnOnce(&mut T) -> Result<()>,
) -> Result<()> {
    let sent = firehose_write(channel, xml);
    channel.mut_fh_config().raw_mode_pending = true;
    let result = (|| {
        sent?;
        if firehose_read(channel, firehose_parser_ack_nak)? != FirehoseStatus::Ack {
            channel.mut_fh_config().raw_mode_pending = false;
            bail!("{rejected}");
        }
        transfer(channel)?;
        // Any parsed final status (ACK or NAK) means the loader has left raw
        // mode and reads XML again; only a missing answer stays out of sync.
        let status =
            firehose_read_response(channel, firehose_parser_ack_nak, false, final_timeout)?;
        channel.mut_fh_config().raw_mode_pending = false;
        if status != FirehoseStatus::Ack {
            bail!("{incomplete}");
        }
        Ok(())
    })();
    if channel.fh_config().raw_mode_pending {
        channel.mut_fh_config().raw_mode_broken = true;
    }
    result
}

/// Program up to the target capacity. A known remaining source length
/// distinguishes truncation from intentional zero padding.
#[allow(clippy::too_many_arguments)]
pub fn firehose_program_storage_planned<T, F, S>(
    channel: &mut T,
    data: &mut impl Read,
    source_len: Option<u64>,
    label: &str,
    num_sectors: usize,
    slot: u8,
    phys_part_idx: u8,
    start_sector: &str,
    mut on_progress: F,
    mut on_write_start: S,
) -> anyhow::Result<()>
where
    T: QdlChan,
    F: FnMut(u64, u64),
    S: FnMut(),
{
    let config = channel.fh_config();
    let sector = config.storage_sector_size;
    let chunk = config.send_buffer_size;
    validate_payload(chunk, sector)?;
    let total_bytes = num_sectors
        .checked_mul(sector)
        .context("Firehose program length overflow")? as u64;
    let mut remaining = source_len.unwrap_or(total_bytes).min(total_bytes);
    let mut source_error = None;
    let mut xml = firehose_xml_setup(
        "program",
        &[
            (
                "SECTOR_SIZE_IN_BYTES",
                &channel.fh_config().storage_sector_size.to_string(),
            ),
            ("num_partition_sectors", &num_sectors.to_string()),
            ("slot", &slot.to_string()),
            ("physical_partition_number", &phys_part_idx.to_string()),
            ("start_sector", start_sector),
            (
                "read_back_verify",
                &(channel.fh_config().read_back_verify as u32).to_string(),
            ),
        ],
    )?;

    on_write_start();
    let result = raw_transfer(
        channel,
        &mut xml,
        PROGRAM_ACK_TIMEOUT,
        "<program> was NAKed. Did you set sector-size correctly?",
        "Failed to complete 'write' op",
        |channel| {
            let mut progress = operation_log::Transfer::new(true, label.to_owned(), total_bytes);

            // Existing byte callbacks remain independent of the optional log observer.
            on_progress(0, total_bytes);
            let mut completed_bytes: u64 = 0;

            while completed_bytes < total_bytes {
                let size = min(chunk, (total_bytes - completed_bytes) as usize);
                let mut buf = vec![0; size];
                let wanted = remaining.min(size as u64) as usize;
                let mut filled = 0;
                while filled < wanted {
                    match data.read(&mut buf[filled..wanted]) {
                        Ok(0) => {
                            if source_len.is_some() {
                                source_error = Some(std::io::Error::new(
                                    std::io::ErrorKind::UnexpectedEof,
                                    "image ended before planned length",
                                ));
                            }
                            remaining = 0;
                            break;
                        }
                        Ok(n) => {
                            filled += n;
                            remaining -= n as u64;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            source_error = Some(error);
                            remaining = 0;
                            break;
                        }
                    }
                }
                // A reader may modify its buffer even when it returns an error.
                buf[filled..].fill(0);
                channel
                    .write_all(&buf)
                    .with_context(|| format!("Error sending data for partition {label}"))?;
                completed_bytes += size as u64;
                if source_error.is_none() {
                    progress.add(size as u64);
                    on_progress(completed_bytes, total_bytes);
                }
            }
            drop(progress);

            // The USB `Write` impl already terminates every transfer through
            // `EndpointWrite::submit_end()` — a ZLP when the payload is a multiple
            // of the bulk max-packet size, a short packet otherwise. Emitting an
            // extra explicit `write(&[])` here put a second, stray zero-length OUT
            // transfer on the wire after a packet-aligned partition; Firehose
            // byte-counts the partition and stops reading OUT once it has all the
            // sectors, so that stray ZLP stalls the next `<program>` write
            // indefinitely. Rely on `submit_end()` for the single terminator.

            Ok(())
        },
    );
    if let Some(error) = source_error {
        let message = format!("Error reading data for partition {label}: {error}");
        if let Err(failure) = result {
            // Only a lost raw stream needs a power cycle; a parsed final NAK
            // already returned the loader to command mode.
            let broken = channel.fh_config().raw_mode_broken;
            return Err(failure).with_context(|| {
                if broken {
                    format!("{message}. Raw completion failed, manually power cycle the device")
                } else {
                    message
                }
            });
        }
        return Err(error).context(message);
    }
    result
}

/// Get a SHA256 digest of a portion of Device storage
pub fn firehose_checksum_storage<T: QdlChan>(
    channel: &mut T,
    num_sectors: usize,
    phys_part_idx: u8,
    start_sector: u64,
) -> anyhow::Result<()> {
    let mut xml = firehose_xml_setup(
        "getsha256digest",
        &[
            (
                "SECTOR_SIZE_IN_BYTES",
                &channel.fh_config().storage_sector_size.to_string(),
            ),
            ("num_partition_sectors", &num_sectors.to_string()),
            ("physical_partition_number", &phys_part_idx.to_string()),
            ("start_sector", &start_sector.to_string()),
        ],
    )?;

    firehose_write(channel, &mut xml)?;

    if firehose_read_response(channel, firehose_parser_ack_nak, false, CHECKSUM_TIMEOUT)?
        != FirehoseStatus::Ack
    {
        bail!("Checksum request was NAKed");
    }

    Ok(())
}

/// Read (sector-aligned) parts of storage.
pub fn firehose_read_storage(
    channel: &mut impl QdlChan,
    out: &mut impl Write,
    num_sectors: usize,
    slot: u8,
    phys_part_idx: u8,
    start_sector: u64,
) -> anyhow::Result<()> {
    let config = channel.fh_config();
    validate_payload(config.recv_buffer_size, config.storage_sector_size)?;
    let mut bytes_left = num_sectors
        .checked_mul(config.storage_sector_size)
        .context("Firehose read length overflow")?;
    let mut xml = firehose_xml_setup(
        "read",
        &[
            (
                "SECTOR_SIZE_IN_BYTES",
                &channel.fh_config().storage_sector_size.to_string(),
            ),
            ("num_partition_sectors", &num_sectors.to_string()),
            ("slot", &slot.to_string()),
            ("physical_partition_number", &phys_part_idx.to_string()),
            ("start_sector", &start_sector.to_string()),
        ],
    )?;

    raw_transfer(
        channel,
        &mut xml,
        XML_TIMEOUT,
        "Read request was NAKed",
        "Failed to complete 'read' op",
        |channel| {
            let mut progress = operation_log::Transfer::new(
                false,
                format!("LUN {phys_part_idx} @ {start_sector}"),
                bytes_left as u64,
            );

            let mut last_read_was_zero_len = false;
            let mut chunk_start = channel.firehose_now();
            while bytes_left > 0 {
                let chunk_size_bytes = min(bytes_left, channel.fh_config().recv_buffer_size);
                let mut buf = vec![0; chunk_size_bytes];

                let n = loop {
                    if channel.firehose_now().duration_since(chunk_start) >= RESPONSE_TIMEOUT {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "Firehose storage read deadline exceeded",
                        )
                        .into());
                    }
                    match channel.read(&mut buf) {
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::TimedOut
                                && channel.firehose_now().duration_since(chunk_start)
                                    < RAW_READ_TIMEOUT =>
                        {
                            continue;
                        }
                        result => break result.context("Error receiving data")?,
                    }
                };
                if n == 0 {
                    if channel.fh_config().backend == QdlBackend::Usb && !last_read_was_zero_len {
                        last_read_was_zero_len = true;
                        continue;
                    }
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "Firehose storage read ended before all data arrived",
                    )
                    .into());
                }

                last_read_was_zero_len = false;
                out.write_all(&buf[..n])
                    .context("Error writing storage data")?;

                chunk_start = channel.firehose_now();
                bytes_left -= n;
                progress.add(n as u64);
            }
            drop(progress);

            if !last_read_was_zero_len && channel.fh_config().backend == QdlBackend::Usb {
                // Issue a dummy read to drain the queue
                let _ = channel.read(&mut [])?;
            }

            Ok(())
        },
    )
}

/// Reboot or power off the Device
pub fn firehose_reset<T: QdlChan>(
    channel: &mut T,
    mode: &FirehoseResetMode,
    delay_in_sec: u32,
) -> anyhow::Result<()> {
    // A NAK (`firehose_write_getack`) or `AttemptRestart` (`firehose_read`)
    // answering this request calls `firehose_reset` again. Unguarded, a device
    // that keeps refusing recursed until the stack overflowed and the whole
    // process aborted. Fail the nested attempt instead.
    thread_local! {
        static RESET_IN_PROGRESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            RESET_IN_PROGRESS.with(|flag| flag.set(false));
        }
    }
    if RESET_IN_PROGRESS.with(|flag| flag.replace(true)) {
        bail!("Firehose refused the reset request");
    }
    let _guard = ResetGuard;

    let mut xml = firehose_xml_setup(
        "power",
        &[
            (
                "value",
                match mode {
                    FirehoseResetMode::ResetToEdl => "reset_to_edl",
                    FirehoseResetMode::Reset => "reset",
                    FirehoseResetMode::Off => "off",
                },
            ),
            ("DelayInSeconds", &delay_in_sec.to_string()),
        ],
    )?;

    firehose_write_getack(channel, &mut xml, "reset the Device".to_owned())?;

    // Drain the incoming LOG packets to actually restart the device
    let started = channel.firehose_now();
    let mut remaining = MAX_RESPONSE_BYTES;
    while remaining > 0 && channel.firehose_now().duration_since(started) < RESET_DRAIN_TIMEOUT {
        let Ok(bytes) = channel.fill_buf() else { break };
        let bytes = &bytes[..bytes.len().min(remaining)];
        if bytes.is_empty() {
            break;
        }
        if let Some(end) = bytes.iter().position(|&byte| byte == 0) {
            channel.consume(end + 1);
            break;
        }
        let count = bytes.len();
        channel.consume(count);
        remaining -= count;
    }

    Ok(())
}

/// Mark a physical storage partition as bootable
pub fn firehose_set_bootable<T: QdlChan>(channel: &mut T, drive_idx: u8) -> anyhow::Result<()> {
    let mut xml = firehose_xml_setup(
        "setbootablestoragedrive",
        &[("value", &drive_idx.to_string())],
    )?;

    firehose_write_getack(
        channel,
        &mut xml,
        format!("set partition {drive_idx} as bootable"),
    )
}

pub fn firehose_get_default_sector_size(t: &str) -> Option<usize> {
    match FirehoseStorageType::from_str(t).ok()? {
        FirehoseStorageType::Emmc => Some(512),
        FirehoseStorageType::Nand => Some(4096),
        FirehoseStorageType::Nvme => Some(512),
        FirehoseStorageType::Ufs => Some(4096),
        FirehoseStorageType::Spinor => Some(4096),
    }
}

#[cfg(test)]
mod program_callback_tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{BufRead, Cursor};
    use std::rc::Rc;
    use types::FirehoseConfiguration;

    #[derive(Debug, PartialEq)]
    enum Event {
        Start,
        Program,
        Reset,
        Payload(usize),
        Progress(u64, u64),
    }

    struct Channel {
        now: std::time::Instant,
        config: FirehoseConfiguration,
        responses: Cursor<Vec<u8>>,
        events: Rc<RefCell<Vec<Event>>>,
        payload: Vec<u8>,
        fail_program: bool,
    }

    impl Read for Channel {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.responses.read(buf)
        }
    }

    impl BufRead for Channel {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            let buf = self.responses.fill_buf()?;
            self.now += Duration::from_secs(if buf.is_empty() { 10 } else { 1 });
            if buf.is_empty() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Ok(buf)
        }

        fn consume(&mut self, amount: usize) {
            self.responses.consume(amount);
        }
    }

    impl Write for Channel {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.windows(b"<program".len()).any(|w| w == b"<program") {
                self.events.borrow_mut().push(Event::Program);
                if self.fail_program {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
            } else if buf.windows(b"<power".len()).any(|w| w == b"<power") {
                self.events.borrow_mut().push(Event::Reset);
            } else {
                self.events.borrow_mut().push(Event::Payload(buf.len()));
                self.payload.extend_from_slice(buf);
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl QdlChan for Channel {
        fn firehose_now(&self) -> std::time::Instant {
            self.now
        }

        fn fh_config(&self) -> &FirehoseConfiguration {
            &self.config
        }

        fn mut_fh_config(&mut self) -> &mut FirehoseConfiguration {
            &mut self.config
        }
    }

    fn channel(fail_program: bool) -> Channel {
        let responses = b"<data><response value=\"ACK\" /></data>".repeat(2);
        Channel {
            now: std::time::Instant::now(),
            config: FirehoseConfiguration {
                send_buffer_size: 512,
                ..FirehoseConfiguration::default()
            },
            responses: Cursor::new(responses),
            events: Rc::new(RefCell::new(Vec::new())),
            payload: Vec::new(),
            fail_program,
        }
    }

    #[test]
    fn program_start_precedes_transport_and_preserves_progress() {
        for use_start_callback in [true, false] {
            let mut channel = channel(false);
            let events = Rc::clone(&channel.events);
            let mut data = Cursor::new(vec![0x5a; 1024]);
            let progress = |done, total| events.borrow_mut().push(Event::Progress(done, total));
            if use_start_callback {
                firehose_program_storage_with_callbacks(
                    &mut channel,
                    &mut data,
                    "test",
                    2,
                    0,
                    0,
                    "8",
                    progress,
                    || events.borrow_mut().push(Event::Start),
                )
                .unwrap();
            } else {
                firehose_program_storage_with_progress(
                    &mut channel,
                    &mut data,
                    "test",
                    2,
                    0,
                    0,
                    "8",
                    progress,
                )
                .unwrap();
            }
            let mut expected = vec![
                Event::Program,
                Event::Progress(0, 1024),
                Event::Payload(512),
                Event::Progress(512, 1024),
                Event::Payload(512),
                Event::Progress(1024, 1024),
            ];
            if use_start_callback {
                expected.insert(0, Event::Start);
            }
            assert_eq!(*events.borrow(), expected);
        }
    }

    #[test]
    fn program_start_is_reported_when_initial_transport_write_fails() {
        let mut channel = channel(true);
        let events = Rc::clone(&channel.events);
        let result = firehose_program_storage_with_callbacks(
            &mut channel,
            &mut Cursor::new(vec![0; 512]),
            "test",
            1,
            0,
            0,
            "8",
            |done, total| events.borrow_mut().push(Event::Progress(done, total)),
            || events.borrow_mut().push(Event::Start),
        );
        let error = result.unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        assert_eq!(*events.borrow(), [Event::Start, Event::Program]);
        assert!(channel.payload.is_empty());
    }

    #[test]
    fn image_read_error_returns_with_write_start_retained() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::PermissionDenied.into())
            }
        }
        let mut channel = channel(false);
        let events = Rc::clone(&channel.events);
        let error = firehose_program_storage_with_callbacks(
            &mut channel,
            &mut FailingReader,
            "test",
            1,
            0,
            0,
            "8",
            |done, total| events.borrow_mut().push(Event::Progress(done, total)),
            || events.borrow_mut().push(Event::Start),
        )
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(error.to_string().contains("partition test"));
        assert_eq!(
            *events.borrow(),
            [
                Event::Start,
                Event::Program,
                Event::Progress(0, 512),
                Event::Payload(512)
            ]
        );
        assert_eq!(channel.payload, vec![0; 512]);
        assert_eq!(channel.responses.fill_buf().unwrap(), b"");
        firehose_write(&mut channel, &mut b"<power/>".to_owned()).unwrap();
    }

    #[test]
    fn configure_rejects_invalid_payload_and_status() {
        for (status, size) in [
            ("ACK", 1024),
            ("ACK", 4097),
            ("ACK", 32 * 1024 * 1024),
            ("bad", 4096),
        ] {
            let mut ch = channel(false);
            ch.config.storage_sector_size = 4096;
            ch.config.send_buffer_size = 8192;
            let xml = format!(
                r#"<data><response value="{status}" Version="1" MinVersionSupported="1" MaxPayloadSizeToTargetInBytes="{size}" MaxPayloadSizeToTargetInBytesSupported="4096" MaxXMLSizeInBytes="4096"/></data>"#
            );
            ch.responses = Cursor::new(xml.into_bytes());
            assert!(firehose_read(&mut ch, parsers::firehose_parser_configure_response).is_err());
            assert_eq!(ch.config.send_buffer_size, 8192);
            ch.config.send_buffer_size = 4097;
            assert!(firehose_configure(&mut ch, false).is_err());
        }
    }

    #[test]
    fn reconfigure_nak_restores_accepted_payload() {
        let mut ch = channel(false);
        ch.config.send_buffer_size = 4096;
        ch.responses = Cursor::new(br#"<data><response value="ACK" Version="1" MinVersionSupported="1" MaxPayloadSizeToTargetInBytes="1024" MaxPayloadSizeToTargetInBytesSupported="4096" MaxXMLSizeInBytes="4096"/></data><data><response value="NAK"/></data>"#.to_vec());
        assert!(firehose_read(&mut ch, parsers::firehose_parser_configure_response).is_err());
        assert_eq!(ch.config.send_buffer_size, 1024);
    }

    #[test]
    fn initial_configure_nak_with_a_payload_size_requires_confirmation() {
        let mut ch = channel(false);
        ch.config.send_buffer_size = 4096;
        ch.responses = Cursor::new(br#"<data><response value="NAK" Version="1" MinVersionSupported="1" MaxPayloadSizeToTargetInBytes="1024" MaxPayloadSizeToTargetInBytesSupported="1024" MaxXMLSizeInBytes="4096"/></data><data><response value="ACK" Version="1" MinVersionSupported="1" MaxPayloadSizeToTargetInBytes="1024" MaxPayloadSizeToTargetInBytesSupported="1024" MaxXMLSizeInBytes="4096"/></data>"#.to_vec());
        assert_eq!(
            firehose_read(&mut ch, parsers::firehose_parser_configure_response).unwrap(),
            FirehoseStatus::Ack
        );
        assert_eq!(ch.config.send_buffer_size, 1024);

        let mut ch = channel(false);
        ch.responses = Cursor::new(br#"<data><response value="NAK"/></data>"#.to_vec());
        assert!(firehose_read(&mut ch, parsers::firehose_parser_configure_response).is_err());
    }

    #[test]
    fn a_final_nak_leaves_the_channel_in_command_mode() {
        let mut ch = channel(false);
        ch.responses = Cursor::new(
            b"<data><response value=\"ACK\" /></data><data><response value=\"NAK\" /></data>"
                .to_vec(),
        );
        let mut data = Cursor::new(vec![1u8; 512]);
        let err = firehose_program_storage_planned(
            &mut ch,
            &mut data,
            Some(512),
            "boot_a",
            1,
            0,
            0,
            "0",
            |_, _| {},
            || {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("Failed to complete"), "{err}");
        assert!(!ch.config.raw_mode_pending && !ch.config.raw_mode_broken);
    }

    #[test]
    fn response_bounds_reject_unterminated_and_empty_packets() {
        for input in [
            vec![b'x'; MAX_RESPONSE_BYTES + 1],
            b"<data/>".repeat(2),
            b"<data></data>".to_vec(),
        ] {
            let mut ch = channel(false);
            ch.responses = Cursor::new(input);
            let err = firehose_read(&mut ch, firehose_parser_ack_nak).unwrap_err();
            assert!(
                err.to_string().contains("1 MiB") || err.to_string().contains("Empty Firehose")
            );
        }
    }

    #[test]
    fn log_stream_obeys_response_deadline() {
        let mut ch = channel(false);
        // The fake advances one second per log, without transport silence.
        ch.responses = Cursor::new(b"<data><log/></data>".repeat(1801));
        let err = firehose_read(&mut ch, firehose_parser_ack_nak).unwrap_err();
        assert!(err.to_string().contains("deadline"));
        assert!(ch.responses.position() > 0);
    }

    #[test]
    fn short_reads_and_interruptions_preserve_image_and_final_padding() {
        struct ShortReader {
            data: Cursor<Vec<u8>>,
            interrupt: bool,
        }
        impl Read for ShortReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.interrupt = !self.interrupt;
                if self.interrupt {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                let len = buf.len().min(17);
                self.data.read(&mut buf[..len])
            }
        }
        let original: Vec<u8> = (0..733).map(|i| (i % 251) as u8).collect();
        let mut data = ShortReader {
            data: Cursor::new(original.clone()),
            interrupt: false,
        };
        let mut channel = channel(false);
        firehose_program_storage(&mut channel, &mut data, "test", 3, 0, 0, "8").unwrap();
        let mut expected = original;
        expected.resize(1536, 0);
        assert_eq!(channel.payload, expected);
    }
}

/// Golden bytes for the cpio `newc` header decode.
#[cfg(test)]
mod cpio_golden {
    use super::*;

    // magic "070701" followed by 13 eight-digit upper-case hex fields.
    const HEADER: &[u8; 110] = b"07070100000001000081A40000000000000000000000010000006500001234000000080000000100000000000000000000000900000000";

    fn decode_header(buf: &[u8]) -> Result<CpioNewcHeader> {
        CpioNewcHeader::from_bytes(buf)
    }

    fn entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = b"070701".to_vec();
        for field in [
            1u32,
            0x81a4,
            0,
            0,
            1,
            0,
            data.len() as u32,
            0,
            0,
            0,
            0,
            name.len() as u32 + 1,
            0,
        ] {
            out.extend(format!("{field:08X}").bytes());
        }
        out.extend(name.bytes());
        out.push(0);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out
    }

    #[test]
    fn header_decodes_golden_bytes() {
        assert_eq!(HEADER.len(), size_of::<CpioNewcHeader>());
        let hdr = decode_header(HEADER).unwrap();
        assert_eq!(&hdr.c_magic, CPIO_MAGIC);
        assert_eq!(&hdr.c_ino, b"00000001");
        assert_eq!(&hdr.c_mode, b"000081A4");
        assert_eq!(&hdr.c_uid, b"00000000");
        assert_eq!(&hdr.c_gid, b"00000000");
        assert_eq!(&hdr.c_nlink, b"00000001");
        assert_eq!(&hdr.c_mtime, b"00000065");
        assert_eq!(&hdr.c_filesize, b"00001234");
        assert_eq!(&hdr.c_devmajor, b"00000008");
        assert_eq!(&hdr.c_devminor, b"00000001");
        assert_eq!(&hdr.c_rdevmajor, b"00000000");
        assert_eq!(&hdr.c_rdevminor, b"00000000");
        assert_eq!(&hdr.c_namesize, b"00000009");
        assert_eq!(&hdr.c_check, b"00000000");
    }

    #[test]
    fn header_rejects_short_input() {
        assert!(decode_header(&HEADER[..109]).is_err());
        assert!(decode_header(&[]).is_err());
    }

    #[test]
    fn archive_decodes_into_image_slots() {
        let mut blob = entry("13:prog_firehose.elf", b"abcde");
        blob.extend(entry("7", b"xy"));
        blob.extend(entry("TRAILER!!!", b""));

        let mut images = Vec::new();
        assert!(decode_programmer_archive(&blob, &mut images).unwrap());
        assert_eq!(images.len(), 14);
        assert_eq!(images[13].as_deref(), Some(&b"abcde"[..]));
        assert_eq!(images[7].as_deref(), Some(&b"xy"[..]));
        assert!(images[0].is_none());
    }

    #[test]
    fn archive_rejects_truncation_and_bad_magic() {
        let mut blob = entry("13", b"abcde");
        blob.extend(entry("TRAILER!!!", b""));
        let mut images = Vec::new();
        assert!(decode_programmer_archive(&blob[..blob.len() - 20], &mut images).is_err());

        let mut bad = blob.clone();
        let second = entry("13", b"abcde").len();
        bad[second..second + 6].copy_from_slice(b"070702");
        let mut images = Vec::new();
        assert!(decode_programmer_archive(&bad, &mut images).is_err());
    }
}
