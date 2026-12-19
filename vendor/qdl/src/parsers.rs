// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.

use indexmap::IndexMap;

use anyhow::{Context, bail};
use owo_colors::OwoColorize;
use std::str::FromStr;

use crate::{
    FirehoseResetMode, FirehoseStatus, MAX_PAYLOAD, QdlChan, firehose_configure, firehose_read,
    firehose_reset, validate_payload,
};

/// The highest protocol version currently supported by the library
const FH_PROTO_VERSION_SUPPORTED: u32 = 1;

// Parsers are kept separate for more flexibility (e.g. log replay analysis)

/// Fetch an attribute and parse it, attaching context on a missing key or a
/// value that fails to parse.
fn parse_attr<T>(attrs: &IndexMap<String, String>, key: &str) -> anyhow::Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let val = attrs
        .get(key)
        .with_context(|| format!("Device response is missing the '{key}' attribute"))?;
    val.parse::<T>()
        .with_context(|| format!("Couldn't parse '{key}' attribute value \"{val}\""))
}

/// Check "value" for ack/nak (generic)
pub fn firehose_parser_ack_nak<T: QdlChan>(
    _: &mut T,
    attrs: &IndexMap<String, String>,
) -> Result<FirehoseStatus, anyhow::Error> {
    let val = attrs.get("value");
    match val.map(|s| s.as_str()) {
        Some("ACK") => Ok(FirehoseStatus::Ack),
        Some("NAK") => Ok(FirehoseStatus::Nak),
        _ => bail!("Got malformed data: {:?}", attrs),
    }
}

/// Parse the \<configure\> response
pub fn firehose_parser_configure_response<T: QdlChan>(
    channel: &mut T,
    attrs: &IndexMap<String, String>,
) -> Result<FirehoseStatus, anyhow::Error> {
    // A NAK that names the payload size the device can take means it
    // auto-reconfigured to that size: adopt it (validated below). A NAK
    // without one is a failed configure; the loader is in command mode, so
    // send it back to EDL as upstream does, letting a retry start cleanly.
    if firehose_parser_ack_nak(channel, attrs)? == FirehoseStatus::Nak
        && !attrs.contains_key("MaxPayloadSizeToTargetInBytes")
    {
        firehose_reset(channel, &FirehoseResetMode::ResetToEdl, 0)?;
        bail!("Firehose <configure> was NAKed without a payload size");
    }
    let device_max_write_payload_size: usize =
        parse_attr(attrs, "MaxPayloadSizeToTargetInBytesSupported")?;

    // TODO: define version of the spec we support and validate it
    let version = attrs
        .get("Version")
        .context("Device response is missing the 'Version' attribute")?;
    let min_version_supported: u32 = parse_attr(attrs, "MinVersionSupported")?;

    crate::operation_log::diagnostic(&format!("Firehose protocol version: {version}"));

    if min_version_supported > FH_PROTO_VERSION_SUPPORTED {
        bail!(
            "Device requires protocol version >= {}, the library only supports up to v{}",
            min_version_supported.bright_red(),
            FH_PROTO_VERSION_SUPPORTED.bright_blue()
        );
    }

    // TODO: MaxPayloadSizeFromTargetInBytes seems useless when xfers are abstracted through libusb
    // TODO: ^ is usually 1kiB (reaaally small), newer (citation needed) devices don't advertise it

    let sector = channel.fh_config().storage_sector_size;
    let accepted = parse_attr(attrs, "MaxPayloadSizeToTargetInBytes")?;
    validate_payload(accepted, sector)?;
    channel.mut_fh_config().xml_buf_size = parse_attr(attrs, "MaxXMLSizeInBytes")?;
    channel.mut_fh_config().send_buffer_size = accepted;
    // Ask for the advertised maximum, capped to what the transfer loop
    // accepts and rounded down to whole sectors. An advertised value that is
    // unusable only means no larger buffer is requested.
    let target = device_max_write_payload_size.min(MAX_PAYLOAD) / sector.max(1) * sector;
    if accepted < target && validate_payload(target, sector).is_ok() {
        println!(
            "Reconfiguring the device to use a larger ({}kB) send buffer",
            target / 1024
        );
        channel.mut_fh_config().send_buffer_size = target;
        // A NAKed reconfigure leaves the device on the size it already
        // accepted; keep using that one. A malformed or missing answer fails.
        let result = firehose_configure(channel, true)
            .and_then(|()| firehose_read(channel, firehose_parser_ack_nak));
        if !matches!(result, Ok(FirehoseStatus::Ack)) {
            channel.mut_fh_config().send_buffer_size = accepted;
        }
        result?;
    }
    Ok(FirehoseStatus::Ack)
}
