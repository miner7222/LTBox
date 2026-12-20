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

// Only the proposed or accepted size must be sector aligned. The supported
// limit is rounded down during negotiation.
fn configure_size<T: QdlChan>(
    channel: &mut T,
    attrs: &IndexMap<String, String>,
    key: &str,
) -> anyhow::Result<usize> {
    let result = parse_attr(attrs, key).and_then(|size| {
        if key == "MaxPayloadSizeToTargetInBytes" {
            validate_payload(size, channel.fh_config().storage_sector_size)?;
        }
        Ok(size)
    });
    match result {
        Err(e) => Err(reset_after_configure_failure(channel, e)),
        ok => ok,
    }
}

/// Send the device back to EDL so a retry starts cleanly, keeping the
/// configure failure as the error even when the reset fails too.
fn reset_after_configure_failure<T: QdlChan>(
    channel: &mut T,
    error: anyhow::Error,
) -> anyhow::Error {
    match firehose_reset(channel, &FirehoseResetMode::ResetToEdl, 0) {
        Ok(()) => error,
        Err(reset) => error.context(format!("reset to EDL also failed: {reset}")),
    }
}

/// Parse the \<configure\> response
pub fn firehose_parser_configure_response<T: QdlChan>(
    channel: &mut T,
    attrs: &IndexMap<String, String>,
) -> Result<FirehoseStatus, anyhow::Error> {
    let status = firehose_parser_ack_nak(channel, attrs)?;
    if status == FirehoseStatus::Nak && !attrs.contains_key("MaxPayloadSizeToTargetInBytes") {
        return Err(reset_after_configure_failure(
            channel,
            anyhow::anyhow!("Firehose <configure> was NAKed without a payload size"),
        ));
    }
    let requested = channel.fh_config().send_buffer_size;
    let sector = channel.fh_config().storage_sector_size;
    let skip = channel.fh_config().skip_storage_init;
    validate_payload(requested, sector)?;

    // linux-msm/qdl firehose.c:505-529,582-590. A NAK need only
    // supply the proposal. An ACK can advertise a larger usable size.
    let target = if status == FirehoseStatus::Nak {
        let proposal = configure_size(channel, attrs, "MaxPayloadSizeToTargetInBytes")?;
        proposal.min(requested)
    } else {
        let supported = configure_size(channel, attrs, "MaxPayloadSizeToTargetInBytesSupported")?;
        apply_configure_ack(channel, attrs)?;
        let target = supported.min(MAX_PAYLOAD) / sector * sector;
        // An unusable advertised limit cannot improve the accepted size.
        if target == 0 {
            return Ok(FirehoseStatus::Ack);
        }
        if channel.fh_config().send_buffer_size == requested && target == requested {
            return Ok(FirehoseStatus::Ack);
        }
        target
    };

    let previous = channel.fh_config().send_buffer_size;
    channel.mut_fh_config().send_buffer_size = target;
    let result =
        firehose_configure(channel, skip).and_then(|()| firehose_read(channel, accept_configure));
    if result.is_err() {
        channel.mut_fh_config().send_buffer_size = previous;
    }
    result
}

// Never negotiate recursively. Only a confirmed size can drive raw writes.
fn accept_configure<T: QdlChan>(
    channel: &mut T,
    attrs: &IndexMap<String, String>,
) -> anyhow::Result<FirehoseStatus> {
    if firehose_parser_ack_nak(channel, attrs)? != FirehoseStatus::Ack {
        return Err(reset_after_configure_failure(
            channel,
            anyhow::anyhow!("Firehose <configure> retry was NAKed"),
        ));
    }
    apply_configure_ack(channel, attrs)?;
    Ok(FirehoseStatus::Ack)
}

fn apply_configure_ack<T: QdlChan>(
    channel: &mut T,
    attrs: &IndexMap<String, String>,
) -> anyhow::Result<()> {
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

    let accepted = configure_size(channel, attrs, "MaxPayloadSizeToTargetInBytes")?;
    let config = channel.mut_fh_config();
    config.xml_buf_size = parse_attr(attrs, "MaxXMLSizeInBytes")?;
    config.send_buffer_size = accepted.min(config.send_buffer_size);
    Ok(())
}
